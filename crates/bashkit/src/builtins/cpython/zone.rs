//! `bashkit.tz_*` host imports: the zone that `TZ` names, and the data for
//! `zoneinfo`.
//!
//! Decision (#3304): the guest has no zone code of its own. The C library in
//! it knows only UTC, so its `localtime` and `mktime` ask here, and the answer
//! comes from the code behind `date`. `python3` and `date` cannot disagree,
//! and the guest never looks for zones in the filesystem or on the host
//! (TM-INF-018).

use wasmtime::{Caller, Linker};

use super::wasi::{GuestState, guest_bytes, write_bytes};
use crate::builtins::date::GuestZone;

const MODULE: &str = "bashkit";
const NOT_FOUND: i32 = -1;
/// Room for an abbreviation and its NUL (`BK_ZONE_NAME` in `bashkit_main.c`).
const NAME_ROOM: usize = 16;

/// `isdst, offset, other offset` as i32, then the abbreviation.
fn info(zone: &GuestZone, seconds: i64, wall: bool) -> Vec<u8> {
    let local = zone.at(seconds, wall);
    let mut out = Vec::with_capacity(12 + NAME_ROOM);
    for value in [i32::from(local.dst), local.offset, local.other_offset] {
        out.extend_from_slice(&value.to_le_bytes());
    }
    let name = local.abbreviation.as_bytes();
    out.extend_from_slice(&name[..name.len().min(NAME_ROOM - 1)]);
    out.resize(12 + NAME_ROOM, 0);
    out
}

pub(crate) fn add_to_linker(linker: &mut Linker<GuestState>) -> wasmtime::Result<()> {
    linker.func_wrap(
        MODULE,
        "tz_set",
        |mut c: Caller<'_, GuestState>, name: i32, len: i32| {
            let zone = guest_bytes(&mut c, name, len)
                .ok()
                .map(|name| GuestZone::from_env(String::from_utf8_lossy(name).into_owned()));
            c.data_mut().zone = zone;
        },
    )?;
    linker.func_wrap(
        MODULE,
        "tz_info",
        |mut c: Caller<'_, GuestState>, seconds: i64, wall: i32, out: i32| -> i32 {
            let Some(zone) = &c.data().zone else {
                return NOT_FOUND;
            };
            let info = info(zone, seconds, wall != 0);
            write_bytes(&mut c, out, &info).map_or(NOT_FOUND, |()| 0)
        },
    )?;
    linker.func_wrap(
        MODULE,
        "tz_data",
        |mut c: Caller<'_, GuestState>, name: i32, len: i32, buf: i32, cap: i32| -> i32 {
            let Ok(name) = guest_bytes(&mut c, name, len) else {
                return NOT_FOUND;
            };
            let data = if name.is_empty() {
                Some(GuestZone::names().join("\n").into_bytes())
            } else {
                std::str::from_utf8(name)
                    .ok()
                    .and_then(GuestZone::data)
                    .map(<[u8]>::to_vec)
            };
            let Some((data, size)) =
                data.and_then(|data| i32::try_from(data.len()).ok().map(|size| (data, size)))
            else {
                return NOT_FOUND;
            };
            if cap >= size && write_bytes(&mut c, buf, &data).is_err() {
                return NOT_FOUND;
            }
            size
        },
    )?;
    Ok(())
}
