//! Persisted index snapshot.
//!
//! Format (little endian), version 1:
//!
//! ```text
//! header (64 bytes)
//!   magic      [u8; 8]  "MSFIDX\0\x01"
//!   version    u32
//!   node_size  u32      (40)
//!   nodes      u64      count
//!   names      u64      arena length in bytes
//!   roots      u32      count
//!   epoch      u32      identifies the node numbering
//!   config     u64      hash of the settings that shape the index
//!   checksum   u64      XXH3-64 of the payload
//!   saved_at   i64      Unix seconds
//! payload
//!   nodes      node_size × count   (parent u32, name_off u32, name_len u16, lower_len u16,
//!                                   flags u16, kind u8, depth u8, size u64, mtime i64, btime i64)
//!   names      bytes
//!   roots      (node u32, path_len u32, path bytes) × count
//! ```
//!
//! The payload is a straight dump of the in-memory arrays, so loading is a single read, a checksum
//! pass and a linear decode; derived tables (children lists, free lists) are rebuilt afterwards.

use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use xxhash_rust::xxh3::{Xxh3, xxh3_64};

use super::{Index, Node, RootInfo, flags};

const MAGIC: &[u8; 8] = b"MSFIDX\0\x01";
const VERSION: u32 = 1;
const NODE_SIZE: usize = 40;
const HEADER: usize = 64;

/// Runtime-only flags that are not persisted.
const VOLATILE: u16 = flags::WATCHED | flags::FRECENT;

/// Data copied out of the index for saving without holding its lock while writing.
pub struct SnapshotData {
    pub nodes: Vec<Node>,
    pub names: Vec<u8>,
    pub roots: Vec<RootInfo>,
    pub epoch: u32,
}

impl Index {
    pub(crate) fn snapshot_data(&self) -> SnapshotData {
        SnapshotData {
            nodes: self.nodes.clone(),
            names: self.names.clone(),
            roots: self.roots.clone(),
            epoch: self.epoch,
        }
    }
}

fn encode_node(n: &Node, out: &mut [u8]) {
    out[0..4].copy_from_slice(&n.parent.to_le_bytes());
    out[4..8].copy_from_slice(&n.name_off.to_le_bytes());
    out[8..10].copy_from_slice(&n.name_len.to_le_bytes());
    out[10..12].copy_from_slice(&n.lower_len.to_le_bytes());
    out[12..14].copy_from_slice(&(n.flags & !VOLATILE).to_le_bytes());
    out[14] = n.kind;
    out[15] = n.depth;
    out[16..24].copy_from_slice(&n.size.to_le_bytes());
    out[24..32].copy_from_slice(&n.mtime.to_le_bytes());
    out[32..40].copy_from_slice(&n.btime.to_le_bytes());
}

fn decode_node(b: &[u8]) -> Node {
    let u32_at = |i: usize| u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
    let u16_at = |i: usize| u16::from_le_bytes([b[i], b[i + 1]]);
    let u64_at = |i: usize| u64::from_le_bytes(b[i..i + 8].try_into().unwrap());
    Node {
        parent: u32_at(0),
        name_off: u32_at(4),
        name_len: u16_at(8),
        lower_len: u16_at(10),
        flags: u16_at(12),
        kind: b[14],
        depth: b[15],
        size: u64_at(16),
        mtime: u64_at(24) as i64,
        btime: u64_at(32) as i64,
    }
}

/// Writes a snapshot atomically (temporary file + rename).
pub fn save(path: &Path, data: &SnapshotData, config_hash: u64) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension(format!("tmp-{}", std::process::id()));
    let res = (|| {
        let f = std::fs::File::create(&tmp)?;
        let mut w = io::BufWriter::with_capacity(1 << 20, f);
        w.write_all(&[0u8; HEADER])?;
        let mut h = Xxh3::new();
        let mut chunk = vec![0u8; NODE_SIZE * 4096];
        for group in data.nodes.chunks(4096) {
            let bytes = &mut chunk[..group.len() * NODE_SIZE];
            for (n, out) in group
                .iter()
                .zip(bytes.as_chunks_mut::<NODE_SIZE>().0.iter_mut())
            {
                encode_node(n, out);
            }
            h.update(bytes);
            w.write_all(bytes)?;
        }
        h.update(&data.names);
        w.write_all(&data.names)?;
        for r in &data.roots {
            let p = r.path.as_os_str().as_bytes();
            let mut rec = Vec::with_capacity(8 + p.len());
            rec.extend_from_slice(&r.node.to_le_bytes());
            rec.extend_from_slice(&(p.len() as u32).to_le_bytes());
            rec.extend_from_slice(p);
            h.update(&rec);
            w.write_all(&rec)?;
        }
        let mut header = [0u8; HEADER];
        header[0..8].copy_from_slice(MAGIC);
        header[8..12].copy_from_slice(&VERSION.to_le_bytes());
        header[12..16].copy_from_slice(&(NODE_SIZE as u32).to_le_bytes());
        header[16..24].copy_from_slice(&(data.nodes.len() as u64).to_le_bytes());
        header[24..32].copy_from_slice(&(data.names.len() as u64).to_le_bytes());
        header[32..36].copy_from_slice(&(data.roots.len() as u32).to_le_bytes());
        header[36..40].copy_from_slice(&data.epoch.to_le_bytes());
        header[40..48].copy_from_slice(&config_hash.to_le_bytes());
        header[48..56].copy_from_slice(&h.digest().to_le_bytes());
        header[56..64].copy_from_slice(&crate::sys::now().to_le_bytes());
        let mut f = w.into_inner().map_err(|e| e.into_error())?;
        f.seek(SeekFrom::Start(0))?;
        f.write_all(&header)?;
        f.sync_data()?;
        Ok(())
    })();
    match res {
        Ok(()) => std::fs::rename(&tmp, path),
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            Err(e)
        }
    }
}

/// Why a snapshot was not used.
#[derive(Debug)]
pub enum LoadError {
    Missing,
    Io(io::Error),
    /// Wrong magic/version, bad checksum or inconsistent contents.
    Corrupt(&'static str),
    /// Written for different roots or exclusion settings.
    ConfigChanged,
}

impl std::fmt::Display for LoadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LoadError::Missing => write!(f, "no snapshot"),
            LoadError::Io(e) => write!(f, "{e}"),
            LoadError::Corrupt(what) => write!(f, "damaged ({what})"),
            LoadError::ConfigChanged => write!(f, "settings changed"),
        }
    }
}

/// Loads a snapshot written by [`save`]. Returns the index and the time it was saved.
pub fn load(path: &Path, config_hash: u64) -> Result<(Index, i64), LoadError> {
    let mut f = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Err(LoadError::Missing),
        Err(e) => return Err(LoadError::Io(e)),
    };
    let len = f.metadata().map_err(LoadError::Io)?.len() as usize;
    if len < HEADER {
        return Err(LoadError::Corrupt("truncated header"));
    }
    let mut buf = Vec::with_capacity(len);
    f.read_to_end(&mut buf).map_err(LoadError::Io)?;
    let h = &buf[..HEADER];
    if &h[0..8] != MAGIC || u32::from_le_bytes(h[8..12].try_into().unwrap()) != VERSION {
        return Err(LoadError::Corrupt("unknown format"));
    }
    if u32::from_le_bytes(h[12..16].try_into().unwrap()) as usize != NODE_SIZE {
        return Err(LoadError::Corrupt("node size"));
    }
    let count = u64::from_le_bytes(h[16..24].try_into().unwrap()) as usize;
    let names_len = u64::from_le_bytes(h[24..32].try_into().unwrap()) as usize;
    let roots = u32::from_le_bytes(h[32..36].try_into().unwrap()) as usize;
    let epoch = u32::from_le_bytes(h[36..40].try_into().unwrap());
    let cfg = u64::from_le_bytes(h[40..48].try_into().unwrap());
    let sum = u64::from_le_bytes(h[48..56].try_into().unwrap());
    let saved_at = i64::from_le_bytes(h[56..64].try_into().unwrap());
    if cfg != config_hash {
        return Err(LoadError::ConfigChanged);
    }
    let payload = &buf[HEADER..];
    if xxh3_64(payload) != sum {
        return Err(LoadError::Corrupt("checksum mismatch"));
    }
    let nodes_bytes = count
        .checked_mul(NODE_SIZE)
        .ok_or(LoadError::Corrupt("size overflow"))?;
    if payload.len() < nodes_bytes + names_len {
        return Err(LoadError::Corrupt("truncated payload"));
    }
    let mut nodes = Vec::with_capacity(count);
    nodes.extend(
        payload[..nodes_bytes]
            .as_chunks::<NODE_SIZE>()
            .0
            .iter()
            .map(|c| decode_node(c)),
    );
    let names = payload[nodes_bytes..nodes_bytes + names_len].to_vec();
    let mut rest = &payload[nodes_bytes + names_len..];
    let mut root_list = Vec::with_capacity(roots);
    for _ in 0..roots {
        if rest.len() < 8 {
            return Err(LoadError::Corrupt("truncated roots"));
        }
        let node = u32::from_le_bytes(rest[0..4].try_into().unwrap());
        let plen = u32::from_le_bytes(rest[4..8].try_into().unwrap()) as usize;
        if rest.len() < 8 + plen {
            return Err(LoadError::Corrupt("truncated root path"));
        }
        let p = PathBuf::from(std::ffi::OsStr::from_bytes(&rest[8..8 + plen]));
        root_list.push(RootInfo { node, path: p });
        rest = &rest[8 + plen..];
    }
    // Validate references so a damaged file cannot cause out-of-bounds access later.
    for n in &nodes {
        if !n.is_live() {
            continue;
        }
        let end = n.name_off as usize
            + n.name_len as usize
            + if n.has(flags::LOWER_SEP) {
                n.lower_len as usize
            } else {
                0
            };
        if end > names.len() || (!n.has(flags::LOWER_SEP) && n.lower_len != n.name_len) {
            return Err(LoadError::Corrupt("name out of range"));
        }
        if n.parent != super::NONE {
            match nodes.get(n.parent as usize) {
                Some(p) if p.is_live() && p.is_dir() => {}
                _ => return Err(LoadError::Corrupt("bad parent")),
            }
        }
        if n.is_dir() {
            if n.size as usize > count {
                return Err(LoadError::Corrupt("bad directory slot"));
            }
        }
    }
    for r in &root_list {
        match nodes.get(r.node as usize) {
            Some(n) if n.is_live() && n.has(flags::ROOT) => {}
            _ => return Err(LoadError::Corrupt("bad root")),
        }
    }
    let mut ix = Index::new();
    ix.nodes = nodes;
    ix.names = names;
    ix.roots = root_list;
    ix.epoch = epoch;
    ix.rebuild_derived();
    // Directory slots must be unique.
    let mut seen = vec![false; ix.dirs.len()];
    for n in ix.nodes.iter().filter(|n| n.is_live() && n.is_dir()) {
        let s = n.size as usize;
        if seen[s] {
            return Err(LoadError::Corrupt("duplicate directory slot"));
        }
        seen[s] = true;
    }
    Ok((ix, saved_at))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exclude::Rules;
    use crate::index::BuildCtx;
    use crate::index::tests::raw;
    use crate::sys::Creds;

    #[test]
    fn round_trip() {
        let rules = Rules::none();
        let creds = Creds::current();
        let ctx = BuildCtx {
            rules: &rules,
            creds: &creds,
        };
        let mut ix = Index::new();
        ix.begin_bulk();
        let root = ix.add_root(Path::new("/root"), &raw("root", true, 0, 5));
        let d = ix.insert(root, &raw("Docs", true, 0, 6), &ctx, false, false);
        for i in 0..100 {
            ix.insert(
                d,
                &raw(&format!("File{i}.TXT"), false, i, 7 + i as i64),
                &ctx,
                false,
                false,
            );
        }
        let gone = ix.insert(root, &raw("gone", false, 1, 1), &ctx, false, false);
        ix.end_bulk();
        let mut uw = Vec::new();
        ix.remove(gone, &mut uw);
        let t = tempfile::tempdir().unwrap();
        let p = t.path().join("index");
        save(&p, &ix.snapshot_data(), 42).unwrap();
        let (back, _) = load(&p, 42).unwrap();
        assert_eq!(back.len(), ix.len());
        assert_eq!(back.epoch(), ix.epoch());
        assert_eq!(back.dir_count(), ix.dir_count());
        let f = back.lookup(Path::new("/root/Docs/File42.TXT")).unwrap();
        assert_eq!(back.node(f).size, 42);
        assert_eq!(back.lower(f), b"file42.txt");
        assert_eq!(
            back.children(back.lookup(Path::new("/root/Docs")).unwrap())
                .len(),
            100
        );
        assert!(back.lookup(Path::new("/root/gone")).is_none());
        assert!(matches!(load(&p, 43), Err(LoadError::ConfigChanged)));
        // Corruption is detected.
        let mut bytes = std::fs::read(&p).unwrap();
        let mid = bytes.len() / 2;
        bytes[mid] ^= 0xff;
        std::fs::write(&p, &bytes).unwrap();
        assert!(matches!(load(&p, 42), Err(LoadError::Corrupt(_))));
        assert!(matches!(
            load(&t.path().join("none"), 42),
            Err(LoadError::Missing)
        ));
    }
}
