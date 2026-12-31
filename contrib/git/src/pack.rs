//! Packs that come in from a remote and packs that we write.
//!
//! THREAT[TM-GIT-018]: a pack from the network is checked completely before
//! anything refers to it: its checksum, every entry, every delta base, and the
//! name of every object, which we compute and never take from the sender.

use std::collections::HashMap;
use std::sync::Arc;

use bashkit::vfs_join;

use crate::error::{Res, bail, fatal};
use crate::hash::{Oid, object_id};
use crate::object::{Commit, Kind, Tag};
use crate::odb::{EntryKind, Odb, apply_delta, be32, deflate, entry_header, inflate_exact, sha1};

struct Entry {
    offset: usize,
    data_at: usize,
    size: usize,
    end: usize,
    kind: EntryKind,
    oid: Option<Oid>,
}

/// The names of the objects in a pack.
pub(crate) struct Indexed {
    /// Objects that others in the pack refer to and that are nowhere: who
    /// refers, and to what.
    pub(crate) missing: Vec<(Oid, Oid)>,
}

/// What objects refer to. Kept once for each name.
struct Links<'a> {
    host: &'a crate::host::Host,
    to: HashMap<Oid, Oid>,
    /// Parents of commits, where a shallow history may end, so all count.
    parents: Vec<(Oid, Oid)>,
    leases: Vec<crate::host::Lease>,
}

impl Links<'_> {
    fn add(&mut self, from: Oid, kind: Kind, data: &[u8]) -> Res<()> {
        let before = self.to.len() + self.parents.len();
        match kind {
            Kind::Blob => return Ok(()),
            Kind::Tree => {
                // Entry by entry, without the names.
                let mut rest = data;
                while let Some(end) = rest.iter().position(|b| *b == 0) {
                    let Some(oid) = rest.get(end + 1..end + 21).and_then(Oid::from_bytes) else {
                        bail!("object {from}: tree is cut short");
                    };
                    if !rest.starts_with(b"160000 ") {
                        self.to.entry(oid).or_insert(from);
                    }
                    rest = &rest[end + 21..];
                }
            }
            Kind::Commit => {
                let commit = Commit::parse(data)?;
                self.to.entry(commit.tree).or_insert(from);
                self.parents
                    .extend(commit.parents.iter().map(|p| (from, *p)));
            }
            Kind::Tag => {
                self.to.entry(Tag::parse(data)?.target).or_insert(from);
            }
        }
        let more = self.to.len() + self.parents.len() - before;
        if more > 0 {
            self.leases.push(self.host.lease(more * 48)?);
        }
        Ok(())
    }
}

/// Check a pack and store it with its index.
///
/// Objects that the pack refers to and nobody has make it useless, so then
/// nothing is kept. `shallow`: commits whose parents may be missing.
pub(crate) async fn store(
    odb: &Odb,
    pack: &[u8],
    shallow: &std::collections::HashSet<Oid>,
) -> Res<Indexed> {
    let host = &odb.host;
    if pack.len() < 32 || &pack[..4] != b"PACK" || be32(&pack[4..8]) != 2 {
        bail!("pack signature mismatch");
    }
    let count = be32(&pack[8..12]) as usize;
    let body = pack.len() - 20;
    // An entry takes at least two bytes and a checksum.
    if count > body {
        bail!("pack has fewer objects than its header says");
    }
    host.tick(pack.len() as u64 / 4096).await?;
    if sha1(&[&pack[..body]])?.0 != pack[body..] {
        bail!("pack is corrupted (SHA1 mismatch)");
    }
    let _lease = host.lease(count * std::mem::size_of::<Entry>())?;
    let mut entries: Vec<Entry> = Vec::with_capacity(count);
    let mut by_offset = HashMap::with_capacity(count);
    let max = host.settings.max_object_bytes as usize;
    let mut links = Links {
        host,
        to: HashMap::new(),
        parents: Vec::new(),
        leases: Vec::new(),
    };
    let mut at = 12;
    for n in 0..count {
        let (kind, size, used) = entry_header(&pack[at..body], at as u64)?;
        let size = size as usize;
        if size > max {
            bail!("object of {size} bytes is larger than the limit of {max} bytes");
        }
        host.tick(2 + size as u64 / 1024).await?;
        let _data = host.lease(size)?;
        let (data, len) = inflate_exact(&pack[at + used..body], size)?;
        let oid = match kind {
            EntryKind::Whole(kind) => {
                let oid = name_of(kind, &data)?;
                links.add(oid, kind, &data)?;
                Some(oid)
            }
            _ => None,
        };
        by_offset.insert(at, n);
        entries.push(Entry {
            offset: at,
            data_at: at + used,
            size,
            end: at + used + len,
            kind,
            oid,
        });
        at += used + len;
    }
    if at != body {
        bail!("pack has junk at the end");
    }
    resolve(odb, pack, &mut entries, &by_offset, &mut links).await?;

    let mut order: Vec<usize> = (0..count).collect();
    order.sort_by_key(|n| entries[*n].oid);
    let named: Vec<(Oid, u32, u64)> = order
        .iter()
        .map(|n| {
            let e = &entries[*n];
            let mut crc = flate2::Crc::new();
            crc.update(&pack[e.offset..e.end]);
            (e.oid.unwrap_or_default(), crc.sum(), e.offset as u64)
        })
        .collect();
    let mut missing = Vec::new();
    let parents = links
        .parents
        .iter()
        .filter(|(from, _)| !shallow.contains(from));
    let known: std::collections::HashSet<Oid> = named.iter().map(|n| n.0).collect();
    for (to, from) in links
        .to
        .iter()
        .map(|(to, from)| (*to, *from))
        .chain(parents.map(|(from, to)| (*to, *from)))
    {
        host.tick(1).await?;
        if !known.contains(&to) && !odb.contains(&to).await? {
            missing.push((from, to));
        }
    }
    missing.sort_unstable();
    if missing.is_empty() {
        save(odb, pack, &named).await?;
    }
    Ok(Indexed { missing })
}

fn name_of(kind: Kind, data: &[u8]) -> Res<Oid> {
    object_id(kind.name(), data).ok_or_else(|| fatal!("SHA-1 collision attack detected"))
}

/// Name every delta: from each base down, so that one chain is in memory.
async fn resolve(
    odb: &Odb,
    pack: &[u8],
    entries: &mut [Entry],
    by_offset: &HashMap<usize, usize>,
    links: &mut Links<'_>,
) -> Res<()> {
    let host = &odb.host;
    let mut children: HashMap<usize, Vec<usize>> = HashMap::new();
    let mut by_name: HashMap<Oid, Vec<usize>> = HashMap::new();
    let mut left = 0;
    for (n, entry) in entries.iter().enumerate() {
        match entry.kind {
            EntryKind::Whole(_) => continue,
            EntryKind::Offset(base) => {
                let base = by_offset
                    .get(&(base as usize))
                    .ok_or_else(|| fatal!("delta base offset is out of bound"))?;
                children.entry(*base).or_default().push(n);
            }
            EntryKind::Ref(base) => by_name.entry(base).or_default().push(n),
        }
        left += 1;
    }
    let roots: Vec<usize> = (0..entries.len())
        .filter(|n| matches!(entries[*n].kind, EntryKind::Whole(_)))
        .collect();
    for root in roots {
        let EntryKind::Whole(kind) = entries[root].kind else {
            continue;
        };
        let mut waiting = children.remove(&root).unwrap_or_default();
        if let Some(oid) = entries[root].oid {
            waiting.extend(by_name.remove(&oid).unwrap_or_default());
        }
        if waiting.is_empty() {
            continue;
        }
        let lease = host.lease(entries[root].size)?;
        let (data, _) = inflate_exact(&pack[entries[root].data_at..], entries[root].size)?;
        let mut stack = vec![(Arc::new((data, lease)), waiting)];
        while let Some((base, waiting)) = stack.last_mut() {
            let Some(n) = waiting.pop() else {
                stack.pop();
                continue;
            };
            let base = base.clone();
            let (data_at, size) = (entries[n].data_at, entries[n].size);
            let _delta = host.lease(size)?;
            let (delta, _) = inflate_exact(&pack[data_at..], size)?;
            let data = apply_delta(&base.0, &delta, host.settings.max_object_bytes)?;
            host.tick(2 + data.len() as u64 / 1024).await?;
            let lease = host.lease(data.len())?;
            let oid = name_of(kind, &data)?;
            links.add(oid, kind, &data)?;
            entries[n].oid = Some(oid);
            left -= 1;
            let mut next = children.remove(&n).unwrap_or_default();
            next.extend(by_name.remove(&oid).unwrap_or_default());
            if !next.is_empty() {
                stack.push((Arc::new((data, lease)), next));
            }
        }
    }
    if left > 0 {
        // We never ask for thin packs.
        bail!("pack has {left} unresolved deltas");
    }
    Ok(())
}

/// Write a pack with its index. `named`: name, checksum and offset, sorted.
async fn save(odb: &Odb, pack: &[u8], named: &[(Oid, u32, u64)]) -> Res<()> {
    if named.is_empty() {
        return Ok(());
    }
    let trailer = &pack[pack.len() - 20..];
    let _lease = odb.host.lease(named.len() * 36 + 1200)?;
    let mut idx = vec![0xff, b't', b'O', b'c', 0, 0, 0, 2];
    let mut seen = 0u32;
    for first in 0..=255u8 {
        while (seen as usize) < named.len() && named[seen as usize].0.0[0] <= first {
            seen += 1;
        }
        idx.extend(seen.to_be_bytes());
    }
    for (oid, _, _) in named {
        idx.extend(oid.0);
    }
    for (_, crc, _) in named {
        idx.extend(crc.to_be_bytes());
    }
    let mut large = Vec::new();
    for (_, _, offset) in named {
        if *offset < 0x8000_0000 {
            idx.extend((*offset as u32).to_be_bytes());
        } else {
            idx.extend((0x8000_0000 | (large.len() / 8) as u32).to_be_bytes());
            large.extend(offset.to_be_bytes());
        }
    }
    idx.extend(large);
    idx.extend(trailer);
    let sum = sha1(&[&idx])?;
    idx.extend(sum.0);

    // The same objects, in the order they have in the pack.
    let mut order: Vec<u32> = (0..named.len() as u32).collect();
    order.sort_unstable_by_key(|n| named[*n as usize].2);
    let mut rev = b"RIDX\0\0\0\x01\0\0\0\x01".to_vec();
    rev.extend(order.iter().flat_map(|n| n.to_be_bytes()));
    rev.extend(trailer);
    let sum = sha1(&[&rev])?;
    rev.extend(sum.0);

    let name = Oid::from_bytes(trailer).unwrap_or_default();
    let dir = vfs_join(odb.dir(), "pack");
    let host = &odb.host;
    for (ext, content) in [("pack", pack), ("rev", &rev[..]), ("idx", &idx[..])] {
        // The index last: a pack without one is ignored.
        let path = vfs_join(&dir, format!("pack-{name}.{ext}"));
        if !host.exists(&path).await? {
            host.replace(&path, content).await?;
            let _ = host.fs.chmod(&path, 0o444).await;
        }
    }
    odb.refresh();
    Ok(())
}

/// Build a pack with these objects, each stored whole.
pub(crate) async fn build(odb: &Odb, objects: &[Oid]) -> Res<(Vec<u8>, Vec<crate::host::Lease>)> {
    let mut out = Vec::new();
    out.extend(b"PACK\0\0\0\x02");
    out.extend((objects.len() as u32).to_be_bytes());
    let mut leases = Vec::new();
    for oid in objects {
        let object = odb.read(oid).await?;
        let before = out.len();
        let mut size = object.data.len();
        let kind = match object.kind {
            Kind::Commit => 1u8,
            Kind::Tree => 2,
            Kind::Blob => 3,
            Kind::Tag => 4,
        };
        let mut byte = kind << 4 | (size & 15) as u8;
        size >>= 4;
        while size > 0 {
            out.push(byte | 0x80);
            byte = (size & 0x7f) as u8;
            size >>= 7;
        }
        out.push(byte);
        out.extend(deflate(&object.data));
        leases.push(odb.host.lease(out.len() - before)?);
        odb.host.tick(2 + object.data.len() as u64 / 512).await?;
    }
    let sum = sha1(&[&out])?;
    out.extend(sum.0);
    Ok((out, leases))
}
