//! The object store: loose objects and packs, read in parts.
//!
//! Decisions:
//! - Packs are read by range through [`PartFile`], never whole, so a pack of
//!   gigabytes on a host mount costs only the blocks that a command touches.
//! - One object has to fit in memory (`max_object_bytes`). Its size is known
//!   from its header, so a larger one is refused before anything is inflated.
//!   THREAT[TM-GIT-017]: this also stops compression bombs.
//! - Everything kept is leased from the request, and the cache has its own cap.

use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use bashkit::vfs_join;
use miniz_oxide::inflate::TINFLStatus;
use miniz_oxide::inflate::core::{DecompressorOxide, decompress, inflate_flags};

use crate::error::{Res, bail, fatal};
use crate::hash::{Hasher, Oid, object_id};
use crate::host::{Access, Host, PartFile, lock};
use crate::object::{Commit, Kind, Object, Tag, TreeEntry, parse_tree};

/// Longest chain of deltas followed. Git writes at most 4095.
const MAX_CHAIN: usize = 5000;

#[derive(PartialEq, Eq, Hash, Clone, Copy)]
enum Key {
    Oid(Oid),
    Pack(usize, u64),
}

#[derive(Default)]
struct Cache {
    map: HashMap<Key, (u64, Arc<Object>)>,
    bytes: usize,
    clock: u64,
}

impl Cache {
    fn get(&mut self, key: &Key) -> Option<Arc<Object>> {
        self.clock += 1;
        let clock = self.clock;
        let entry = self.map.get_mut(key)?;
        entry.0 = clock;
        Some(entry.1.clone())
    }

    fn put(&mut self, key: Key, object: &Arc<Object>, cap: usize) {
        let size = object.data.len() + 128;
        if size > cap / 4 {
            return;
        }
        if self.bytes + size > cap {
            let mut ages: Vec<_> = self.map.iter().map(|(k, v)| (v.0, *k)).collect();
            ages.sort_unstable_by_key(|a| a.0);
            for (_, key) in ages {
                if self.bytes + size <= cap * 3 / 4 {
                    break;
                }
                if let Some((_, old)) = self.map.remove(&key) {
                    self.bytes -= old.data.len() + 128;
                }
            }
        }
        self.clock += 1;
        if self.map.insert(key, (self.clock, object.clone())).is_none() {
            self.bytes += size;
        }
    }
}

struct Pack {
    id: usize,
    path: PathBuf,
    idx: PartFile,
    fanout: Vec<u32>,
    count: u32,
    /// Opened when an object is first read from it.
    pack: Mutex<Option<Arc<PartFile>>>,
}

impl Pack {
    async fn open(host: &Arc<Host>, id: usize, idx_path: &Path) -> Res<Option<Self>> {
        let Some(idx) = host.open(idx_path, Access::Scattered).await? else {
            return Ok(None);
        };
        let bad = || fatal!("pack index '{}' is corrupt", idx_path.display());
        let head = idx.read(0, 8 + 1024).await?;
        if head.len() != 1032 || head[..8] != [0xff, b't', b'O', b'c', 0, 0, 0, 2] {
            bail!(
                "pack index '{}' has an unsupported version",
                idx_path.display()
            );
        }
        let fanout: Vec<u32> = head[8..]
            .as_chunks::<4>()
            .0
            .iter()
            .map(|b| be32(b))
            .collect();
        if fanout.windows(2).any(|w| w[0] > w[1]) {
            return Err(bad());
        }
        let count = fanout[255];
        // Names, checksums, offsets, and the two trailing hashes.
        if idx.size < 1032 + count as u64 * 28 + 40 {
            return Err(bad());
        }
        Ok(Some(Self {
            id,
            path: idx_path.with_extension("pack"),
            idx,
            fanout,
            count,
            pack: Mutex::default(),
        }))
    }

    async fn name(&self, n: u32) -> Res<Oid> {
        let bytes = self.idx.read_exact(1032 + n as u64 * 20, 20).await?;
        Oid::from_bytes(&bytes).ok_or_else(|| fatal!("short pack index"))
    }

    /// The first position whose name is not less than `oid`.
    async fn lower_bound(&self, oid: &Oid) -> Res<u32> {
        let first = oid.0[0] as usize;
        let mut low = if first == 0 {
            0
        } else {
            self.fanout[first - 1]
        };
        let mut high = self.fanout[first];
        // Names are evenly spread, so guess where this one is: a few reads
        // instead of twenty in a large pack.
        let value = |o: &Oid| u32::from_be_bytes([0, o.0[1], o.0[2], o.0[3]]) as u64;
        let target = value(oid);
        let (mut low_value, mut high_value) = (0u64, 1 << 24);
        let mut guesses = 0;
        while low < high {
            let mid = if guesses < 6 && high - low > 8 && high_value > low_value {
                let part = target.clamp(low_value, high_value) - low_value;
                let guess = low as u64 + (high - low) as u64 * part / (high_value - low_value);
                (guess as u32).clamp(low, high - 1)
            } else {
                low + (high - low) / 2
            };
            guesses += 1;
            let name = self.name(mid).await?;
            match name.cmp(oid) {
                std::cmp::Ordering::Equal => return Ok(mid),
                std::cmp::Ordering::Less => {
                    low = mid + 1;
                    low_value = value(&name);
                }
                std::cmp::Ordering::Greater => {
                    high = mid;
                    high_value = value(&name);
                }
            }
        }
        Ok(low)
    }

    async fn find(&self, oid: &Oid) -> Res<Option<u64>> {
        let at = self.lower_bound(oid).await?;
        if at >= self.count || self.name(at).await? != *oid {
            return Ok(None);
        }
        Ok(Some(self.offset(at).await?))
    }

    async fn offset(&self, n: u32) -> Res<u64> {
        let base = 1032 + self.count as u64 * 24;
        let small = be32(&self.idx.read_exact(base + n as u64 * 4, 4).await?);
        if small & 0x8000_0000 == 0 {
            return Ok(small as u64);
        }
        let at = base + self.count as u64 * 4 + (small & 0x7fff_ffff) as u64 * 8;
        let bytes = self.idx.read_exact(at, 8).await?;
        Ok(u64::from_be_bytes(bytes.try_into().unwrap_or_default()))
    }

    async fn data(&self, host: &Arc<Host>) -> Res<Arc<PartFile>> {
        if let Some(file) = &*lock(&self.pack) {
            return Ok(file.clone());
        }
        let file = host
            .open(&self.path, Access::Runs)
            .await?
            .ok_or_else(|| fatal!("packfile {} cannot be accessed", self.path.display()))?;
        let head = file.read(0, 12).await?;
        if head.len() < 12 || &head[..4] != b"PACK" || !matches!(be32(&head[4..8]), 2 | 3) {
            bail!("file {} is not a GIT packfile", self.path.display());
        }
        let file = Arc::new(file);
        *lock(&self.pack) = Some(file.clone());
        Ok(file)
    }
}

pub(crate) fn be32(bytes: &[u8]) -> u32 {
    u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
}

/// What the header of a pack entry says.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum EntryKind {
    Whole(Kind),
    /// A delta against the entry at this offset.
    Offset(u64),
    Ref(Oid),
}

/// Parse an entry header at `offset`: what it is, the size of its data, and
/// the length of the header.
pub(crate) fn entry_header(bytes: &[u8], offset: u64) -> Res<(EntryKind, u64, usize)> {
    let bad = || fatal!("bad object header in pack at offset {offset}");
    let mut at = 0;
    let mut next = || {
        let b = bytes.get(at).copied();
        at += 1;
        b
    };
    let first = next().ok_or_else(bad)?;
    let mut size = (first & 15) as u64;
    let mut shift = 4;
    let mut more = first & 0x80 != 0;
    while more {
        let b = next().ok_or_else(bad)?;
        if shift > 57 {
            return Err(bad());
        }
        size |= ((b & 0x7f) as u64) << shift;
        shift += 7;
        more = b & 0x80 != 0;
    }
    let kind = match first >> 4 & 7 {
        1 => EntryKind::Whole(Kind::Commit),
        2 => EntryKind::Whole(Kind::Tree),
        3 => EntryKind::Whole(Kind::Blob),
        4 => EntryKind::Whole(Kind::Tag),
        6 => {
            let mut b = next().ok_or_else(bad)?;
            let mut back = (b & 0x7f) as u64;
            while b & 0x80 != 0 {
                b = next().ok_or_else(bad)?;
                back = back
                    .checked_add(1)
                    .and_then(|v| v.checked_mul(128))
                    .ok_or_else(bad)?
                    | (b & 0x7f) as u64;
            }
            // Bases come before their deltas, so chains cannot loop.
            if back == 0 || back >= offset {
                return Err(bad());
            }
            EntryKind::Offset(offset - back)
        }
        7 => {
            let oid = bytes.get(at..).and_then(Oid::from_bytes).ok_or_else(bad)?;
            at += 20;
            EntryKind::Ref(oid)
        }
        _ => return Err(bad()),
    };
    Ok((kind, size, at))
}

/// Apply a delta to its base.
pub(crate) fn apply_delta(base: &[u8], delta: &[u8], cap: u64) -> Res<Vec<u8>> {
    let bad = || fatal!("corrupt delta in pack");
    let mut at = 0;
    let mut size = || -> Option<u64> {
        let mut value = 0u64;
        let mut shift = 0;
        loop {
            let b = *delta.get(at)?;
            at += 1;
            if shift > 57 {
                return None;
            }
            value |= ((b & 0x7f) as u64) << shift;
            shift += 7;
            if b & 0x80 == 0 {
                return Some(value);
            }
        }
    };
    let base_size = size().ok_or_else(bad)?;
    let result_size = size().ok_or_else(bad)?;
    if base_size != base.len() as u64 || result_size > cap {
        return Err(bad());
    }
    let mut out = Vec::with_capacity(result_size as usize);
    while at < delta.len() {
        let op = delta[at];
        at += 1;
        if op & 0x80 != 0 {
            let mut field = |bits: std::ops::Range<u8>| -> Option<usize> {
                let mut value = 0;
                for (n, bit) in bits.enumerate() {
                    if op & (1 << bit) != 0 {
                        value |= (*delta.get(at)? as usize) << (8 * n);
                        at += 1;
                    }
                }
                Some(value)
            };
            let offset = field(0..4).ok_or_else(bad)?;
            let mut len = field(4..7).ok_or_else(bad)?;
            if len == 0 {
                len = 0x10000;
            }
            let part = base.get(offset..offset + len).ok_or_else(bad)?;
            out.extend_from_slice(part);
        } else if op != 0 {
            let part = delta.get(at..at + op as usize).ok_or_else(bad)?;
            out.extend_from_slice(part);
            at += op as usize;
        } else {
            return Err(bad());
        }
        if out.len() as u64 > result_size {
            return Err(bad());
        }
    }
    if out.len() as u64 != result_size {
        return Err(bad());
    }
    Ok(out)
}

/// The size of a delta's result, from the start of the delta.
fn delta_result_size(delta: &[u8]) -> Option<u64> {
    let mut at = 0;
    let mut value = 0;
    for _ in 0..2 {
        value = 0;
        let mut shift = 0;
        loop {
            let b = *delta.get(at)?;
            at += 1;
            if shift > 57 {
                return None;
            }
            value |= ((b & 0x7f) as u64) << shift;
            shift += 7;
            if b & 0x80 == 0 {
                break;
            }
        }
    }
    Some(value)
}

/// A zlib stream that is inflated straight into its result. The usual stream
/// interface keeps a window of 32 KiB for each stream, which costs more than
/// a commit does.
struct Inflater {
    state: Box<DecompressorOxide>,
    out: Vec<u8>,
    at: usize,
}

enum Fed {
    /// Took all of the input and waits for more.
    More,
    /// The result is full, but the stream goes on.
    Full,
    /// Ended, after this many bytes of the input.
    End(usize),
}

impl Inflater {
    /// For a result of `size` bytes, with a state that was used before.
    fn new(size: usize, state: Option<Box<DecompressorOxide>>) -> Self {
        let mut state = state.unwrap_or_default();
        state.init();
        Self {
            state,
            out: vec![0; size],
            at: 0,
        }
    }

    fn feed(&mut self, input: &[u8]) -> Res<Fed> {
        let flags = inflate_flags::TINFL_FLAG_PARSE_ZLIB_HEADER
            | inflate_flags::TINFL_FLAG_HAS_MORE_INPUT
            | inflate_flags::TINFL_FLAG_USING_NON_WRAPPING_OUTPUT_BUF;
        let (status, used, wrote) =
            decompress(&mut self.state, input, &mut self.out, self.at, flags);
        self.at += wrote;
        match status {
            TINFLStatus::Done => Ok(Fed::End(used)),
            TINFLStatus::NeedsMoreInput => Ok(Fed::More),
            TINFLStatus::HasMoreOutput => Ok(Fed::Full),
            _ => bail!("inflate: data stream error"),
        }
    }
}

/// Inflate a whole zlib stream that must give exactly `size` bytes. Returns
/// how much input it took.
pub(crate) fn inflate_exact(input: &[u8], size: usize) -> Res<(Vec<u8>, usize)> {
    let mut z = Inflater::new(size, None);
    match z.feed(input)? {
        Fed::End(used) if z.at == size => Ok((z.out, used)),
        Fed::More => bail!("inflate: data stream error"),
        _ => bail!("inflate: size mismatch"),
    }
}

/// The first bytes of a stream, at most `size`.
fn inflate_head(input: &[u8], size: usize) -> Res<Vec<u8>> {
    let mut z = Inflater::new(size, None);
    z.feed(input)?;
    z.out.truncate(z.at);
    Ok(z.out)
}

pub(crate) fn deflate(data: &[u8]) -> Vec<u8> {
    deflate_at(data, flate2::Compression::default())
}

/// As git does it for loose objects and patches: speed before size.
pub(crate) fn deflate_fast(data: &[u8]) -> Vec<u8> {
    deflate_at(data, flate2::Compression::fast())
}

fn deflate_at(data: &[u8], level: flate2::Compression) -> Vec<u8> {
    let mut z = flate2::write::ZlibEncoder::new(Vec::new(), level);
    // Writing to a Vec cannot fail.
    let _ = z.write_all(data);
    z.finish().unwrap_or_default()
}

pub(crate) struct Odb {
    pub(crate) host: Arc<Host>,
    /// Our objects directory, then its alternates.
    dirs: Vec<PathBuf>,
    packs: Mutex<Option<Vec<Arc<Pack>>>>,
    cache: Mutex<Cache>,
    /// Names of loose objects by first byte, listed when first asked for.
    loose: Mutex<HashMap<u8, Arc<HashSet<Oid>>>>,
    /// Kept between objects: making one costs as much as a small commit.
    inflater: Mutex<Option<Box<DecompressorOxide>>>,
    last_find: Mutex<Option<(usize, Oid, u64)>>,
    ahead: Mutex<Ahead>,
}

/// Commits that were read from a pack one after the other.
#[derive(Default)]
struct Ahead {
    pack: usize,
    last: u64,
    many: usize,
}

impl Odb {
    pub(crate) async fn open(host: &Arc<Host>, dir: PathBuf) -> Res<Self> {
        let mut dirs = vec![dir];
        // Alternates of alternates, five deep as in git.
        let mut next = 0;
        while next < dirs.len() && dirs.len() < 16 {
            let list = vfs_join(&dirs[next], "info/alternates");
            if let Some(text) = host.read_opt(&list).await? {
                for line in String::from_utf8_lossy(&text).lines() {
                    if line.is_empty() || line.starts_with('#') {
                        continue;
                    }
                    let path = crate::host::resolve(&dirs[next], line);
                    if !dirs.contains(&path) && host.is_dir(&path).await? {
                        dirs.push(path);
                    }
                }
            }
            next += 1;
        }
        if let Some(more) = host.var_set("GIT_ALTERNATE_OBJECT_DIRECTORIES") {
            dirs.extend(more.split(':').map(|p| host.resolve(p)));
        }
        Ok(Self {
            host: host.clone(),
            dirs,
            packs: Mutex::default(),
            cache: Mutex::default(),
            loose: Mutex::default(),
            inflater: Mutex::default(),
            last_find: Mutex::default(),
            ahead: Mutex::default(),
        })
    }

    pub(crate) fn dir(&self) -> &Path {
        &self.dirs[0]
    }

    pub(crate) fn alternates(&self) -> &[PathBuf] {
        &self.dirs[1..]
    }

    async fn packs(&self) -> Res<Vec<Arc<Pack>>> {
        if let Some(packs) = &*lock(&self.packs) {
            return Ok(packs.clone());
        }
        let mut found = Vec::new();
        for dir in &self.dirs {
            let dir = vfs_join(dir, "pack");
            for entry in self.host.list(&dir).await? {
                if entry.name.ends_with(".idx") {
                    let modified = entry.metadata.modified;
                    found.push((modified, vfs_join(&dir, &entry.name)));
                }
            }
        }
        // Newest first, as git does.
        found.sort_by_key(|a| std::cmp::Reverse(a.0));
        let mut packs = Vec::new();
        for (id, (_, path)) in found.iter().enumerate() {
            if let Some(pack) = Pack::open(&self.host, id, path).await? {
                packs.push(Arc::new(pack));
            }
        }
        *lock(&self.packs) = Some(packs.clone());
        Ok(packs)
    }

    /// Look at the disk again after a pack was added.
    pub(crate) fn refresh(&self) {
        *lock(&self.packs) = None;
        *lock(&self.last_find) = None;
        lock(&self.loose).clear();
        *lock(&self.cache) = Cache::default();
    }

    fn loose_path(dir: &Path, oid: &Oid) -> PathBuf {
        let hex = oid.hex();
        vfs_join(dir, format!("{}/{}", &hex[..2], &hex[2..]))
    }

    async fn loose_names(&self, first: u8) -> Res<Arc<HashSet<Oid>>> {
        if let Some(names) = lock(&self.loose).get(&first) {
            return Ok(names.clone());
        }
        let mut names = HashSet::new();
        for dir in &self.dirs {
            for entry in self
                .host
                .list(&vfs_join(dir, format!("{first:02x}")))
                .await?
            {
                if let Some(oid) = Oid::parse(&format!("{first:02x}{}", entry.name)) {
                    names.insert(oid);
                }
            }
        }
        let names = Arc::new(names);
        lock(&self.loose).insert(first, names.clone());
        Ok(names)
    }

    // ---- reading ----

    pub(crate) async fn read(&self, oid: &Oid) -> Res<Arc<Object>> {
        self.read_opt(oid)
            .await?
            .ok_or_else(|| fatal!("unable to read {oid}"))
    }

    pub(crate) async fn read_opt(&self, oid: &Oid) -> Res<Option<Arc<Object>>> {
        self.host.tick(4).await?;
        if let Some(object) = lock(&self.cache).get(&Key::Oid(*oid)) {
            return Ok(Some(object));
        }
        for pack in self.packs().await? {
            if let Some(offset) = self.find(&pack, oid).await? {
                let object = self.packed(&pack, offset).await?;
                if object.kind == Kind::Commit {
                    self.read_ahead(&pack, offset).await?;
                }
                return Ok(Some(object));
            }
        }
        if let Some(object) = self.read_loose(oid).await? {
            let object = Arc::new(object);
            lock(&self.cache).put(Key::Oid(*oid), &object, self.host.settings.cache_bytes);
            return Ok(Some(object));
        }
        if *oid == Oid::EMPTY_TREE {
            return Ok(Some(Arc::new(Object {
                kind: Kind::Tree,
                data: Vec::new(),
                lease: Default::default(),
            })));
        }
        Ok(None)
    }

    fn check_size(&self, size: u64) -> Res<()> {
        let max = self.host.settings.max_object_bytes;
        if size > max {
            bail!("object of {size} bytes is larger than the limit of {max} bytes");
        }
        Ok(())
    }

    async fn read_loose(&self, oid: &Oid) -> Res<Option<Object>> {
        for dir in &self.dirs {
            let Some(bytes) = self.host.read_opt(&Self::loose_path(dir, oid)).await? else {
                continue;
            };
            let (kind, size, at) =
                loose_header(&bytes).ok_or_else(|| fatal!("loose object {oid} is corrupt"))?;
            self.check_size(size)?;
            let lease = self.host.lease(size as usize + at)?;
            self.host.tick(1 + size / 1024).await?;
            let (mut data, _) = inflate_exact(&bytes, size as usize + at)
                .map_err(|_| fatal!("loose object {oid} is corrupt"))?;
            data.drain(..at);
            return Ok(Some(Object { kind, data, lease }));
        }
        Ok(None)
    }

    /// Where a pack has an object. The last answer is kept: it is common to
    /// ask whether something is there, and then for it.
    async fn find(&self, pack: &Pack, oid: &Oid) -> Res<Option<u64>> {
        if let Some((id, known, offset)) = *lock(&self.last_find)
            && id == pack.id
            && known == *oid
        {
            return Ok(Some(offset));
        }
        let offset = pack.find(oid).await?;
        if let Some(offset) = offset {
            *lock(&self.last_find) = Some((pack.id, *oid, offset));
        }
        Ok(offset)
    }

    /// Packs keep commits side by side, in about the order of a walk. After
    /// some reads close to each other, take the next ones along: their names
    /// follow from their content, which saves the search in the index.
    async fn read_ahead(&self, pack: &Arc<Pack>, offset: u64) -> Res<()> {
        let many = {
            let mut ahead = lock(&self.ahead);
            let near = ahead.pack == pack.id && offset.abs_diff(ahead.last) < 1 << 20;
            ahead.many = if near {
                (ahead.many * 2).clamp(2, 64)
            } else {
                0
            };
            (ahead.pack, ahead.last) = (pack.id, offset);
            ahead.many
        };
        if many == 0 {
            return Ok(());
        }
        let file = pack.data(&self.host).await?;
        let cap = self.host.settings.cache_bytes;
        let mut at = offset;
        for n in 0..=many {
            let Ok((EntryKind::Whole(Kind::Commit), size, used)) =
                entry_header(&file.read(at, 32).await?, at)
            else {
                break;
            };
            if size > 1 << 16 {
                break;
            }
            let lease = self.host.lease(size as usize)?;
            let Ok((data, end)) = self.inflate_to(&file, at + used as u64, size).await else {
                break;
            };
            at = end;
            if n > 0 {
                let Some(oid) = crate::hash::object_id("commit", &data) else {
                    break;
                };
                let object = Arc::new(Object {
                    kind: Kind::Commit,
                    data,
                    lease,
                });
                lock(&self.cache).put(Key::Oid(oid), &object, cap);
                lock(&self.ahead).last = at;
            }
        }
        Ok(())
    }

    async fn inflate_at(&self, file: &PartFile, offset: u64, size: u64) -> Res<Vec<u8>> {
        Ok(self.inflate_to(file, offset, size).await?.0)
    }

    /// Inflate the data of a pack entry. Also gives where it ends.
    async fn inflate_to(&self, file: &PartFile, offset: u64, size: u64) -> Res<(Vec<u8>, u64)> {
        self.check_size(size)?;
        self.host.tick(1 + size / 1024).await?;
        let mut z = Inflater::new(size as usize, lock(&self.inflater).take());
        let mut at = offset;
        // Most entries are small and fit in the first part.
        let mut want = (size as usize).saturating_add(64).min(8192);
        loop {
            let input = file.read(at, want).await?;
            match z
                .feed(&input)
                .map_err(|_| fatal!("inflate: data stream error in pack at offset {offset}"))?
            {
                Fed::End(used) if z.at as u64 == size => {
                    at += used as u64;
                    break;
                }
                Fed::More if !input.is_empty() => at += input.len() as u64,
                Fed::More => bail!("inflate: data stream error in pack at offset {offset}"),
                _ => bail!("inflate: size mismatch in pack at offset {offset}"),
            }
            want = 16 * 1024;
        }
        *lock(&self.inflater) = Some(z.state);
        Ok((z.out, at))
    }

    async fn packed(&self, pack: &Arc<Pack>, offset: u64) -> Res<Arc<Object>> {
        let file = pack.data(&self.host).await?;
        let cap = self.host.settings.cache_bytes;
        // Walk down to a base that is whole or known, then apply the deltas.
        let mut chain: Vec<(u64, u64, u64)> = Vec::new();
        let mut at = offset;
        let mut object = loop {
            if let Some(object) = lock(&self.cache).get(&Key::Pack(pack.id, at)) {
                break object;
            }
            let (kind, size, used) = entry_header(&file.read(at, 32).await?, at)?;
            let data_at = at + used as u64;
            match kind {
                EntryKind::Whole(kind) => {
                    self.check_size(size)?;
                    let lease = self.host.lease(size as usize)?;
                    let data = self.inflate_at(&file, data_at, size).await?;
                    let object = Arc::new(Object { kind, data, lease });
                    lock(&self.cache).put(Key::Pack(pack.id, at), &object, cap);
                    break object;
                }
                EntryKind::Offset(base) => {
                    chain.push((at, data_at, size));
                    at = base;
                }
                EntryKind::Ref(base) => {
                    chain.push((at, data_at, size));
                    at = pack
                        .find(&base)
                        .await?
                        .ok_or_else(|| fatal!("delta base {base} is missing from its pack"))?;
                }
            }
            if chain.len() > MAX_CHAIN {
                bail!("delta chain in pack is too long");
            }
        };
        while let Some((at, data_at, size)) = chain.pop() {
            let _lease = self.host.lease(size as usize)?;
            let delta = self.inflate_at(&file, data_at, size).await?;
            let result =
                delta_result_size(&delta).ok_or_else(|| fatal!("corrupt delta in pack"))?;
            self.check_size(result)?;
            let lease = self.host.lease(result as usize)?;
            self.host.tick(1 + result / 4096).await?;
            let data = apply_delta(&object.data, &delta, self.host.settings.max_object_bytes)?;
            object = Arc::new(Object {
                kind: object.kind,
                data,
                lease,
            });
            lock(&self.cache).put(Key::Pack(pack.id, at), &object, cap);
        }
        Ok(object)
    }

    /// Kind and size without inflating the object.
    pub(crate) async fn header(&self, oid: &Oid) -> Res<Option<(Kind, u64)>> {
        self.host.tick(2).await?;
        for pack in self.packs().await? {
            let Some(mut at) = self.find(&pack, oid).await? else {
                continue;
            };
            let file = pack.data(&self.host).await?;
            let mut result = None;
            for _ in 0..MAX_CHAIN {
                let (kind, size, used) = entry_header(&file.read(at, 32).await?, at)?;
                if result.is_none() {
                    result = Some(match kind {
                        EntryKind::Whole(_) => size,
                        _ => {
                            // Mostly the first bytes tell, but the tables of
                            // a stream alone can take up to 290.
                            let mut found = None;
                            for len in [64, 512] {
                                let start = file.read(at + used as u64, len).await?;
                                found = delta_result_size(&inflate_head(&start, 32)?);
                                if found.is_some() {
                                    break;
                                }
                            }
                            found.ok_or_else(|| fatal!("corrupt delta in pack"))?
                        }
                    });
                }
                at = match kind {
                    EntryKind::Whole(kind) => return Ok(result.map(|size| (kind, size))),
                    EntryKind::Offset(base) => base,
                    EntryKind::Ref(base) => pack
                        .find(&base)
                        .await?
                        .ok_or_else(|| fatal!("delta base {base} is missing from its pack"))?,
                };
            }
            bail!("delta chain in pack is too long");
        }
        for dir in &self.dirs {
            if let Some(bytes) = self.host.read_opt(&Self::loose_path(dir, oid)).await? {
                let (kind, size, _) =
                    loose_header(&bytes).ok_or_else(|| fatal!("loose object {oid} is corrupt"))?;
                return Ok(Some((kind, size)));
            }
        }
        Ok((*oid == Oid::EMPTY_TREE).then_some((Kind::Tree, 0)))
    }

    pub(crate) async fn contains(&self, oid: &Oid) -> Res<bool> {
        self.host.tick(2).await?;
        if lock(&self.cache).get(&Key::Oid(*oid)).is_some() {
            return Ok(true);
        }
        for pack in self.packs().await? {
            if self.find(&pack, oid).await?.is_some() {
                return Ok(true);
            }
        }
        Ok(self.loose_names(oid.0[0]).await?.contains(oid))
    }

    pub(crate) async fn in_pack(&self, oid: &Oid) -> Res<bool> {
        for pack in self.packs().await? {
            if self.find(&pack, oid).await?.is_some() {
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub(crate) async fn blob(&self, oid: &Oid) -> Res<Arc<Object>> {
        let object = self.read(oid).await?;
        if object.kind != Kind::Blob {
            bail!("object {oid} is a {}, not a blob", object.kind);
        }
        Ok(object)
    }

    pub(crate) async fn tree(&self, oid: &Oid) -> Res<Vec<TreeEntry>> {
        let object = self.read(oid).await?;
        if object.kind != Kind::Tree {
            bail!("object {oid} is a {}, not a tree", object.kind);
        }
        self.host.tick(1 + object.data.len() as u64 / 256).await?;
        parse_tree(&object.data)
    }

    /// Mode and object of an entry, the first of that name.
    pub(crate) async fn find_in_tree(&self, tree: &Oid, name: &str) -> Res<Option<(u32, Oid)>> {
        let object = self.read(tree).await?;
        if object.kind != Kind::Tree {
            bail!("object {tree} is a {}, not a tree", object.kind);
        }
        self.host.tick(1 + object.data.len() as u64 / 1024).await?;
        crate::object::find_in_tree(&object.data, name)
    }

    pub(crate) async fn commit(&self, oid: &Oid) -> Res<Commit> {
        let object = self.read(oid).await?;
        if object.kind != Kind::Commit {
            return Err(crate::error::GitError::error(
                128,
                format!("Object {oid} is a {}, not a commit", object.kind),
            ));
        }
        Commit::parse(&object.data)
    }

    pub(crate) async fn tag(&self, oid: &Oid) -> Res<Tag> {
        let object = self.read(oid).await?;
        if object.kind != Kind::Tag {
            bail!("object {oid} is a {}, not a tag", object.kind);
        }
        Tag::parse(&object.data)
    }

    // ---- names ----

    /// All objects whose name starts with `prefix` (4 or more digits).
    pub(crate) async fn with_prefix(&self, prefix: &str) -> Res<Vec<Oid>> {
        let padded = format!("{prefix:0<40}");
        let Some(low) = Oid::parse(&padded) else {
            return Ok(Vec::new());
        };
        let mut found = Vec::new();
        for pack in self.packs().await? {
            let mut at = pack.lower_bound(&low).await?;
            while at < pack.count && found.len() < 1000 {
                let name = pack.name(at).await?;
                if !name.starts_with(prefix) {
                    break;
                }
                found.push(name);
                at += 1;
            }
        }
        let loose = self.loose_names(low.0[0]).await?;
        found.extend(loose.iter().filter(|o| o.starts_with(prefix)));
        found.sort_unstable();
        found.dedup();
        Ok(found)
    }

    /// How many objects there are, roughly, as git estimates it.
    async fn rough_count(&self) -> Res<u64> {
        let packed: u64 = self.packs().await?.iter().map(|p| p.count as u64).sum();
        let loose = self.loose_names(0x17).await?.len() as u64 * 256;
        Ok(packed + loose)
    }

    /// How many digits a short name gets in this repository, when the
    /// configuration does not say.
    pub(crate) async fn auto_abbrev(&self) -> Res<usize> {
        let bits = 64 - self.rough_count().await?.leading_zeros() as usize;
        Ok(bits.div_ceil(2).max(7))
    }

    /// The shortest unique name of at least `min` digits.
    pub(crate) async fn abbrev(&self, oid: &Oid, min: usize) -> Res<String> {
        let mut len = min;
        let hex = oid.hex();
        if len >= 40 {
            return Ok(hex);
        }
        self.host.tick(1).await?;
        for pack in self.packs().await? {
            let at = pack.lower_bound(oid).await?;
            for n in [at.checked_sub(1), Some(at), at.checked_add(1)]
                .into_iter()
                .flatten()
            {
                if n < pack.count {
                    let other = pack.name(n).await?;
                    if other != *oid {
                        len = len.max(other.common_digits(oid) + 1);
                    }
                }
            }
        }
        for other in self.loose_names(oid.0[0]).await?.iter() {
            if other != oid {
                len = len.max(other.common_digits(oid) + 1);
            }
        }
        Ok(hex[..len.min(40)].to_string())
    }

    /// Loose objects with the size of their files.
    pub(crate) async fn loose_objects(&self) -> Res<Vec<(Oid, u64)>> {
        let mut out = Vec::new();
        for first in 0..=255u8 {
            let dir = vfs_join(self.dir(), format!("{first:02x}"));
            for entry in self.host.list(&dir).await? {
                if let Some(oid) = Oid::parse(&format!("{first:02x}{}", entry.name)) {
                    out.push((oid, entry.metadata.size));
                }
            }
        }
        Ok(out)
    }

    /// Number of packs, objects in them, and their size in bytes.
    pub(crate) async fn pack_totals(&self) -> Res<(usize, u64, u64)> {
        let packs = self.packs().await?;
        let mut size = 0;
        for pack in &packs {
            size += pack.idx.size + pack.data(&self.host).await?.size;
        }
        Ok((
            packs.len(),
            packs.iter().map(|p| p.count as u64).sum(),
            size,
        ))
    }

    /// Every object, sorted by name.
    pub(crate) async fn all(&self) -> Res<Vec<Oid>> {
        let mut out: Vec<Oid> = self
            .loose_objects()
            .await?
            .into_iter()
            .map(|l| l.0)
            .collect();
        for pack in self.packs().await? {
            let _lease = self.host.lease(pack.count as usize * 20)?;
            for n in 0..pack.count {
                self.host.tick(1).await?;
                out.push(pack.name(n).await?);
            }
        }
        out.sort_unstable();
        out.dedup();
        Ok(out)
    }

    // ---- writing ----

    /// Store an object as a loose file, unless it is already there.
    pub(crate) async fn write(&self, kind: Kind, data: &[u8]) -> Res<Oid> {
        self.host.tick(1 + data.len() as u64 / 512).await?;
        self.check_size(data.len() as u64)?;
        let oid = object_id(kind.name(), data)
            .ok_or_else(|| fatal!("SHA-1 collision attack detected"))?;
        if self.contains(&oid).await? {
            return Ok(oid);
        }
        let mut raw = format!("{} {}\0", kind.name(), data.len()).into_bytes();
        let _lease = self.host.lease(data.len() * 2)?;
        raw.extend_from_slice(data);
        let packed = deflate_fast(&raw);
        let path = Self::loose_path(self.dir(), &oid);
        let temp = self.host.temp_beside(&path);
        self.host.write(&temp, &packed).await?;
        let _ = self.host.fs.chmod(&temp, 0o444).await;
        self.host.rename(&temp, &path).await?;
        let mut loose = lock(&self.loose);
        if let Some(names) = loose.get_mut(&oid.0[0]) {
            Arc::make_mut(names).insert(oid);
        }
        Ok(oid)
    }
}

/// Kind, size, and the length of the header of a loose object.
fn loose_header(bytes: &[u8]) -> Option<(Kind, u64, usize)> {
    let head = inflate_head(bytes, 64).ok()?;
    let nul = head.iter().position(|b| *b == 0)?;
    let text = &head[..nul];
    let space = text.iter().position(|b| *b == b' ')?;
    let size = std::str::from_utf8(&text[space + 1..]).ok()?.parse().ok()?;
    Some((Kind::parse(&text[..space])?, size, nul + 1))
}

/// A checksum over bytes, for packs and indexes.
pub(crate) fn sha1(parts: &[&[u8]]) -> Res<Oid> {
    let mut hasher = Hasher::default();
    for part in parts {
        hasher.update(part);
    }
    hasher
        .finish()
        .ok_or_else(|| fatal!("SHA-1 collision attack detected"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deltas() {
        // copy 3 bytes from 1, insert "xy"
        let delta = [5, 5, 0x91, 1, 3, 2, b'x', b'y'];
        assert_eq!(apply_delta(b"abcde", &delta, 100).unwrap(), b"bcdxy");
        assert!(apply_delta(b"abcd", &delta, 100).is_err());
        assert!(apply_delta(b"abcde", &delta, 4).is_err());
        assert!(apply_delta(b"abcde", &[5, 5, 0x91, 4, 3], 100).is_err());
        assert!(apply_delta(b"abcde", &[5, 1, 0], 100).is_err());
        for cut in 0..delta.len() {
            assert!(apply_delta(b"abcde", &delta[..cut], 100).is_err());
        }
    }

    #[test]
    fn a_bomb_stops_at_its_declared_size() {
        let bomb = deflate(&vec![0; 1 << 20]);
        assert!(inflate_exact(&bomb, 100).is_err());
        assert!(inflate_exact(&bomb, 2 << 20).is_err());
        assert_eq!(inflate_exact(&bomb, 1 << 20).unwrap().0.len(), 1 << 20);
        assert!(inflate_exact(&bomb[..20], 1 << 20).is_err());
    }

    #[test]
    fn entry_headers() {
        assert_eq!(
            entry_header(&[0xb5, 0x01], 12).unwrap(),
            (EntryKind::Whole(Kind::Blob), 21, 2)
        );
        // Offset deltas point back, never forward or at themselves.
        assert!(entry_header(&[0x60, 0], 12).is_err());
        assert!(entry_header(&[0x60, 12], 12).is_err());
        assert_eq!(
            entry_header(&[0x60, 11], 12).unwrap().0,
            EntryKind::Offset(1)
        );
        assert!(entry_header(&[0xff; 40], 12).is_err());
    }
}
