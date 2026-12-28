//! Minimal Mach-O reader for macOS release verification: CPU type, install name,
//! dependent libraries, rpaths and the embedded code signature (verified, not just
//! present). Thin and fat (universal) files. Reads only; never rewrites.
use sha2::{Digest, Sha256};

type R<T> = Result<T, String>;

pub const CPU_X86_64: u32 = 0x0100_0007;
pub const CPU_ARM64: u32 = 0x0100_000c;
const MH_MAGIC_64: u32 = 0xfeed_facf;
const FAT_MAGIC: u32 = 0xcafe_babe;
const LC_REQ_DYLD: u32 = 0x8000_0000;
const LC_LOAD_DYLIB: u32 = 0xc;
const LC_ID_DYLIB: u32 = 0xd;
const LC_LOAD_WEAK_DYLIB: u32 = 0x18 | LC_REQ_DYLD;
const LC_RPATH: u32 = 0x1c | LC_REQ_DYLD;
const LC_REEXPORT_DYLIB: u32 = 0x1f | LC_REQ_DYLD;
const LC_LAZY_LOAD_DYLIB: u32 = 0x20;
const LC_LOAD_UPWARD_DYLIB: u32 = 0x23 | LC_REQ_DYLD;
const LC_CODE_SIGNATURE: u32 = 0x1d;
const CSMAGIC_EMBEDDED_SIGNATURE: u32 = 0xfade_0cc0;
const CSMAGIC_CODEDIRECTORY: u32 = 0xfade_0c02;
const CS_HASHTYPE_SHA256: u8 = 2;
pub const CS_ADHOC: u32 = 0x2;

pub fn is_macho(data: &[u8]) -> bool {
    data.len() >= 4
        && (u32::from_le_bytes(data[..4].try_into().unwrap()) == MH_MAGIC_64
            || u32::from_be_bytes(data[..4].try_into().unwrap()) == FAT_MAGIC)
}

pub fn cpu_name(cpu: u32) -> &'static str {
    match cpu {
        CPU_X86_64 => "x86_64",
        CPU_ARM64 => "arm64",
        _ => "unknown",
    }
}

/// One architecture slice.
#[derive(Debug, Clone)]
pub struct Slice {
    pub cpu: u32,
    pub filetype: u32,
    pub id: Option<String>,
    pub deps: Vec<String>,
    pub rpaths: Vec<String>,
    pub signature: Option<Signature>,
}

/// The verified primary (SHA-256) CodeDirectory of a slice.
#[derive(Debug, Clone)]
pub struct Signature {
    pub identifier: String,
    pub flags: u32,
    /// First 20 bytes of SHA-256 of the CodeDirectory blob (what CodeResources records).
    pub cdhash: [u8; 20],
    /// Special slot hashes by slot number (1 = Info.plist, 3 = CodeResources); all-zero
    /// slots are omitted.
    pub special: Vec<(u32, Vec<u8>)>,
}

fn u32le(d: &[u8], o: usize) -> R<u32> {
    d.get(o..o + 4)
        .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
        .ok_or_else(|| "truncated Mach-O".into())
}
fn u32be(d: &[u8], o: usize) -> R<u32> {
    d.get(o..o + 4)
        .map(|b| u32::from_be_bytes(b.try_into().unwrap()))
        .ok_or_else(|| "truncated code signature".into())
}
fn cstr(d: &[u8], o: usize, end: usize) -> R<String> {
    let s = d.get(o..end).ok_or("load command string out of range")?;
    let n = s.iter().position(|&b| b == 0).unwrap_or(s.len());
    String::from_utf8(s[..n].to_vec()).map_err(|_| "non-UTF-8 load command string".into())
}

/// Parse every slice of a thin or fat Mach-O.
pub fn parse(data: &[u8]) -> R<Vec<Slice>> {
    if data.len() >= 8 && u32::from_be_bytes(data[..4].try_into().unwrap()) == FAT_MAGIC {
        let n = u32be(data, 4)? as usize;
        if n == 0 || n > 8 {
            return Err(format!("fat Mach-O with {n} slices"));
        }
        let mut out = Vec::new();
        for i in 0..n {
            let e = 8 + i * 20;
            let (off, size) = (u32be(data, e + 8)? as usize, u32be(data, e + 12)? as usize);
            let slice = data
                .get(off..off.checked_add(size).ok_or("fat slice overflow")?)
                .ok_or("fat slice out of range")?;
            let s = parse_thin(slice)?;
            if s.cpu != u32be(data, e)? {
                return Err("fat header CPU disagrees with its slice".into());
            }
            out.push(s);
        }
        return Ok(out);
    }
    Ok(vec![parse_thin(data)?])
}

fn parse_thin(d: &[u8]) -> R<Slice> {
    if u32le(d, 0)? != MH_MAGIC_64 {
        return Err("not a 64-bit Mach-O".into());
    }
    let (cpu, filetype, ncmds, sizeofcmds) =
        (u32le(d, 4)?, u32le(d, 12)?, u32le(d, 16)?, u32le(d, 20)?);
    if 32 + sizeofcmds as usize > d.len() {
        return Err("load commands exceed the file".into());
    }
    let mut s = Slice {
        cpu,
        filetype,
        id: None,
        deps: Vec::new(),
        rpaths: Vec::new(),
        signature: None,
    };
    let mut o = 32usize;
    let end = 32 + sizeofcmds as usize;
    let mut sig_range = None;
    for _ in 0..ncmds {
        let (cmd, size) = (u32le(d, o)?, u32le(d, o + 4)? as usize);
        if size < 8 || o + size > end {
            return Err("malformed load command".into());
        }
        match cmd {
            LC_LOAD_DYLIB | LC_LOAD_WEAK_DYLIB | LC_REEXPORT_DYLIB | LC_LAZY_LOAD_DYLIB
            | LC_LOAD_UPWARD_DYLIB => {
                s.deps
                    .push(cstr(d, o + u32le(d, o + 8)? as usize, o + size)?)
            }
            LC_ID_DYLIB => s.id = Some(cstr(d, o + u32le(d, o + 8)? as usize, o + size)?),
            LC_RPATH => s
                .rpaths
                .push(cstr(d, o + u32le(d, o + 8)? as usize, o + size)?),
            LC_CODE_SIGNATURE => {
                sig_range = Some((u32le(d, o + 8)? as usize, u32le(d, o + 12)? as usize))
            }
            _ => {}
        }
        o += size;
    }
    if let Some((off, size)) = sig_range {
        let blob = d
            .get(off..off.checked_add(size).ok_or("signature overflow")?)
            .ok_or("code signature outside the file")?;
        s.signature = Some(verify_signature(d, off, blob)?);
    }
    Ok(s)
}

/// Verify the embedded signature: the SHA-256 CodeDirectory's page hashes must match the
/// file bytes up to its code limit (which must be where the signature starts).
fn verify_signature(file: &[u8], sig_off: usize, blob: &[u8]) -> R<Signature> {
    if u32be(blob, 0)? != CSMAGIC_EMBEDDED_SIGNATURE {
        return Err("code signature is not an embedded signature superblob".into());
    }
    let count = u32be(blob, 8)? as usize;
    if count > 32 {
        return Err("implausible code signature blob count".into());
    }
    let mut primary = None;
    for i in 0..count {
        let (kind, off) = (u32be(blob, 12 + i * 8)?, u32be(blob, 16 + i * 8)? as usize);
        // slot 0 = CodeDirectory, 0x1000.. = alternate CodeDirectories
        if kind != 0 && !(0x1000..0x1005).contains(&kind) {
            continue;
        }
        if u32be(blob, off)? != CSMAGIC_CODEDIRECTORY {
            return Err("code directory slot without a CodeDirectory".into());
        }
        let len = u32be(blob, off + 4)? as usize;
        let cd = blob
            .get(off..off + len)
            .ok_or("CodeDirectory out of range")?;
        if *cd.get(37).ok_or("short CodeDirectory")? == CS_HASHTYPE_SHA256 {
            primary = Some(cd);
        }
    }
    let cd = primary.ok_or("no SHA-256 CodeDirectory")?;
    let flags = u32be(cd, 12)?;
    let hash_off = u32be(cd, 16)? as usize;
    let ident_off = u32be(cd, 20)? as usize;
    let n_special = u32be(cd, 24)? as usize;
    let n_code = u32be(cd, 28)? as usize;
    let code_limit = u32be(cd, 32)? as usize;
    let (hash_size, page_shift) = (cd[36] as usize, cd[39] as u32);
    if hash_size != 32 || !(12..=16).contains(&page_shift) {
        return Err("unsupported CodeDirectory hash or page size".into());
    }
    if code_limit != sig_off {
        return Err(format!(
            "code limit {code_limit} does not end at the signature ({sig_off})"
        ));
    }
    let page = 1usize << page_shift;
    if n_code != code_limit.div_ceil(page) {
        return Err("CodeDirectory page count does not cover the code".into());
    }
    if hash_off < n_special * 32 || hash_off + n_code * 32 > cd.len() {
        return Err("CodeDirectory hash table out of range".into());
    }
    for i in 0..n_code {
        let chunk = &file[i * page..((i + 1) * page).min(code_limit)];
        if Sha256::digest(chunk).as_slice() != &cd[hash_off + i * 32..hash_off + (i + 1) * 32] {
            return Err(format!(
                "code page {i} hash mismatch (modified after signing)"
            ));
        }
    }
    let mut special = Vec::new();
    for slot in 1..=n_special {
        let h = &cd[hash_off - slot * 32..hash_off - (slot - 1) * 32];
        if h.iter().any(|&b| b != 0) {
            special.push((slot as u32, h.to_vec()));
        }
    }
    let identifier = cstr(cd, ident_off, cd.len())?;
    let mut cdhash = [0u8; 20];
    cdhash.copy_from_slice(&Sha256::digest(cd)[..20]);
    Ok(Signature {
        identifier,
        flags,
        cdhash,
        special,
    })
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// A synthetic thin x86_64 dylib: id, one dep, one rpath, and (optionally) an ad-hoc
    /// signature built the way codesign lays it out.
    pub fn synth(
        cpu: u32,
        id: &str,
        deps: &[&str],
        rpaths: &[&str],
        sign: Option<&str>,
    ) -> Vec<u8> {
        synth_special(cpu, id, deps, rpaths, sign, &[])
    }

    /// As [`synth`], with special slot hashes (slot 1 first); an empty `id` means no
    /// LC_ID_DYLIB (an executable).
    pub fn synth_special(
        cpu: u32,
        id: &str,
        deps: &[&str],
        rpaths: &[&str],
        sign: Option<&str>,
        special: &[Vec<u8>],
    ) -> Vec<u8> {
        fn lc_str(cmd: u32, s: &str, extra: usize) -> Vec<u8> {
            let off = 8 + extra;
            let mut size = off + s.len() + 1;
            size = size.div_ceil(8) * 8;
            let mut v = Vec::new();
            v.extend(cmd.to_le_bytes());
            v.extend((size as u32).to_le_bytes());
            v.extend((off as u32).to_le_bytes());
            v.resize(off, 0);
            v.extend(s.as_bytes());
            v.resize(size, 0);
            v
        }
        let mut cmds = Vec::new();
        if !id.is_empty() {
            cmds.push(lc_str(LC_ID_DYLIB, id, 16));
        }
        for d in deps {
            cmds.push(lc_str(LC_LOAD_DYLIB, d, 16));
        }
        for r in rpaths {
            cmds.push(lc_str(LC_RPATH, r, 4));
        }
        let sig_cmd_size = 16;
        let ncmds = cmds.len() + usize::from(sign.is_some());
        let sizeofcmds: usize = cmds.iter().map(Vec::len).sum::<usize>()
            + if sign.is_some() { sig_cmd_size } else { 0 };
        let mut d = Vec::new();
        d.extend(MH_MAGIC_64.to_le_bytes());
        d.extend(cpu.to_le_bytes());
        d.extend(0u32.to_le_bytes());
        d.extend(6u32.to_le_bytes());
        d.extend((ncmds as u32).to_le_bytes());
        d.extend((sizeofcmds as u32).to_le_bytes());
        d.extend([0u8; 8]);
        for c in &cmds {
            d.extend(c);
        }
        let code_limit = 5000usize; // two 4 KiB pages, the last partial
        let sig_at = d.len();
        if sign.is_some() {
            d.extend([0u8; 16]);
        }
        d.resize(code_limit, 0xab);
        if let Some(ident) = sign {
            let pages = code_limit.div_ceil(4096);
            let n_special = special.len();
            let hash_off = 52 + ident.len() + 1 + n_special * 32;
            let mut cd = Vec::new();
            cd.extend(CSMAGIC_CODEDIRECTORY.to_be_bytes());
            cd.extend(0u32.to_be_bytes()); // length, patched
            cd.extend(0x20001u32.to_be_bytes());
            cd.extend(CS_ADHOC.to_be_bytes());
            cd.extend((hash_off as u32).to_be_bytes());
            cd.extend(52u32.to_be_bytes()); // ident offset
            cd.extend((n_special as u32).to_be_bytes());
            cd.extend((pages as u32).to_be_bytes());
            cd.extend((code_limit as u32).to_be_bytes());
            cd.extend([32, CS_HASHTYPE_SHA256, 0, 12]);
            cd.extend(0u32.to_be_bytes());
            cd.extend(0u32.to_be_bytes()); // scatter (v 0x20100)
            cd.resize(52, 0);
            cd.extend(ident.as_bytes());
            cd.push(0);
            for h in special.iter().rev() {
                cd.extend(h);
            }
            assert_eq!(cd.len(), hash_off);
            // signature commands are patched before hashing the pages
            let blob_len = 12 + 8 + cd.len() + pages * 32;
            d[sig_at..sig_at + 4].copy_from_slice(&LC_CODE_SIGNATURE.to_le_bytes());
            d[sig_at + 4..sig_at + 8].copy_from_slice(&16u32.to_le_bytes());
            d[sig_at + 8..sig_at + 12].copy_from_slice(&(code_limit as u32).to_le_bytes());
            d[sig_at + 12..sig_at + 16].copy_from_slice(&(blob_len as u32).to_le_bytes());
            for i in 0..pages {
                cd.extend(Sha256::digest(
                    &d[i * 4096..((i + 1) * 4096).min(code_limit)],
                ));
            }
            let cdl = cd.len() as u32;
            cd[4..8].copy_from_slice(&cdl.to_be_bytes());
            d.extend(CSMAGIC_EMBEDDED_SIGNATURE.to_be_bytes());
            d.extend((blob_len as u32).to_be_bytes());
            d.extend(1u32.to_be_bytes());
            d.extend(0u32.to_be_bytes());
            d.extend(20u32.to_be_bytes());
            d.extend(cd);
        }
        d
    }

    #[test]
    fn reads_load_commands_and_verifies_signature() {
        let d = synth(
            CPU_ARM64,
            "@rpath/libA.dylib",
            &["@rpath/libB.dylib", "/usr/lib/libSystem.B.dylib"],
            &["@loader_path/occt"],
            Some("libA"),
        );
        assert!(is_macho(&d));
        let s = &parse(&d).unwrap()[0];
        assert_eq!(cpu_name(s.cpu), "arm64");
        assert_eq!(s.id.as_deref(), Some("@rpath/libA.dylib"));
        assert_eq!(s.deps, ["@rpath/libB.dylib", "/usr/lib/libSystem.B.dylib"]);
        assert_eq!(s.rpaths, ["@loader_path/occt"]);
        let sig = s.signature.as_ref().unwrap();
        assert_eq!(sig.identifier, "libA");
        assert_eq!(sig.flags & CS_ADHOC, CS_ADHOC);
        let unsigned = synth(CPU_X86_64, "@rpath/x", &[], &[], None);
        assert!(parse(&unsigned).unwrap()[0].signature.is_none());
    }

    #[test]
    fn modified_code_fails_the_signature() {
        let mut d = synth(CPU_ARM64, "@rpath/libA.dylib", &[], &[], Some("libA"));
        d[4500] ^= 1; // second (partial) page
        let e = parse(&d).unwrap_err();
        assert!(e.contains("code page 1"), "{e}");
    }

    #[test]
    fn fat_files_yield_every_slice() {
        let a = synth(CPU_X86_64, "@rpath/u", &[], &[], None);
        let b = synth(CPU_ARM64, "@rpath/u", &[], &[], None);
        let mut f = Vec::new();
        f.extend(FAT_MAGIC.to_be_bytes());
        f.extend(2u32.to_be_bytes());
        let (oa, ob) = (4096usize, 4096 * 3);
        for (cpu, off, len) in [(CPU_X86_64, oa, a.len()), (CPU_ARM64, ob, b.len())] {
            for v in [cpu, 3, off as u32, len as u32, 12] {
                f.extend(v.to_be_bytes());
            }
        }
        f.resize(oa, 0);
        f.extend(&a);
        f.resize(ob, 0);
        f.extend(&b);
        let s = parse(&f).unwrap();
        assert_eq!(
            s.iter().map(|s| cpu_name(s.cpu)).collect::<Vec<_>>(),
            ["x86_64", "arm64"]
        );
        assert!(parse(b"\x7fELF....").is_err());
    }
}
