//! A Linux-buildable macOS disk image, written and read back in Rust with no host tools.
//!
//! Layout: an ISO 9660 file system with Rock Ridge (POSIX modes, long names, symlinks),
//! wrapped in a UDIF container (zlib chunks, CRC32 checksums, `koly` trailer). macOS
//! mounts ISO 9660 + Rock Ridge natively, so the `.app` keeps its executable bits and the
//! drag-to-install `Applications` symlink works. OURS: the format choice (no HFS+/APFS
//! writer exists in Rust; ISO in UDIF is what `hdiutil convert -format UDZO` makes of an
//! ISO). The reader is the verifier's ground truth: verify never trusts the writer.
use flate2::{read::ZlibDecoder, write::ZlibEncoder, Compression, Crc};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io::{Read, Write};

type R<T> = Result<T, String>;
const SECTOR: usize = 2048;

/// One file-system entry, keyed by its `/`-separated path relative to the volume root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Entry {
    Dir { mode: u32 },
    File { mode: u32, data: Vec<u8> },
    Symlink { target: String },
}

pub type Tree = BTreeMap<String, Entry>;

fn both16(v: u16) -> [u8; 4] {
    let (l, b) = (v.to_le_bytes(), v.to_be_bytes());
    [l[0], l[1], b[0], b[1]]
}
fn both32(v: u32) -> [u8; 8] {
    let (l, b) = (v.to_le_bytes(), v.to_be_bytes());
    [l[0], l[1], l[2], l[3], b[0], b[1], b[2], b[3]]
}
fn civil(epoch: i64) -> (i64, u32, u32, u32, u32, u32) {
    crate::windows_assemble::civil(epoch)
}
fn date7(epoch: i64) -> [u8; 7] {
    let (y, mo, d, h, mi, s) = civil(epoch);
    [
        (y - 1900) as u8,
        mo as u8,
        d as u8,
        h as u8,
        mi as u8,
        s as u8,
        0,
    ]
}
fn date17(epoch: i64) -> [u8; 17] {
    let (y, mo, d, h, mi, s) = civil(epoch);
    let t = format!("{y:04}{mo:02}{d:02}{h:02}{mi:02}{s:02}00");
    let mut o = [0u8; 17];
    o[..16].copy_from_slice(t.as_bytes());
    o
}
fn padded(s: &str, n: usize) -> Vec<u8> {
    let mut v = s.as_bytes().to_vec();
    v.resize(n, b' ');
    v
}

struct Node {
    path: String, // "" = root
    name: String, // Rock Ridge name
    iso: Vec<u8>, // ISO 9660 identifier
    kind: u8,     // 0 dir, 1 file, 2 symlink
    mode: u32,
    children: Vec<usize>,
    parent: usize,
    lba: u32,
    size: u32,
}

const ER_ID: &str = "RRIP_1991A";
const ER_DES: &str =
    "THE ROCK RIDGE INTERCHANGE PROTOCOL PROVIDES SUPPORT FOR POSIX FILE SYSTEM SEMANTICS";
const ER_SRC: &str = "PLEASE CONTACT DISC PUBLISHER FOR SPECIFICATION SOURCE.  SEE PUBLISHER IDENTIFIER IN PRIMARY VOLUME DESCRIPTOR FOR CONTACT INFORMATION.";

fn susp(
    node: &Node,
    tree: &Tree,
    epoch: i64,
    ce: Option<u32>,
    dot_root: bool,
    named: bool,
) -> Vec<u8> {
    let mut s = Vec::new();
    if dot_root {
        s.extend(b"SP\x07\x01\xbe\xef\x00");
    }
    let mode = match node.kind {
        0 => 0o040000 | node.mode,
        1 => 0o100000 | node.mode,
        _ => 0o120777,
    };
    s.extend(b"PX\x24\x01");
    s.extend(both32(mode));
    s.extend(both32(if node.kind == 0 { 2 } else { 1 }));
    s.extend(both32(0));
    s.extend(both32(0));
    s.extend(b"TF\x0c\x01\x02");
    s.extend(date7(epoch));
    if named && !node.name.is_empty() {
        s.extend(b"NM");
        s.push(5 + node.name.len() as u8);
        s.extend([1, 0]);
        s.extend(node.name.as_bytes());
    }
    if let Some(Entry::Symlink { target }) = tree.get(&node.path).filter(|_| named) {
        let mut comps = Vec::new();
        let rel = if let Some(rest) = target.strip_prefix('/') {
            comps.extend([0x08, 0]);
            rest
        } else {
            target.as_str()
        };
        for c in rel.split('/').filter(|c| !c.is_empty()) {
            match c {
                "." => comps.extend([0x02, 0]),
                ".." => comps.extend([0x04, 0]),
                _ => {
                    comps.extend([0, c.len() as u8]);
                    comps.extend(c.as_bytes());
                }
            }
        }
        s.extend(b"SL");
        s.push(5 + comps.len() as u8);
        s.extend([1, 0]);
        s.extend(comps);
    }
    if let Some(block) = ce {
        s.extend(b"CE\x1c\x01");
        s.extend(both32(block));
        s.extend(both32(0));
        s.extend(both32(er_entry().len() as u32));
    }
    s
}

fn er_entry() -> Vec<u8> {
    let mut e = b"ER".to_vec();
    e.push((8 + ER_ID.len() + ER_DES.len() + ER_SRC.len()) as u8);
    e.extend([
        1,
        ER_ID.len() as u8,
        ER_DES.len() as u8,
        ER_SRC.len() as u8,
        1,
    ]);
    e.extend(ER_ID.as_bytes());
    e.extend(ER_DES.as_bytes());
    e.extend(ER_SRC.as_bytes());
    e
}

fn record(lba: u32, size: u32, dir: bool, iso: &[u8], su: &[u8], epoch: i64) -> R<Vec<u8>> {
    let pad = usize::from(iso.len().is_multiple_of(2));
    let len = 33 + iso.len() + pad + su.len();
    if len > 255 {
        return Err(format!(
            "directory record too long ({len} bytes); shorten the name"
        ));
    }
    let mut r = vec![len as u8, 0];
    r.extend(both32(lba));
    r.extend(both32(size));
    r.extend(date7(epoch));
    r.extend([if dir { 2 } else { 0 }, 0, 0]);
    r.extend(both16(1));
    r.push(iso.len() as u8);
    r.extend(iso);
    r.resize(33 + iso.len() + pad, 0);
    r.extend(su);
    Ok(r)
}

fn valid_name(n: &str) -> bool {
    !n.is_empty() && n != "." && n != ".." && n.len() <= 150 && !n.contains('\0')
}

/// Build an ISO 9660 + Rock Ridge image of `tree`. Deterministic for a given input.
pub fn iso_image(tree: &Tree, volume: &str, epoch: i64) -> R<Vec<u8>> {
    if volume.is_empty()
        || volume.len() > 32
        || !volume
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
    {
        return Err(format!("volume id {volume:?} must be 1-32 of A-Z 0-9 _"));
    }
    let mut nodes = vec![Node {
        path: String::new(),
        name: String::new(),
        iso: vec![0],
        kind: 0,
        mode: 0o755,
        children: vec![],
        parent: 0,
        lba: 0,
        size: 0,
    }];
    let mut index: BTreeMap<String, usize> = BTreeMap::new();
    index.insert(String::new(), 0);
    for (path, entry) in tree {
        let (parent, name) = match path.rsplit_once('/') {
            Some((p, n)) => (p.to_string(), n.to_string()),
            None => (String::new(), path.clone()),
        };
        if !valid_name(&name) {
            return Err(format!("unsupported name in {path:?}"));
        }
        let p = *index
            .get(&parent)
            .ok_or_else(|| format!("{path}: parent directory is not in the tree"))?;
        if nodes[p].kind != 0 {
            return Err(format!("{path}: parent is not a directory"));
        }
        let (kind, mode) = match entry {
            Entry::Dir { mode } => (0, *mode),
            Entry::File { mode, .. } => (1, *mode),
            Entry::Symlink { .. } => (2, 0o777),
        };
        if mode & !0o7777 != 0 {
            return Err(format!("{path}: mode {mode:o} has file-type bits"));
        }
        let n = nodes[p].children.len() + 1;
        let iso = if kind == 0 {
            format!("D{n:06}")
        } else {
            format!("F{n:06}.;1")
        };
        nodes.push(Node {
            path: path.clone(),
            name,
            iso: iso.into_bytes(),
            kind,
            mode,
            children: vec![],
            parent: p,
            lba: 0,
            size: 0,
        });
        let id = nodes.len() - 1;
        nodes[p].children.push(id);
        index.insert(path.clone(), id);
    }
    // directories in path-table (breadth-first) order
    let mut dirs = vec![0usize];
    let mut i = 0;
    while i < dirs.len() {
        let d = dirs[i];
        let mut kids = nodes[d].children.clone();
        kids.sort_by(|a, b| nodes[*a].iso.cmp(&nodes[*b].iso));
        nodes[d].children = kids.clone();
        dirs.extend(kids.into_iter().filter(|k| nodes[*k].kind == 0));
        i += 1;
    }
    // directory sizes (records never straddle a sector)
    let dir_records = |nodes: &Vec<Node>, d: usize| -> R<Vec<Vec<u8>>> {
        let me = &nodes[d];
        let parent = &nodes[me.parent];
        let mut recs = vec![
            record(
                me.lba,
                me.size,
                true,
                &[0],
                &susp(
                    me,
                    tree,
                    epoch,
                    (d == 0).then_some(me.lba + me.size / SECTOR as u32),
                    d == 0,
                    false,
                ),
                epoch,
            )?,
            record(
                parent.lba,
                parent.size,
                true,
                &[1],
                &susp(parent, tree, epoch, None, false, false),
                epoch,
            )?,
        ];
        for &c in &me.children {
            let n = &nodes[c];
            recs.push(record(
                n.lba,
                n.size,
                n.kind == 0,
                &n.iso,
                &susp(n, tree, epoch, None, false, true),
                epoch,
            )?);
        }
        Ok(recs)
    };
    let layout = |recs: &[Vec<u8>]| -> usize {
        let mut used = 0usize;
        for r in recs {
            if used % SECTOR + r.len() > SECTOR {
                used = used.div_ceil(SECTOR) * SECTOR;
            }
            used += r.len();
        }
        used.div_ceil(SECTOR) * SECTOR
    };
    // path tables
    let path_table = |nodes: &Vec<Node>, big: bool| -> Vec<u8> {
        let mut t = Vec::new();
        for &d in &dirs {
            let n = &nodes[d];
            let parent_no = dirs.iter().position(|x| *x == n.parent).unwrap() as u16 + 1;
            t.push(n.iso.len() as u8);
            t.push(0);
            t.extend(if big {
                n.lba.to_be_bytes()
            } else {
                n.lba.to_le_bytes()
            });
            t.extend(if big {
                parent_no.to_be_bytes()
            } else {
                parent_no.to_le_bytes()
            });
            t.extend(&n.iso);
            if n.iso.len() % 2 == 1 {
                t.push(0);
            }
        }
        t
    };
    let pt_size = path_table(&nodes, false).len();
    let pt_sectors = pt_size.div_ceil(SECTOR) as u32;
    let l_table = 18u32;
    let m_table = l_table + pt_sectors;
    let mut next = m_table + pt_sectors;
    // sizes do not depend on LBAs (fixed-width fields), so one sizing pass then placement
    for &d in &dirs {
        let size = layout(&dir_records(&nodes, d)?) as u32;
        nodes[d].size = size;
    }
    for &d in &dirs {
        nodes[d].lba = next;
        next += nodes[d].size / SECTOR as u32;
        if d == 0 {
            next += 1; // the CE continuation sector holding the ER entry
        }
    }
    let mut files = Vec::new();
    for (id, n) in nodes.iter_mut().enumerate() {
        if n.kind == 1 {
            if let Some(Entry::File { data, .. }) = tree.get(&n.path) {
                n.size = u32::try_from(data.len())
                    .map_err(|_| format!("{}: file over 4 GiB", n.path))?;
                if !data.is_empty() {
                    n.lba = next;
                    next += data.len().div_ceil(SECTOR) as u32;
                }
                files.push(id);
            }
        }
    }
    let total = next as usize;
    let mut img = vec![0u8; total * SECTOR];
    for &d in &dirs {
        let mut at = nodes[d].lba as usize * SECTOR;
        let start = at;
        for r in dir_records(&nodes, d)? {
            if (at - start) % SECTOR + r.len() > SECTOR {
                at = start + (at - start).div_ceil(SECTOR) * SECTOR;
            }
            img[at..at + r.len()].copy_from_slice(&r);
            at += r.len();
        }
    }
    let er = er_entry();
    let ce_at = (nodes[0].lba as usize + nodes[0].size as usize / SECTOR) * SECTOR;
    img[ce_at..ce_at + er.len()].copy_from_slice(&er);
    for &f in &files {
        if let Some(Entry::File { data, .. }) = tree.get(&nodes[f].path) {
            let at = nodes[f].lba as usize * SECTOR;
            img[at..at + data.len()].copy_from_slice(data);
        }
    }
    let lt = path_table(&nodes, false);
    let mt = path_table(&nodes, true);
    img[l_table as usize * SECTOR..][..lt.len()].copy_from_slice(&lt);
    img[m_table as usize * SECTOR..][..mt.len()].copy_from_slice(&mt);
    // primary volume descriptor + terminator
    let mut p = vec![1u8];
    p.extend(b"CD001\x01\x00");
    p.extend(padded("", 32));
    p.extend(padded(volume, 32));
    p.extend([0u8; 8]);
    p.extend(both32(total as u32));
    p.extend([0u8; 32]);
    p.extend(both16(1));
    p.extend(both16(1));
    p.extend(both16(SECTOR as u16));
    p.extend(both32(pt_size as u32));
    p.extend(l_table.to_le_bytes());
    p.extend(0u32.to_le_bytes());
    p.extend(m_table.to_be_bytes());
    p.extend(0u32.to_be_bytes());
    p.extend(record(nodes[0].lba, nodes[0].size, true, &[0], &[], epoch)?);
    p.extend(padded("", 128));
    p.extend(padded("NARWHAL_3D", 128));
    p.extend(padded("NARWHAL_3D_SOURCE_TOOLS", 128));
    p.extend(padded("NARWHAL_3D", 128));
    p.extend(padded("", 37 * 3));
    let d = date17(epoch);
    p.extend(d);
    p.extend(d);
    let mut never = [b'0'; 17];
    never[16] = 0;
    p.extend(never);
    p.extend(d);
    p.push(1);
    assert_eq!(p.len(), 882);
    img[16 * SECTOR..16 * SECTOR + p.len()].copy_from_slice(&p);
    img[17 * SECTOR..17 * SECTOR + 7].copy_from_slice(b"\xffCD001\x01");
    Ok(img)
}

/// Read an ISO 9660 + Rock Ridge image back into a tree (Rock Ridge required).
pub fn read_iso(img: &[u8]) -> R<(String, Tree)> {
    let pvd = img
        .get(16 * SECTOR..17 * SECTOR)
        .ok_or("image shorter than a volume descriptor")?;
    if &pvd[..7] != b"\x01CD001\x01" {
        return Err("no ISO 9660 primary volume descriptor".into());
    }
    let volume = String::from_utf8_lossy(&pvd[40..72]).trim_end().to_string();
    let root = &pvd[156..190];
    let mut tree = Tree::new();
    let mut seen = std::collections::BTreeSet::new();
    let le32 = |b: &[u8], o: usize| u32::from_le_bytes(b[o..o + 4].try_into().unwrap());
    // the root "." record must open the Rock Ridge system use area with SP + ER (via CE)
    let (rlba, rsize) = (le32(root, 2) as usize, le32(root, 10) as usize);
    let dot = img
        .get(rlba * SECTOR..rlba * SECTOR + 255)
        .ok_or("root outside image")?;
    let su = system_use(img, &dot[..dot[0] as usize])?;
    if !su.iter().any(|(t, _)| t == b"SP")
        || !su
            .iter()
            .any(|(t, d)| t == b"ER" && d.len() > 4 && d[8..].starts_with(ER_ID.as_bytes()))
    {
        return Err("root directory lacks the Rock Ridge SP/ER entries".into());
    }
    fn walk(
        img: &[u8],
        lba: usize,
        size: usize,
        prefix: &str,
        tree: &mut Tree,
        seen: &mut std::collections::BTreeSet<usize>,
    ) -> R<()> {
        if !seen.insert(lba) || seen.len() > 100_000 {
            return Err("directory loop".into());
        }
        let dir = img
            .get(lba * SECTOR..lba * SECTOR + size)
            .ok_or("directory outside image")?;
        let mut o = 0usize;
        let mut idx = 0usize;
        while o < dir.len() {
            let len = dir[o] as usize;
            if len == 0 {
                o = (o / SECTOR + 1) * SECTOR;
                continue;
            }
            if o % SECTOR + len > SECTOR {
                return Err("directory record straddles a sector boundary".into());
            }
            let r = dir.get(o..o + len).ok_or("truncated directory record")?;
            o += len;
            idx += 1;
            if idx <= 2 {
                continue; // "." and ".."
            }
            let (elba, esize) = (
                u32::from_le_bytes(r[2..6].try_into().unwrap()) as usize,
                u32::from_le_bytes(r[10..14].try_into().unwrap()) as usize,
            );
            let su = system_use(img, r)?;
            let get = |t: &[u8; 2]| su.iter().find(|(k, _)| k == t).map(|(_, d)| d.clone());
            let name = get(b"NM").ok_or("entry without a Rock Ridge name")?;
            let name = String::from_utf8(name[5..].to_vec()).map_err(|_| "non-UTF-8 name")?;
            if !valid_name(&name) || name.contains('/') {
                return Err(format!("bad name {name:?}"));
            }
            let px = get(b"PX").ok_or("entry without Rock Ridge modes")?;
            let mode = u32::from_le_bytes(px[4..8].try_into().unwrap());
            let path = if prefix.is_empty() {
                name
            } else {
                format!("{prefix}/{name}")
            };
            match mode & 0o170000 {
                0o040000 => {
                    tree.insert(
                        path.clone(),
                        Entry::Dir {
                            mode: mode & 0o7777,
                        },
                    );
                    walk(img, elba, esize, &path, tree, seen)?;
                }
                0o100000 => {
                    let data = if esize == 0 {
                        Vec::new()
                    } else {
                        img.get(elba * SECTOR..elba * SECTOR + esize)
                            .ok_or("file outside image")?
                            .to_vec()
                    };
                    tree.insert(
                        path,
                        Entry::File {
                            mode: mode & 0o7777,
                            data,
                        },
                    );
                }
                0o120000 => {
                    let sl = get(b"SL").ok_or("symlink without SL")?;
                    let mut t = String::new();
                    let mut i = 5;
                    while i + 1 < sl.len() {
                        let (f, n) = (sl[i], sl[i + 1] as usize);
                        let c = &sl[i + 2..i + 2 + n];
                        match f {
                            0x08 => t.push('/'),
                            0x02 => t.push_str("./"),
                            0x04 => t.push_str("../"),
                            _ => {
                                t.push_str(&String::from_utf8_lossy(c));
                                t.push('/');
                            }
                        }
                        i += 2 + n;
                    }
                    if t.len() > 1 {
                        t.pop();
                    }
                    tree.insert(path, Entry::Symlink { target: t });
                }
                m => return Err(format!("{path}: unsupported file type {m:o}")),
            }
        }
        Ok(())
    }
    walk(img, rlba, rsize, "", &mut tree, &mut seen)?;
    Ok((volume, tree))
}

/// SUSP entries of one directory record, following CE continuation areas.
fn system_use(img: &[u8], rec: &[u8]) -> R<Vec<([u8; 2], Vec<u8>)>> {
    let nl = rec[32] as usize;
    let start = 33 + nl + usize::from(nl.is_multiple_of(2));
    let mut areas = vec![rec.get(start..).unwrap_or(&[]).to_vec()];
    let mut out = Vec::new();
    while let Some(a) = areas.pop() {
        let mut o = 0;
        while o + 4 <= a.len() {
            let len = a[o + 2] as usize;
            if len < 4 || o + len > a.len() {
                break;
            }
            let t = [a[o], a[o + 1]];
            let d = a[o..o + len].to_vec();
            if &t == b"CE" && out.len() < 64 {
                let le = |x: usize| u32::from_le_bytes(d[x..x + 4].try_into().unwrap()) as usize;
                let (b, off, l) = (le(4), le(12), le(20));
                areas.push(
                    img.get(b * SECTOR + off..b * SECTOR + off + l)
                        .ok_or("CE outside image")?
                        .to_vec(),
                );
            }
            out.push((t, d));
            o += len;
        }
    }
    Ok(out)
}

// ---- UDIF -------------------------------------------------------------------------------

/// Partition-type suffix DiskImages needs on the single blkx entry.
pub const ISO_PARTITION: &str = "(Apple_ISO : 0)";
const CHUNK_SECTORS: usize = 2048; // 512-byte UDIF sectors per chunk (1 MiB)

fn crc32(data: &[u8]) -> u32 {
    let mut c = Crc::new();
    c.update(data);
    c.sum()
}
fn checksum(crc: u32) -> Vec<u8> {
    let mut v = Vec::new();
    v.extend(2u32.to_be_bytes()); // CRC32
    v.extend(32u32.to_be_bytes());
    v.extend(crc.to_be_bytes());
    v.resize(136, 0);
    v
}

/// Wrap a raw image (multiple of 512 bytes) in a zlib-compressed UDIF container.
pub fn udif(raw: &[u8], name: &str) -> R<Vec<u8>> {
    use base64::Engine;
    // DiskImages derives the partition type from the blkx name suffix and treats ID -1 as
    // the whole-disk partition (what `hdiutil convert` writes for an ISO). A bare name
    // with ID 0 is rejected as "unable to recognize ... as a disk image" (-192).
    if name.is_empty() || name.contains(['<', '>', '&', '(', ')']) {
        return Err(format!("bad partition name {name:?}"));
    }
    let name = format!("{name} {ISO_PARTITION}");
    if !raw.len().is_multiple_of(512) {
        return Err("raw image is not a whole number of 512-byte sectors".into());
    }
    let sectors = raw.len() / 512;
    let mut fork = Vec::new();
    let mut chunks = Vec::new();
    for (i, c) in raw.chunks(CHUNK_SECTORS * 512).enumerate() {
        let n = c.len() / 512;
        let off = fork.len() as u64;
        if c.iter().all(|&b| b == 0) {
            chunks.push((2u32, (i * CHUNK_SECTORS) as u64, n as u64, off, 0u64));
            continue;
        }
        let mut z = ZlibEncoder::new(Vec::new(), Compression::best());
        z.write_all(c).map_err(|e| e.to_string())?;
        let z = z.finish().map_err(|e| e.to_string())?;
        fork.extend(&z);
        chunks.push((
            0x8000_0005,
            (i * CHUNK_SECTORS) as u64,
            n as u64,
            off,
            z.len() as u64,
        ));
    }
    chunks.push((0xffff_ffff, sectors as u64, 0, fork.len() as u64, 0));
    let raw_crc = crc32(raw);
    let mut mish = Vec::new();
    mish.extend(b"mish");
    mish.extend(1u32.to_be_bytes());
    mish.extend(0u64.to_be_bytes());
    mish.extend((sectors as u64).to_be_bytes());
    mish.extend(0u64.to_be_bytes());
    mish.extend(((CHUNK_SECTORS + 8) as u32).to_be_bytes());
    mish.extend(0u32.to_be_bytes());
    mish.extend([0u8; 24]);
    mish.extend(checksum(raw_crc));
    mish.extend((chunks.len() as u32).to_be_bytes());
    for (t, s, n, off, len) in &chunks {
        mish.extend(t.to_be_bytes());
        mish.extend(0u32.to_be_bytes());
        for v in [*s, *n, *off, *len] {
            mish.extend(v.to_be_bytes());
        }
    }
    let b64 = base64::engine::general_purpose::STANDARD.encode(&mish);
    let xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n<plist version=\"1.0\">\n<dict>\n\t<key>resource-fork</key>\n\t<dict>\n\t\t<key>blkx</key>\n\t\t<array>\n\t\t\t<dict>\n\t\t\t\t<key>Attributes</key>\n\t\t\t\t<string>0x0050</string>\n\t\t\t\t<key>CFName</key>\n\t\t\t\t<string>{name}</string>\n\t\t\t\t<key>Data</key>\n\t\t\t\t<data>{b64}</data>\n\t\t\t\t<key>ID</key>\n\t\t\t\t<string>-1</string>\n\t\t\t\t<key>Name</key>\n\t\t\t\t<string>{name}</string>\n\t\t\t</dict>\n\t\t</array>\n\t</dict>\n</dict>\n</plist>\n"
    );
    let mut out = fork.clone();
    let xml_off = out.len() as u64;
    out.extend(xml.as_bytes());
    let mut k = Vec::new();
    k.extend(b"koly");
    k.extend(4u32.to_be_bytes());
    k.extend(512u32.to_be_bytes());
    k.extend(1u32.to_be_bytes()); // flattened
    k.extend(0u64.to_be_bytes()); // running data fork offset
    k.extend(0u64.to_be_bytes()); // data fork offset
    k.extend((fork.len() as u64).to_be_bytes());
    k.extend(0u64.to_be_bytes());
    k.extend(0u64.to_be_bytes());
    k.extend(1u32.to_be_bytes());
    k.extend(1u32.to_be_bytes());
    let mut uuid = [0u8; 16];
    uuid.copy_from_slice(&Sha256::digest(raw)[..16]);
    uuid[6] = (uuid[6] & 0x0f) | 0x40;
    uuid[8] = (uuid[8] & 0x3f) | 0x80;
    k.extend(uuid);
    k.extend(checksum(crc32(&fork)));
    k.extend(xml_off.to_be_bytes());
    k.extend((xml.len() as u64).to_be_bytes());
    k.extend([0u8; 120]);
    k.extend(checksum(crc32(&raw_crc.to_be_bytes())));
    k.extend(1u32.to_be_bytes()); // image variant: device image
    k.extend((sectors as u64).to_be_bytes());
    k.extend([0u8; 12]);
    assert_eq!(k.len(), 512);
    out.extend(k);
    Ok(out)
}

/// Decode a UDIF image written by [`udif`] (or any single-partition zlib/raw/zero UDIF),
/// checking every checksum.
pub fn read_udif(dmg: &[u8]) -> R<Vec<u8>> {
    use base64::Engine;
    let be32 = |b: &[u8], o: usize| u32::from_be_bytes(b[o..o + 4].try_into().unwrap());
    let be64 = |b: &[u8], o: usize| u64::from_be_bytes(b[o..o + 8].try_into().unwrap());
    if dmg.len() < 512 {
        return Err("DMG shorter than its trailer".into());
    }
    let k = &dmg[dmg.len() - 512..];
    if &k[..4] != b"koly" || be32(k, 4) != 4 || be32(k, 8) != 512 {
        return Err("no UDIF koly trailer".into());
    }
    let (fork_off, fork_len) = (be64(k, 24) as usize, be64(k, 32) as usize);
    let fork = dmg
        .get(fork_off..fork_off + fork_len)
        .ok_or("data fork outside file")?;
    if be32(k, 80) == 2 && be32(k, 88) != crc32(fork) {
        return Err("data fork CRC32 mismatch".into());
    }
    let (xo, xl) = (be64(k, 216) as usize, be64(k, 224) as usize);
    let xml = std::str::from_utf8(dmg.get(xo..xo + xl).ok_or("plist outside file")?)
        .map_err(|_| "plist not UTF-8")?;
    let plist = crate::macos_release::plist_parse(xml)?;
    let blkx = plist
        .get("resource-fork")
        .and_then(|r| r.get("blkx"))
        .and_then(crate::macos_release::Plist::array)
        .ok_or("no blkx table")?;
    if blkx.len() != 1 {
        return Err(format!("{} partitions; expected one", blkx.len()));
    }
    let named = |k: &str| blkx[0].get(k).and_then(crate::macos_release::Plist::str);
    if !named("Name").is_some_and(|n| n.ends_with(ISO_PARTITION))
        || blkx[0].get("ID").and_then(crate::macos_release::Plist::str) != Some("-1")
    {
        return Err(format!(
            "blkx entry is not a whole-disk {ISO_PARTITION} partition"
        ));
    }
    let mish = blkx[0]
        .get("Data")
        .and_then(crate::macos_release::Plist::data)
        .ok_or("blkx without Data")?;
    let mish = base64::engine::general_purpose::STANDARD
        .decode(mish)
        .map_err(|e| e.to_string())?;
    if mish.len() < 204 || &mish[..4] != b"mish" {
        return Err("bad mish block".into());
    }
    let sectors = be64(&mish, 16) as usize;
    let n = be32(&mish, 200) as usize;
    let mut raw = vec![0u8; sectors * 512];
    for i in 0..n {
        let c = mish
            .get(204 + i * 40..244 + i * 40)
            .ok_or("truncated chunk table")?;
        let (t, s, cnt, off, len) = (
            be32(c, 0),
            be64(c, 8) as usize,
            be64(c, 16) as usize,
            be64(c, 24) as usize,
            be64(c, 32) as usize,
        );
        let dst = raw
            .get_mut(s * 512..(s + cnt) * 512)
            .ok_or("chunk outside image")?;
        let src = fork.get(off..off + len).ok_or("chunk data outside fork")?;
        match t {
            0xffff_ffff => break,
            0 | 2 => dst.fill(0),
            1 => dst.copy_from_slice(src.get(..dst.len()).ok_or("short raw chunk")?),
            0x8000_0005 => {
                let mut z = ZlibDecoder::new(src);
                z.read_exact(dst)
                    .map_err(|e| format!("zlib chunk {i}: {e}"))?;
            }
            t => return Err(format!("unsupported chunk type {t:#x}")),
        }
    }
    if be32(&mish, 64) == 2 && be32(&mish, 72) != crc32(&raw) {
        return Err("partition CRC32 mismatch".into());
    }
    if be32(k, 352) == 2 && be32(k, 360) != crc32(&be32(&mish, 72).to_be_bytes()) {
        return Err("master CRC32 mismatch".into());
    }
    Ok(raw)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Tree {
        let mut t = Tree::new();
        t.insert("Narwhal 3D.app".into(), Entry::Dir { mode: 0o755 });
        t.insert("Narwhal 3D.app/Contents".into(), Entry::Dir { mode: 0o755 });
        t.insert(
            "Narwhal 3D.app/Contents/run".into(),
            Entry::File {
                mode: 0o755,
                data: vec![7; 5000],
            },
        );
        t.insert(
            "Narwhal 3D.app/Contents/empty".into(),
            Entry::File {
                mode: 0o644,
                data: vec![],
            },
        );
        for i in 0..80 {
            // enough entries to push the directory past one sector
            t.insert(
                format!("Narwhal 3D.app/Contents/lib{i:03}_with_a_long_name.dylib"),
                Entry::File {
                    mode: 0o644,
                    data: vec![i as u8; 100 + i],
                },
            );
        }
        t.insert(
            "Applications".into(),
            Entry::Symlink {
                target: "/Applications".into(),
            },
        );
        t.insert(
            "rel".into(),
            Entry::Symlink {
                target: "../x/y".into(),
            },
        );
        t
    }

    #[test]
    fn iso_round_trips_names_modes_data_and_symlinks() {
        let t = sample();
        let img = iso_image(&t, "NARWHAL_3D_0_5_0", 1_767_225_600).unwrap();
        assert_eq!(
            img,
            iso_image(&t, "NARWHAL_3D_0_5_0", 1_767_225_600).unwrap(),
            "deterministic"
        );
        let (vol, back) = read_iso(&img).unwrap();
        assert_eq!(vol, "NARWHAL_3D_0_5_0");
        assert_eq!(back, t);
        assert!(iso_image(&t, "lower", 0).is_err());
    }

    #[test]
    fn udif_round_trips_and_checks_crcs() {
        let img = iso_image(&sample(), "V", 0).unwrap();
        let dmg = udif(&img, "Narwhal 3D").unwrap();
        assert!(dmg.len() < img.len(), "compressed");
        assert_eq!(read_udif(&dmg).unwrap(), img);
        // corrupt one compressed byte: the data-fork CRC must catch it
        let mut bad = dmg.clone();
        bad[10] ^= 0xff;
        assert_eq!(read_udif(&bad).unwrap_err(), "data fork CRC32 mismatch");
        assert!(read_udif(b"short").is_err());
        // DiskImages needs the whole-disk Apple_ISO partition label (MEASURED: macOS 14
        // hdiutil refuses a bare name with ID 0 with -192); verify must refuse that layout.
        assert!(udif(&img, "a(b").is_err());
        let pos = dmg
            .windows(19)
            .position(|w| w == b"<string>-1</string>")
            .unwrap();
        let mut old = dmg.clone();
        old[pos + 8..pos + 10].copy_from_slice(b"00");
        assert!(read_udif(&old).unwrap_err().contains("whole-disk"));
    }
}
