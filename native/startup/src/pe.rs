//! Pure-Rust PE32+ header and import inspection for Windows DLL admission.
//!
//! Validates architecture (`x86_64`), DLL image flag, PE32+ optional header, and
//! rejects debug CRT dependencies before `LoadLibraryExW` maps a candidate binary.
//! Runs without external crates and works identically on non-Windows hosts for
//! offline qualification and unit tests.

use std::path::Path;

pub const IMAGE_FILE_MACHINE_I386: u16 = 0x014c;
pub const IMAGE_FILE_MACHINE_AMD64: u16 = 0x8664;
pub const IMAGE_FILE_MACHINE_ARM64: u16 = 0xaa64;
pub const IMAGE_FILE_DLL: u16 = 0x2000;
pub const PE32_MAGIC: u16 = 0x010b;
pub const PE32PLUS_MAGIC: u16 = 0x020b;

/// Debug CRT DLLs that must never be shipped or admitted in release candidates.
pub const DEBUG_CRT_DLLS: &[&str] = &[
    "ucrtbased.dll",
    "vcruntime140d.dll",
    "vcruntime140_1d.dll",
    "msvcp140d.dll",
    "msvcrtd.dll",
];

const MAX_SECTIONS: usize = 96;
const MAX_IMPORT_DESCRIPTORS: usize = 512;
const MAX_DLL_NAME_LEN: usize = 260;

/// Parsed PE metadata relevant to Windows DLL admission and provenance.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PeInspection {
    pub machine: u16,
    pub is_dll: bool,
    pub is_pe32_plus: bool,
    pub imports: Vec<String>,
}

pub fn machine_name(machine: u16) -> &'static str {
    match machine {
        IMAGE_FILE_MACHINE_AMD64 => "x86_64",
        IMAGE_FILE_MACHINE_I386 => "x86",
        IMAGE_FILE_MACHINE_ARM64 => "arm64",
        _ => "unknown",
    }
}

fn read_u16(bytes: &[u8], offset: usize) -> Result<u16, String> {
    let slice = bytes
        .get(offset..offset.checked_add(2).ok_or("PE offset overflow")?)
        .ok_or("corrupt PE: unexpected end of file")?;
    Ok(u16::from_le_bytes([slice[0], slice[1]]))
}

fn read_u32(bytes: &[u8], offset: usize) -> Result<u32, String> {
    let slice = bytes
        .get(offset..offset.checked_add(4).ok_or("PE offset overflow")?)
        .ok_or("corrupt PE: unexpected end of file")?;
    Ok(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

#[derive(Clone, Copy)]
struct Section {
    virtual_size: u32,
    virtual_address: u32,
    raw_size: u32,
    raw_pointer: u32,
}

impl Section {
    fn contains_rva(&self, rva: u32) -> bool {
        let span = self.virtual_size.max(self.raw_size);
        let Some(end) = self.virtual_address.checked_add(span) else {
            return false;
        };
        rva >= self.virtual_address && rva < end
    }

    fn rva_to_offset(&self, rva: u32) -> Option<usize> {
        if !self.contains_rva(rva) {
            return None;
        }
        let delta = rva - self.virtual_address;
        if delta >= self.raw_size {
            return None;
        }
        self.raw_pointer.checked_add(delta).map(|off| off as usize)
    }
}

fn rva_to_offset(sections: &[Section], rva: u32) -> Option<usize> {
    sections.iter().find_map(|s| s.rva_to_offset(rva))
}

fn read_cstr_ascii(bytes: &[u8], offset: usize) -> Result<String, String> {
    let tail = bytes
        .get(offset..)
        .ok_or("corrupt PE: import DLL name offset out of bounds")?;
    let limit = tail.len().min(MAX_DLL_NAME_LEN);
    let end = tail[..limit]
        .iter()
        .position(|&b| b == 0)
        .ok_or("corrupt PE: unterminated import DLL name")?;
    let raw = &tail[..end];
    if raw.is_empty() || !raw.iter().all(|b| b.is_ascii_graphic() || *b == b' ') {
        return Err("corrupt PE: invalid import DLL name".to_owned());
    }
    Ok(String::from_utf8_lossy(raw).to_ascii_lowercase())
}

/// Inspect raw PE bytes without loading or executing the image.
pub fn inspect_pe(bytes: &[u8]) -> Result<PeInspection, String> {
    if bytes.len() < 0x40 || &bytes[0..2] != b"MZ" {
        return Err("corrupt PE: missing MZ DOS header".to_owned());
    }
    let pe_offset = read_u32(bytes, 0x3c)? as usize;
    let sig = bytes
        .get(pe_offset..pe_offset.checked_add(4).ok_or("PE offset overflow")?)
        .ok_or("corrupt PE: PE signature offset out of bounds")?;
    if sig != b"PE\0\0" {
        return Err("corrupt PE: missing PE signature".to_owned());
    }

    let coff = pe_offset + 4;
    let machine = read_u16(bytes, coff)?;
    let num_sections = read_u16(bytes, coff + 2)? as usize;
    let size_of_optional = read_u16(bytes, coff + 16)? as usize;
    let characteristics = read_u16(bytes, coff + 18)?;

    if num_sections > MAX_SECTIONS {
        return Err(format!(
            "corrupt PE: excessive section count {num_sections}"
        ));
    }
    if size_of_optional < 24 {
        return Err("corrupt PE: optional header too small".to_owned());
    }

    let opt = coff + 20;
    let magic = read_u16(bytes, opt)?;
    let is_pe32_plus = match magic {
        PE32PLUS_MAGIC => true,
        PE32_MAGIC => false,
        other => {
            return Err(format!(
                "corrupt PE: unsupported optional header magic 0x{other:04x}"
            ))
        }
    };

    let data_dir_offset = if is_pe32_plus { 112 } else { 96 };
    let num_rva_offset = if is_pe32_plus { 108 } else { 92 };
    let (import_rva, delay_import_rva) = if size_of_optional >= data_dir_offset + 16 {
        let count = read_u32(
            bytes,
            opt.checked_add(num_rva_offset)
                .ok_or("PE offset overflow")?,
        )?;
        let import_rva = if count >= 2 {
            read_u32(
                bytes,
                opt.checked_add(data_dir_offset + 8)
                    .ok_or("PE offset overflow")?,
            )?
        } else {
            0
        };
        let delay_import_rva = if count >= 14 && size_of_optional >= data_dir_offset + 14 * 8 {
            read_u32(
                bytes,
                opt.checked_add(data_dir_offset + 13 * 8)
                    .ok_or("PE offset overflow")?,
            )?
        } else {
            0
        };
        (import_rva, delay_import_rva)
    } else {
        (0, 0)
    };

    let sec_table = opt
        .checked_add(size_of_optional)
        .ok_or("PE offset overflow")?;
    let mut sections = Vec::with_capacity(num_sections);
    for i in 0..num_sections {
        let entry = sec_table
            .checked_add(i.checked_mul(40).ok_or("PE section offset overflow")?)
            .ok_or("PE section offset overflow")?;
        sections.push(Section {
            virtual_size: read_u32(
                bytes,
                entry.checked_add(8).ok_or("PE section offset overflow")?,
            )?,
            virtual_address: read_u32(
                bytes,
                entry.checked_add(12).ok_or("PE section offset overflow")?,
            )?,
            raw_size: read_u32(
                bytes,
                entry.checked_add(16).ok_or("PE section offset overflow")?,
            )?,
            raw_pointer: read_u32(
                bytes,
                entry.checked_add(20).ok_or("PE section offset overflow")?,
            )?,
        });
    }

    let mut imports = Vec::new();
    if import_rva != 0 {
        let base = rva_to_offset(&sections, import_rva)
            .ok_or("corrupt PE: import directory RVA unmapped")?;
        let mut terminated = false;
        for i in 0..MAX_IMPORT_DESCRIPTORS {
            let desc = base
                .checked_add(i.checked_mul(20).ok_or("PE import descriptor overflow")?)
                .ok_or("PE import descriptor overflow")?;
            let orig_first_thunk = read_u32(bytes, desc)?;
            let time_date = read_u32(
                bytes,
                desc.checked_add(4).ok_or("PE import descriptor overflow")?,
            )?;
            let forwarder = read_u32(
                bytes,
                desc.checked_add(8).ok_or("PE import descriptor overflow")?,
            )?;
            let name_rva = read_u32(
                bytes,
                desc.checked_add(12)
                    .ok_or("PE import descriptor overflow")?,
            )?;
            let first_thunk = read_u32(
                bytes,
                desc.checked_add(16)
                    .ok_or("PE import descriptor overflow")?,
            )?;
            if orig_first_thunk == 0
                && time_date == 0
                && forwarder == 0
                && name_rva == 0
                && first_thunk == 0
            {
                terminated = true;
                break;
            }
            if name_rva == 0 {
                return Err("corrupt PE: import descriptor has zero name RVA".to_owned());
            }
            let name_off = rva_to_offset(&sections, name_rva)
                .ok_or("corrupt PE: import DLL name RVA unmapped")?;
            let dll = read_cstr_ascii(bytes, name_off)?;
            if !imports.contains(&dll) {
                imports.push(dll);
            }
        }
        if !terminated {
            return Err(format!(
                "corrupt PE: import table exceeds {MAX_IMPORT_DESCRIPTORS} descriptors without terminator"
            ));
        }
    }

    if delay_import_rva != 0 {
        let base = rva_to_offset(&sections, delay_import_rva)
            .ok_or("corrupt PE: delay-load import directory RVA unmapped")?;
        let mut terminated = false;
        for i in 0..MAX_IMPORT_DESCRIPTORS {
            let desc = base
                .checked_add(
                    i.checked_mul(32)
                        .ok_or("PE delay-load descriptor overflow")?,
                )
                .ok_or("PE delay-load descriptor overflow")?;
            let attrs = read_u32(bytes, desc)?;
            let name_rva = read_u32(
                bytes,
                desc.checked_add(4)
                    .ok_or("PE delay-load descriptor overflow")?,
            )?;
            let hmod = read_u32(
                bytes,
                desc.checked_add(8)
                    .ok_or("PE delay-load descriptor overflow")?,
            )?;
            let iat = read_u32(
                bytes,
                desc.checked_add(12)
                    .ok_or("PE delay-load descriptor overflow")?,
            )?;
            let int = read_u32(
                bytes,
                desc.checked_add(16)
                    .ok_or("PE delay-load descriptor overflow")?,
            )?;
            let bound_iat = read_u32(
                bytes,
                desc.checked_add(20)
                    .ok_or("PE delay-load descriptor overflow")?,
            )?;
            let unload_iat = read_u32(
                bytes,
                desc.checked_add(24)
                    .ok_or("PE delay-load descriptor overflow")?,
            )?;
            let time_date = read_u32(
                bytes,
                desc.checked_add(28)
                    .ok_or("PE delay-load descriptor overflow")?,
            )?;
            if attrs == 0
                && name_rva == 0
                && hmod == 0
                && iat == 0
                && int == 0
                && bound_iat == 0
                && unload_iat == 0
                && time_date == 0
            {
                terminated = true;
                break;
            }
            if (attrs & 1) == 0 {
                return Err(
                    "corrupt PE: delay-load import descriptor uses legacy VA instead of RVA"
                        .to_owned(),
                );
            }
            if name_rva == 0 {
                return Err("corrupt PE: delay-load import descriptor has zero name RVA".to_owned());
            }
            let name_off = rva_to_offset(&sections, name_rva)
                .ok_or("corrupt PE: delay-load import DLL name RVA unmapped")?;
            let dll = read_cstr_ascii(bytes, name_off)?;
            if !imports.contains(&dll) {
                imports.push(dll);
            }
        }
        if !terminated {
            return Err(format!(
                "corrupt PE: delay-load import table exceeds {MAX_IMPORT_DESCRIPTORS} descriptors without terminator"
            ));
        }
    }

    Ok(PeInspection {
        machine,
        is_dll: (characteristics & IMAGE_FILE_DLL) != 0,
        is_pe32_plus,
        imports,
    })
}

/// Validate that `bytes` represent an x86_64 PE32+ release DLL with no debug CRT imports.
pub fn validate_windows_x64_dll_bytes(bytes: &[u8]) -> Result<PeInspection, String> {
    let info = inspect_pe(bytes)?;
    if info.machine != IMAGE_FILE_MACHINE_AMD64 {
        return Err(format!(
            "wrong architecture: found {} (0x{:04x}), expected x86_64 (0x{:04x})",
            machine_name(info.machine),
            info.machine,
            IMAGE_FILE_MACHINE_AMD64
        ));
    }
    if !info.is_pe32_plus {
        return Err("wrong PE format: expected PE32+ (64-bit)".to_owned());
    }
    if !info.is_dll {
        return Err("not a DLL: PE image lacks IMAGE_FILE_DLL characteristic".to_owned());
    }
    if let Some(debug_dll) = info
        .imports
        .iter()
        .find(|dll| DEBUG_CRT_DLLS.contains(&dll.as_str()))
    {
        return Err(format!("forbidden debug CRT dependency: {debug_dll}"));
    }
    Ok(info)
}

/// Read and validate an x86_64 Windows DLL from disk before dynamic loading.
pub fn validate_windows_x64_dll(path: &Path) -> Result<PeInspection, String> {
    let bytes = std::fs::read(path).map_err(|err| format!("read failed: {err}"))?;
    validate_windows_x64_dll_bytes(&bytes)
}

/// Classify CRT linkage from an inspected PE's imported DLL list.
pub fn crt_linkage_from_imports(imports: &[String]) -> &'static str {
    let has_release_crt = imports.iter().any(|dll| {
        dll == "vcruntime140.dll"
            || dll == "vcruntime140_1.dll"
            || dll == "ucrtbase.dll"
            || dll.starts_with("api-ms-win-crt-")
    });
    if has_release_crt {
        "dynamic-release (/MD)"
    } else {
        "system-only"
    }
}

/// Build a minimal, non-executable PE data fixture for negative-control tests
/// (wrong architecture, non-DLL image, or debug CRT import).
#[cfg(any(test, feature = "test-fixtures"))]
pub fn build_minimal_pe_fixture(machine: u16, is_dll: bool, imports: &[&str]) -> Vec<u8> {
    build_minimal_pe_fixture_with_delay_imports(machine, is_dll, imports, &[])
}

/// Build a minimal, non-executable PE data fixture with both normal (data directory 1)
/// and delay-load (data directory 13) import tables.
#[cfg(any(test, feature = "test-fixtures"))]
pub fn build_minimal_pe_fixture_with_delay_imports(
    machine: u16,
    is_dll: bool,
    imports: &[&str],
    delay_imports: &[&str],
) -> Vec<u8> {
    let mut data = vec![0u8; 0x1000];
    data[0..2].copy_from_slice(b"MZ");
    data[0x3c..0x40].copy_from_slice(&0x80u32.to_le_bytes());

    let pe = 0x80usize;
    data[pe..pe + 4].copy_from_slice(b"PE\0\0");

    let is_64 = machine != IMAGE_FILE_MACHINE_I386;
    let opt_size: u16 = if is_64 { 240 } else { 224 };
    let characteristics: u16 = 0x0002 | if is_dll { IMAGE_FILE_DLL } else { 0 };
    let coff = pe + 4;
    data[coff..coff + 2].copy_from_slice(&machine.to_le_bytes());
    data[coff + 2..coff + 4].copy_from_slice(&1u16.to_le_bytes()); // 1 section
    data[coff + 16..coff + 18].copy_from_slice(&opt_size.to_le_bytes());
    data[coff + 18..coff + 20].copy_from_slice(&characteristics.to_le_bytes());

    let opt = coff + 20;
    let magic: u16 = if is_64 { PE32PLUS_MAGIC } else { PE32_MAGIC };
    data[opt..opt + 2].copy_from_slice(&magic.to_le_bytes());
    let num_rva_off = opt + if is_64 { 108 } else { 92 };
    data[num_rva_off..num_rva_off + 4].copy_from_slice(&16u32.to_le_bytes());

    let data_dir_base = opt + if is_64 { 112 } else { 96 };
    let import_rva: u32 = if imports.is_empty() { 0 } else { 0x1000 };
    let import_size: u32 = if imports.is_empty() {
        0
    } else {
        ((imports.len() + 1) * 20) as u32
    };
    let dir_off = data_dir_base + 8;
    data[dir_off..dir_off + 4].copy_from_slice(&import_rva.to_le_bytes());
    data[dir_off + 4..dir_off + 8].copy_from_slice(&import_size.to_le_bytes());

    // Section .rdata: RVA 0x1000 -> file offset 0x400, size 0xC00.
    let sec = opt + opt_size as usize;
    data[sec..sec + 6].copy_from_slice(b".rdata");
    data[sec + 8..sec + 12].copy_from_slice(&0x0c00u32.to_le_bytes()); // virtual_size
    data[sec + 12..sec + 16].copy_from_slice(&0x1000u32.to_le_bytes()); // virtual_address
    data[sec + 16..sec + 20].copy_from_slice(&0x0c00u32.to_le_bytes()); // raw_size
    data[sec + 20..sec + 24].copy_from_slice(&0x0400u32.to_le_bytes()); // raw_pointer

    let rdata_off = 0x400usize;
    let mut cursor = rdata_off;
    if !imports.is_empty() {
        let table_off = cursor;
        let mut str_cursor = table_off + (imports.len() + 1) * 20;
        for (idx, dll) in imports.iter().enumerate() {
            let desc = table_off + idx * 20;
            let name_rva = 0x1000u32 + (str_cursor - rdata_off) as u32;
            data[desc + 12..desc + 16].copy_from_slice(&name_rva.to_le_bytes());
            data[desc + 16..desc + 20].copy_from_slice(&0x1000u32.to_le_bytes());
            let bytes = dll.as_bytes();
            data[str_cursor..str_cursor + bytes.len()].copy_from_slice(bytes);
            data[str_cursor + bytes.len()] = 0;
            str_cursor += bytes.len() + 1;
        }
        cursor = (str_cursor + 3) & !3;
    }

    if !delay_imports.is_empty() {
        let delay_table_off = cursor;
        let delay_rva = 0x1000u32 + (delay_table_off - rdata_off) as u32;
        let delay_size = ((delay_imports.len() + 1) * 32) as u32;
        let delay_dir_off = data_dir_base + 13 * 8;
        data[delay_dir_off..delay_dir_off + 4].copy_from_slice(&delay_rva.to_le_bytes());
        data[delay_dir_off + 4..delay_dir_off + 8].copy_from_slice(&delay_size.to_le_bytes());

        let mut str_cursor = delay_table_off + (delay_imports.len() + 1) * 32;
        for (idx, dll) in delay_imports.iter().enumerate() {
            let desc = delay_table_off + idx * 32;
            let name_rva = 0x1000u32 + (str_cursor - rdata_off) as u32;
            // grAttrs bit 0 (dlattrRva = 1) marks RVA-based delay-load descriptors.
            data[desc..desc + 4].copy_from_slice(&1u32.to_le_bytes());
            data[desc + 4..desc + 8].copy_from_slice(&name_rva.to_le_bytes());
            data[desc + 12..desc + 16].copy_from_slice(&0x1000u32.to_le_bytes());
            let bytes = dll.as_bytes();
            data[str_cursor..str_cursor + bytes.len()].copy_from_slice(bytes);
            data[str_cursor + bytes.len()] = 0;
            str_cursor += bytes.len() + 1;
        }
    }

    data
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_valid_x64_release_dll_and_extracts_imports() {
        let bytes = build_minimal_pe_fixture(
            IMAGE_FILE_MACHINE_AMD64,
            true,
            &[
                "KERNEL32.dll",
                "VCRUNTIME140.dll",
                "api-ms-win-crt-runtime-l1-1-0.dll",
            ],
        );
        let info = validate_windows_x64_dll_bytes(&bytes).unwrap();
        assert_eq!(info.machine, IMAGE_FILE_MACHINE_AMD64);
        assert!(info.is_dll);
        assert!(info.is_pe32_plus);
        assert_eq!(
            info.imports,
            vec![
                "kernel32.dll",
                "vcruntime140.dll",
                "api-ms-win-crt-runtime-l1-1-0.dll"
            ]
        );
        assert_eq!(
            crt_linkage_from_imports(&info.imports),
            "dynamic-release (/MD)"
        );
    }

    #[test]
    fn refuses_wrong_architecture_non_dll_corrupt_and_debug_crt() {
        // 32-bit x86 DLL
        let x86 = build_minimal_pe_fixture(IMAGE_FILE_MACHINE_I386, true, &["kernel32.dll"]);
        let err = validate_windows_x64_dll_bytes(&x86).unwrap_err();
        assert!(
            err.contains("wrong architecture") && err.contains("x86"),
            "{err}"
        );

        // ARM64 DLL
        let arm64 = build_minimal_pe_fixture(IMAGE_FILE_MACHINE_ARM64, true, &["kernel32.dll"]);
        let err = validate_windows_x64_dll_bytes(&arm64).unwrap_err();
        assert!(
            err.contains("wrong architecture") && err.contains("arm64"),
            "{err}"
        );

        // Non-DLL executable (missing IMAGE_FILE_DLL)
        let exe = build_minimal_pe_fixture(IMAGE_FILE_MACHINE_AMD64, false, &["kernel32.dll"]);
        let err = validate_windows_x64_dll_bytes(&exe).unwrap_err();
        assert!(err.contains("not a DLL"), "{err}");

        // Debug CRT dependency
        let dbg = build_minimal_pe_fixture(
            IMAGE_FILE_MACHINE_AMD64,
            true,
            &["kernel32.dll", "VCRUNTIME140D.dll"],
        );
        let err = validate_windows_x64_dll_bytes(&dbg).unwrap_err();
        assert!(
            err.contains("forbidden debug CRT") && err.contains("vcruntime140d.dll"),
            "{err}"
        );

        // Corrupt / truncated bytes
        let err = validate_windows_x64_dll_bytes(b"not a PE binary").unwrap_err();
        assert!(err.contains("corrupt PE"), "{err}");
    }

    #[test]
    fn scans_delay_load_imports_and_refuses_delay_loaded_debug_crt() {
        // Release DLL with a clean delay-load import succeeds and records it.
        let clean = build_minimal_pe_fixture_with_delay_imports(
            IMAGE_FILE_MACHINE_AMD64,
            true,
            &["KERNEL32.dll", "VCRUNTIME140.dll"],
            &["ADVAPI32.dll"],
        );
        let info = validate_windows_x64_dll_bytes(&clean).unwrap();
        assert_eq!(
            info.imports,
            vec!["kernel32.dll", "vcruntime140.dll", "advapi32.dll"]
        );

        // Debug CRT pulled in exclusively via delay-load import (Data Directory 13) is refused by name.
        let delayed_vcrt = build_minimal_pe_fixture_with_delay_imports(
            IMAGE_FILE_MACHINE_AMD64,
            true,
            &["KERNEL32.dll"],
            &["VCRUNTIME140D.dll"],
        );
        let err = validate_windows_x64_dll_bytes(&delayed_vcrt).unwrap_err();
        assert!(
            err.contains("forbidden debug CRT") && err.contains("vcruntime140d.dll"),
            "{err}"
        );

        let delayed_ucrt = build_minimal_pe_fixture_with_delay_imports(
            IMAGE_FILE_MACHINE_AMD64,
            true,
            &["KERNEL32.dll", "VCRUNTIME140.dll"],
            &["ADVAPI32.dll", "ucrtbased.dll"],
        );
        let err = validate_windows_x64_dll_bytes(&delayed_ucrt).unwrap_err();
        assert!(
            err.contains("forbidden debug CRT") && err.contains("ucrtbased.dll"),
            "{err}"
        );

        // Legacy non-RVA delay-load descriptor (grAttrs bit 0 cleared) is rejected as corrupt.
        let mut legacy = build_minimal_pe_fixture_with_delay_imports(
            IMAGE_FILE_MACHINE_AMD64,
            true,
            &[],
            &["VCRUNTIME140D.dll"],
        );
        // Delay-load table starts at file offset 0x400 when normal imports are empty.
        legacy[0x400..0x404].copy_from_slice(&0u32.to_le_bytes());
        let err = validate_windows_x64_dll_bytes(&legacy).unwrap_err();
        assert!(err.contains("legacy VA"), "{err}");
    }
}
