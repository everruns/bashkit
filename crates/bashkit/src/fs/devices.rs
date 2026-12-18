//! Endless character devices: `/dev/zero`, `/dev/urandom`, `/dev/random`.
//!
//! Decision (#3159): these devices never end, so no reader may be cut short
//! without being told. A reader that says how much it wants (`head -c N`,
//! `od -N N`, `xxd -l N`, `dd`, `head -c N < /dev/zero`) gets exactly that,
//! up to [`DEVICE_READ_MAX`]; past it the command fails with a message. A
//! streaming pipeline stage (`cat /dev/zero | head -c N`) streams until its
//! reader stops, with the same ceiling. Only a plain whole-file read (no
//! amount asked, not streaming) still gets one bounded buffer
//! (THREAT[TM-DOS-003]: `DEV_ZERO_READ_BYTES` / `DEV_RANDOM_READ_BYTES`).
//!
//! Detection is by canonical path, as `dd` always did: the VFS serves these
//! names as devices.

use std::path::Path;

/// Most bytes one command may take from an endless device: the `dd` ceiling
/// (THREAT[TM-DOS-003]).
pub(crate) const DEVICE_READ_MAX: usize = crate::builtins::limits::DD_MAX_BYTES;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EndlessDevice {
    Zero,
    Random,
}

impl EndlessDevice {
    /// The device a normalized VFS path names, if any.
    pub(crate) fn from_path(path: &Path) -> Option<Self> {
        match path.to_str()? {
            "/dev/zero" => Some(Self::Zero),
            "/dev/urandom" | "/dev/random" => Some(Self::Random),
            _ => None,
        }
    }

    /// The device behind `path` (resolved against `cwd`, symlinks
    /// followed), if it is one and the filesystem has it.
    pub(crate) async fn open(
        fs: &dyn crate::fs::FileSystem,
        cwd: &Path,
        path: &str,
    ) -> Option<Self> {
        let joined = crate::fs::vfs_join(cwd, path);
        let canonical = crate::fs::canonicalize(fs, &joined)
            .await
            .unwrap_or_else(|_| crate::fs::normalize_path(&joined));
        let device = Self::from_path(&canonical)?;
        fs.exists(&canonical)
            .await
            .unwrap_or(false)
            .then_some(device)
    }

    /// `len` bytes of the device.
    pub(crate) fn read(self, len: usize) -> std::io::Result<Vec<u8>> {
        let mut buf = vec![0; len];
        if self == Self::Random {
            // Important decision: the OS CSPRNG, as `InMemoryFs` and `dd`:
            // scripts use these bytes for tokens, salts and keys.
            getrandom::fill(&mut buf)
                .map_err(|_| std::io::Error::other("random device unavailable"))?;
        }
        Ok(buf)
    }

    /// The first `lines` lines (or all bytes up to the ceiling when there are
    /// fewer): `head -n N /dev/urandom`. `None` when the ceiling came first.
    pub(crate) fn read_lines(self, lines: usize) -> std::io::Result<Option<Vec<u8>>> {
        if self == Self::Zero || lines == 0 {
            return Ok((lines == 0).then(Vec::new));
        }
        const CHUNK: usize = 64 * 1024;
        let mut out = Vec::new();
        let mut seen = 0;
        while out.len() < DEVICE_READ_MAX {
            let chunk = self.read(CHUNK.min(DEVICE_READ_MAX - out.len()))?;
            for (i, &b) in chunk.iter().enumerate() {
                if b == b'\n' {
                    seen += 1;
                    if seen == lines {
                        out.extend_from_slice(&chunk[..=i]);
                        return Ok(Some(out));
                    }
                }
            }
            out.extend_from_slice(&chunk);
        }
        Ok(None)
    }

    /// `CMD: PATH: ...` when a read would pass [`DEVICE_READ_MAX`].
    pub(crate) fn limit_message(cmd: &str, path: &str) -> String {
        format!(
            "{cmd}: {path}: read limit of {DEVICE_READ_MAX} bytes from an endless device reached\n"
        )
    }
}
