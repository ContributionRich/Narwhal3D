//! The Windows x86_64 EXACT native-host release, assembled and verified on Linux.
//!
//! Every binary is cross-built by maintainers (`scripts/cross_build_windows_exact.sh`,
//! `scripts/build_windows_release_exact.sh`); nothing comes from a Windows machine and
//! no interpreter is shipped. Layout (package root `Narwhal_3D-<v>-Windows-x86_64`, the updater-matched asset name):
//!
//! | path | what |
//! |---|---|
//! | `Narwhal3D.exe` | GUI launcher (icon + version resource, `native/windows_launcher`): starts the welcome exactly as `Narwhal3D.cmd` |
//! | `Narwhal3D.cmd` | compatibility script: starts the welcome launcher: `--launch --root app` |
//! | `app/runtime/windows-x86_64/bin/narwhal-host.exe` | the host, marker `exact,dialogs` |
//! | `app/runtime/windows-x86_64/bin/narwhal_geometry_core.dll` | OCCT inside, beside the host |
//! | `app/runtime/windows-x86_64/bin/narwhal-converter-supervisor.exe` | supervised Cap |
//! | `app/runtime/windows-x86_64/bin/narwhal-welcome.exe` | launcher: preflight, then host |
//! | `app/narwhal3d/kernel/bin/brep_writer-windows-x86_64.exe` | exact-save helper (`ONBREP 1`) |
//! | `app/runtime/windows-x86_64/bin/<helper>.exe` | every `release_common::HOST_HELPERS` program |
//! | `app/runtime/windows-x86_64/bin/pdfinfo.exe`, `pdftoppm.exe` | static Poppler PDF Picture renderer (`scripts/build_windows_pdf.sh`) |
//! | `app/licenses/pdf/*` | its licences, pinned source list and source offer |
//! | `app/pdf-source/*` | its corresponding source: every `SOURCES.lock` tarball + build script |
//! | `app/narwhal3d/icons/*.png` | toolbar icons (`narwhal_host::packaged::icons_dir`) |
//! | `app/windows-exact-manifest.json` | size + SHA-256 of every other file |
//!
//! The welcome looks for the host in `runtime/<platform>-<arch>/bin` below `--root`
//! (`native/welcome/src/launch.rs` `native_host`) and for the helper as
//! `narwhal3d/kernel/bin/brep_writer-<platform>-<arch>.exe` (`native_paths.rs`); the host
//! finds the supervisor beside itself (`narwhal_host/src/supervised.rs`), and the Windows
//! loader finds the geometry DLL there.
//!
//! The verifier (`verify-exact`) refuses by name: a missing or extra file, a hash or size
//! that differs from the manifest, a host without the `exact,dialogs` marker, a PE import
//! that is neither shipped nor a Windows system DLL (a MinGW runtime DLL is exactly that),
//! a welcome without its launch contract, a helper without its protocol, and any
//! interpreter payload (`.py`, `.pyc`, `.pyd`, a Blender directory).
use crate::windows_assemble::write_zip;
use crate::windows_release::{
    contains, extract_all, inspect_pe_image, is_regular, open_zip, safe_zip_members, sha256_file,
    validate_preview_version, walk_files, Scratch, HOST_BUILD_FEATURES_MARKER, R, WELCOME_MARKERS,
};
use serde_json::{json, Map, Value};
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};

pub const MANIFEST: &str = "app/windows-exact-manifest.json";
pub const BIN: &str = "app/runtime/windows-x86_64/bin";
pub const HOST: &str = "app/runtime/windows-x86_64/bin/narwhal-host.exe";
pub const GEOMETRY: &str = "app/runtime/windows-x86_64/bin/narwhal_geometry_core.dll";
pub const SUPERVISOR: &str = "app/runtime/windows-x86_64/bin/narwhal-converter-supervisor.exe";
pub const WELCOME: &str = "app/runtime/windows-x86_64/bin/narwhal-welcome.exe";
pub const HELPER: &str = "app/narwhal3d/kernel/bin/brep_writer-windows-x86_64.exe";
pub const LAUNCHER: &str = "Narwhal3D.cmd";
/// The top-level launcher program (`native/windows_launcher`). MEASURED (0.5.1 ZIP): the
/// package had no exe at its top, only `Narwhal3D.cmd`, and the welcome updater refuses a
/// package without `Narwhal3D.exe` (`native/welcome/src/main.rs` WINDOWS_UPDATER_SCRIPT).
pub const PORTABLE_EXE: &str = "Narwhal3D.exe";
/// `native/windows_launcher/src/main.rs` `MARKER`.
pub const PORTABLE_EXE_MARKER: &[u8] = b"narwhal3d-portable-launcher 1";
pub const HELPER_PROTOCOL: &[u8] = b"brep_writer ONBREP 1";
pub const REQUIRED: [&str; 12] = [
    PORTABLE_EXE,
    LAUNCHER,
    "README-FIRST.txt",
    "app/LICENSE",
    "app/THIRD_PARTY_NOTICES",
    "app/BUILD-INFO",
    "app/licenses/openNURBS-LICENSE.txt",
    HOST,
    GEOMETRY,
    SUPERVISOR,
    WELCOME,
    HELPER,
];
/// Licence and source evidence of the static PDF renderer (`build_windows_pdf.sh` output
/// folder `pdf-licenses/`, shipped as `app/licenses/pdf/`).
pub const PDF_LICENSES: [&str; 9] = [
    "app/licenses/pdf/poppler-COPYING",
    "app/licenses/pdf/freetype-LICENSE.TXT",
    "app/licenses/pdf/freetype-FTL.TXT",
    "app/licenses/pdf/libpng-LICENSE",
    "app/licenses/pdf/libjpeg-turbo-LICENSE.md",
    "app/licenses/pdf/openjpeg-LICENSE",
    "app/licenses/pdf/zlib-LICENSE",
    "app/licenses/pdf/SOURCES.lock",
    "app/licenses/pdf/SOURCE-OFFER.txt",
];
/// The renderer's included corresponding source (`build_windows_pdf.sh` `pdf-source/`).
pub const PDF_SOURCE: &str = "app/pdf-source";

/// Every tarball `SOURCES.lock` names is shipped in [`PDF_SOURCE`] with that SHA-256,
/// Poppler among them, plus the build recipe: the GPL source travels with the binary.
fn verify_pdf_source(root: &Path) -> R<()> {
    let lock = String::from_utf8(read(root, "app/licenses/pdf/SOURCES.lock")?)
        .map_err(|_| "SOURCES.lock is not UTF-8")?;
    let mut poppler = false;
    for line in lock
        .lines()
        .filter(|l| !l.trim().is_empty() && !l.starts_with('#'))
    {
        let mut words = line.split_whitespace();
        let (Some(sum), Some(file)) = (words.next(), words.next()) else {
            return Err(format!("SOURCES.lock line is malformed: {line}"));
        };
        if file.contains('/') || file.contains('\\') {
            return Err(format!("SOURCES.lock names a path: {file}"));
        }
        let relative = format!("{PDF_SOURCE}/{file}");
        read(root, &relative)?;
        if sha256_file(&root.join(&relative))? != sum {
            return Err(format!(
                "{relative} does not match its SOURCES.lock SHA-256"
            ));
        }
        poppler |= file.starts_with("poppler-");
    }
    if !poppler {
        return Err("SOURCES.lock does not include the Poppler source".into());
    }
    read(root, &format!("{PDF_SOURCE}/build_windows_pdf.sh"))?;
    Ok(())
}
/// DLLs that would give the PDF renderer network access. The Windows containment has no
/// per-process socket deny (README), so the renderer must not link any of them.
pub const NETWORK_DLLS: [&str; 9] = [
    "ws2_32.dll",
    "wsock32.dll",
    "winhttp.dll",
    "wininet.dll",
    "urlmon.dll",
    "dnsapi.dll",
    "iphlpapi.dll",
    "mswsock.dll",
    "webio.dll",
];
/// narwhal-picture-pdf.exe built with the Windows Job Object containment
/// (`native/picture_pdf/src/main.rs`); the pre-0.5.2 build only refused PDFs.
pub const PDF_CONTAINMENT_MARKER: &[u8] = b"could not contain the PDF renderer in a Job Object";
pub const PDF_REFUSAL: &[u8] = b"PDF Pictures currently require Linux Poppler";
/// The launcher script, byte for byte (CRLF): the welcome runs the host's own preflight
/// and then supervises the host; nothing else is started.
pub const LAUNCHER_TEXT: &str = "@echo off\r\n\
\"%~dp0app\\runtime\\windows-x86_64\\bin\\narwhal-welcome.exe\" --launch --root \"%~dp0app\" -- %*\r\n";
/// Windows' own DLLs a release binary may import (lower case). MEASURED: the import
/// tables of the cross-built host, geometry core, supervisor, welcome and helper.
pub const SYSTEM_DLLS: [&str; 42] = [
    "advapi32.dll",
    "combase.dll",
    "bcrypt.dll",
    "bcryptprimitives.dll",
    "comctl32.dll",
    "comdlg32.dll",
    "crypt32.dll",
    "d3d11.dll",
    "d3d12.dll",
    "d3dcompiler_47.dll",
    "dbghelp.dll",
    "dwmapi.dll",
    "dwrite.dll",
    "dxgi.dll",
    "gdi32.dll",
    "imm32.dll",
    "iphlpapi.dll",
    "kernel32.dll",
    "msvcrt.dll",
    "ncrypt.dll",
    "ntdll.dll",
    "ole32.dll",
    "oleaut32.dll",
    "opengl32.dll",
    "powrprof.dll",
    "propsys.dll",
    "psapi.dll",
    "rpcrt4.dll",
    "secur32.dll",
    "setupapi.dll",
    "shell32.dll",
    "shlwapi.dll",
    "ucrtbase.dll",
    "user32.dll",
    "userenv.dll",
    "usp10.dll",
    "uxtheme.dll",
    "version.dll",
    "winmm.dll",
    "ws2_32.dll",
    "wsock32.dll",
    "dnsapi.dll",
];

/// The top-level `Narwhal3D.exe`: the portable launcher (marker), a Windows GUI program (no
/// console window) with an icon group resource (the app icon in Explorer and the taskbar).
pub fn check_portable_exe(data: &[u8]) -> R<()> {
    let u16at = |o: usize| -> R<u16> {
        data.get(o..o + 2)
            .map(|b| u16::from_le_bytes([b[0], b[1]]))
            .ok_or_else(|| "Narwhal3D.exe has a truncated PE header".to_string())
    };
    let u32at = |o: usize| -> R<u32> {
        data.get(o..o + 4)
            .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
            .ok_or_else(|| "Narwhal3D.exe has a truncated PE header".to_string())
    };
    if !contains(data, PORTABLE_EXE_MARKER) {
        return Err("Narwhal3D.exe is not the portable launcher".into());
    }
    let pe = u32at(0x3c)? as usize;
    let optional = pe + 24;
    if u16at(optional + 68)? != 2 {
        return Err("Narwhal3D.exe is not a Windows GUI subsystem program".into());
    }
    let resource = u32at(optional + 112 + 16)?;
    let sections = optional + u16at(pe + 20)? as usize;
    let mut root = None;
    for i in 0..u16at(pe + 6)? as usize {
        let s = sections + 40 * i;
        let (va, raw_size, raw) = (u32at(s + 12)?, u32at(s + 16)?, u32at(s + 20)?);
        if resource != 0 && resource >= va && resource - va < raw_size {
            root = Some((raw + resource - va) as usize);
        }
    }
    let root = root.ok_or("Narwhal3D.exe has no resource directory (no app icon)")?;
    let (named, ids) = (u16at(root + 12)? as usize, u16at(root + 14)? as usize);
    for k in named..named + ids {
        if u32at(root + 16 + 8 * k)? == 14 {
            return Ok(());
        }
    }
    Err("Narwhal3D.exe has no icon group resource (no app icon)".into())
}

fn system_dll(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.starts_with("api-ms-win-") || SYSTEM_DLLS.contains(&lower.as_str())
}

fn package_name(version: &str) -> String {
    format!("Narwhal_3D-{version}-Windows-x86_64")
}

/// Refuses anything an interpreter would load, and the retired Blender runtime.
fn interpreter_payload(relative: &str) -> bool {
    let lower = relative.to_ascii_lowercase();
    [".py", ".pyc", ".pyd", ".pyo"]
        .iter()
        .any(|s| lower.ends_with(s))
        || lower
            .split('/')
            .any(|p| p == "blender" || p.starts_with("blender-") || p == "python")
}

fn read(root: &Path, relative: &str) -> R<Vec<u8>> {
    let path = root.join(relative);
    if !is_regular(&path) {
        return Err(format!("missing regular file: {relative}"));
    }
    fs::read(&path).map_err(|e| format!("{relative}: {e}"))
}

/// Inventory of every file but the manifest: `{path: {size, sha256}}`.
fn inventory(root: &Path) -> R<Map<String, Value>> {
    let mut files = Map::new();
    for relative in walk_files(root)? {
        if relative == MANIFEST {
            continue;
        }
        let path = root.join(&relative);
        let size = fs::metadata(&path).map_err(|e| e.to_string())?.len();
        files.insert(
            relative,
            json!({"size": size, "sha256": sha256_file(&path)?}),
        );
    }
    Ok(files)
}

/// [`REQUIRED`] plus every cross-platform helper program as `<bin>/<name>.exe`.
pub fn required_files() -> Vec<String> {
    let mut files: Vec<String> = REQUIRED.iter().map(|s| s.to_string()).collect();
    for name in crate::release_common::HOST_HELPERS {
        let path = format!("{BIN}/{name}.exe");
        if !files.contains(&path) {
            files.push(path);
        }
    }
    for name in crate::release_common::PDF_RENDERER {
        files.push(format!("{BIN}/{name}.exe"));
    }
    files.extend(PDF_LICENSES.iter().map(|s| s.to_string()));
    files
}

pub struct Expected<'a> {
    pub version: &'a str,
    pub revision: &'a str,
}

/// Every content rule of an unpacked package rooted at `root`; the manifest last.
pub fn verify_directory(root: &Path, expected: &Expected) -> R<Value> {
    let files = walk_files(root)?;
    if let Some(bad) = files.iter().find(|f| interpreter_payload(f)) {
        return Err(format!("interpreter payload in the exact release: {bad}"));
    }
    let present: BTreeSet<&str> = files.iter().map(String::as_str).collect();
    for required in required_files()
        .iter()
        .map(String::as_str)
        .chain([MANIFEST])
    {
        if !present.contains(required) {
            return Err(format!("missing regular file: {required}"));
        }
    }
    if read(root, LAUNCHER)? != LAUNCHER_TEXT.as_bytes() {
        return Err("Narwhal3D.cmd is not the welcome launcher".into());
    }
    check_portable_exe(&read(root, PORTABLE_EXE)?)?;
    let icons = format!("app/{}/", crate::release_common::ICONS_DIR);
    if !files
        .iter()
        .any(|f| f.starts_with(&icons) && f.ends_with(".png"))
    {
        return Err(format!(
            "{icons} is missing or holds no PNG (toolbar icons)"
        ));
    }
    let library = format!("{BIN}/narwhal-library-core.exe");
    if !contains(&read(root, &library)?, b"narwhal-library-core 1") {
        return Err("narwhal-library-core.exe lacks its narwhal-library-core 1 protocol".into());
    }
    let pdf = read(root, &format!("{BIN}/narwhal-picture-pdf.exe"))?;
    if !contains(&pdf, PDF_CONTAINMENT_MARKER) || contains(&pdf, PDF_REFUSAL) {
        return Err(
            "narwhal-picture-pdf.exe lacks the Windows Job Object containment (PDF Pictures would refuse)"
                .into(),
        );
    }
    for name in crate::release_common::PDF_RENDERER {
        let relative = format!("{BIN}/{name}.exe");
        if !contains(
            &read(root, &relative)?,
            format!("{name} version").as_bytes(),
        ) {
            return Err(format!("{name}.exe is not the Poppler {name} renderer"));
        }
    }
    verify_pdf_source(root)?;
    let host = read(root, HOST)?;
    if !contains(&host, HOST_BUILD_FEATURES_MARKER) {
        return Err("narwhal-host.exe is not an exact + dialogs release build".into());
    }
    crate::release_common::check_host_geometry_core(&host, "narwhal-host.exe")?;
    let welcome = read(root, WELCOME)?;
    if !WELCOME_MARKERS.iter().all(|m| contains(&welcome, m)) {
        return Err("narwhal-welcome.exe lacks its launch/request contract".into());
    }
    if !contains(&read(root, HELPER)?, HELPER_PROTOCOL) {
        return Err("exact-save helper lacks the brep_writer ONBREP 1 protocol".into());
    }
    // Every PE: a real x86-64 image whose imports are shipped beside it or are Windows'.
    let shipped: BTreeSet<String> = files
        .iter()
        .filter_map(|f| f.rsplit('/').next())
        .map(str::to_ascii_lowercase)
        .collect();
    let mut imports = Map::new();
    for relative in files
        .iter()
        .filter(|f| f.ends_with(".exe") || f.ends_with(".dll"))
    {
        let identity = inspect_pe_image(
            &read(root, relative)?,
            relative,
            &[],
            relative.ends_with(".dll"),
        )?;
        let renderer = crate::release_common::PDF_RENDERER
            .iter()
            .any(|n| *relative == format!("{BIN}/{n}.exe"));
        for dll in &identity.dependencies {
            if renderer && NETWORK_DLLS.contains(&dll.to_ascii_lowercase().as_str()) {
                return Err(format!(
                    "{relative} imports {dll}: the PDF renderer must have no network access"
                ));
            }
            if renderer && !system_dll(dll) {
                return Err(format!(
                    "{relative} imports {dll}: the PDF renderer must be static (system DLLs only)"
                ));
            }
            if !system_dll(dll) && !shipped.contains(&dll.to_ascii_lowercase()) {
                return Err(format!(
                    "{relative} imports {dll}, which is neither shipped nor a Windows system DLL"
                ));
            }
        }
        imports.insert(relative.clone(), json!(identity.dependencies));
    }
    if !imports[HOST].as_array().is_some_and(|d| {
        d.iter().any(|n| {
            n.as_str()
                .is_some_and(|n| n.eq_ignore_ascii_case("narwhal_geometry_core.dll"))
        })
    }) {
        return Err("narwhal-host.exe does not link the shipped geometry core".into());
    }
    let manifest: Value =
        serde_json::from_slice(&read(root, MANIFEST)?).map_err(|e| format!("{MANIFEST}: {e}"))?;
    if manifest["schema"] != json!(1)
        || manifest["target"] != json!("windows-x86_64-exact")
        || manifest["version"] != json!(expected.version)
        || manifest["source_revision"] != json!(expected.revision)
    {
        return Err("manifest identity (schema/target/version/revision) does not match".into());
    }
    if manifest["host_build_features"] != json!(String::from_utf8_lossy(HOST_BUILD_FEATURES_MARKER))
    {
        return Err("manifest does not record the exact,dialogs host marker".into());
    }
    if manifest["files"] != Value::Object(inventory(root)?) {
        return Err("Windows exact package inventory/hash manifest does not match".into());
    }
    Ok(json!({"files": files.len(), "imports": imports}))
}

pub fn verify_zip(path: &Path, expected: &Expected) -> R<Value> {
    let root_name = package_name(expected.version);
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    if name != format!("{root_name}.zip") {
        return Err(format!("expected ZIP name {root_name}.zip, got {name}"));
    }
    let sidecar = path.with_file_name(format!("{name}.sha256"));
    let text = fs::read(&sidecar).map_err(|_| "Windows ZIP checksum sidecar is missing")?;
    if String::from_utf8_lossy(&text).trim() != format!("{}  {name}", sha256_file(path)?) {
        return Err("Windows ZIP checksum sidecar does not match".into());
    }
    let mut archive = open_zip(path)?;
    safe_zip_members(&mut archive, &root_name)?;
    let parent = path.parent().unwrap_or(Path::new("."));
    let scratch = Scratch::new(parent, ".narwhal-windows-exact-verify-")?;
    extract_all(&mut archive, &scratch.0)?;
    verify_directory(&scratch.0.join(&root_name), expected)
}

pub fn verify(release: &Path, expected: &Expected) -> R<Value> {
    validate_preview_version(expected.version)?;
    if release.is_dir() {
        verify_directory(release, expected)
    } else {
        verify_zip(release, expected)
    }
}

pub struct AssembleArgs {
    /// `scripts/cross_build_windows_exact.sh` output: host, geometry DLL, supervisor, BUILD-INFO.
    pub dist: PathBuf,
    pub welcome: PathBuf,
    /// `native/windows_launcher` build: Narwhal3D.exe, copied to the package top.
    pub launcher: PathBuf,
    pub exact_save_helper: PathBuf,
    /// Folder holding `<name>.exe` for every `HOST_HELPERS` program except the welcome.
    pub helpers: PathBuf,
    /// `scripts/build_windows_pdf.sh` output: pdfinfo.exe, pdftoppm.exe, pdf-licenses/.
    pub pdf_renderer: PathBuf,
    pub source_root: PathBuf,
    pub version: String,
    pub source_revision: String,
    pub source_date_epoch: i64,
    pub output_dir: PathBuf,
}

fn copy(source: &Path, package: &Path, relative: &str) -> R<()> {
    if !is_regular(source) {
        return Err(format!("missing regular input: {}", source.display()));
    }
    let target = package.join(relative);
    fs::create_dir_all(target.parent().unwrap()).map_err(|e| e.to_string())?;
    fs::copy(source, &target).map_err(|e| format!("{}: {e}", source.display()))?;
    Ok(())
}

fn copy_tree(source: &Path, package: &Path, relative: &str) -> R<()> {
    for file in walk_files(source)? {
        copy(&source.join(&file), package, &format!("{relative}/{file}"))?;
    }
    Ok(())
}

/// Lays out the package, writes its manifest, checks it with [`verify_directory`] and
/// writes the deterministic ZIP and its `.sha256`. Returns (package dir, ZIP).
pub fn assemble(args: &AssembleArgs) -> R<(PathBuf, PathBuf)> {
    validate_preview_version(&args.version)?;
    if args.source_revision.len() != 40
        || !args
            .source_revision
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    {
        return Err("source revision must be 40 lowercase hexadecimal characters".into());
    }
    fs::create_dir_all(&args.output_dir).map_err(|e| e.to_string())?;
    let name = package_name(&args.version);
    let package = args.output_dir.join(&name);
    let archive = args.output_dir.join(format!("{name}.zip"));
    if fs::symlink_metadata(&package).is_ok() || fs::symlink_metadata(&archive).is_ok() {
        return Err("refusing to overwrite an existing Windows exact release output".into());
    }
    let build = || -> R<()> {
        let src = &args.source_root;
        copy(&args.dist.join("narwhal-host.exe"), &package, HOST)?;
        copy(
            &args.dist.join("narwhal_geometry_core.dll"),
            &package,
            GEOMETRY,
        )?;
        copy(
            &args.dist.join("narwhal-converter-supervisor.exe"),
            &package,
            SUPERVISOR,
        )?;
        copy(&args.dist.join("BUILD-INFO"), &package, "app/BUILD-INFO")?;
        copy(&args.welcome, &package, WELCOME)?;
        copy(&args.launcher, &package, PORTABLE_EXE)?;
        copy(&args.exact_save_helper, &package, HELPER)?;
        for name in crate::release_common::HOST_HELPERS {
            if name != "narwhal-welcome" {
                let file = format!("{name}.exe");
                copy(
                    &args.helpers.join(&file),
                    &package,
                    &format!("{BIN}/{file}"),
                )?;
            }
        }
        for name in crate::release_common::PDF_RENDERER {
            let file = format!("{name}.exe");
            copy(
                &args.pdf_renderer.join(&file),
                &package,
                &format!("{BIN}/{file}"),
            )?;
        }
        copy_tree(
            &args.pdf_renderer.join("pdf-licenses"),
            &package,
            "app/licenses/pdf",
        )?;
        copy_tree(&args.pdf_renderer.join("pdf-source"), &package, PDF_SOURCE)?;
        copy_tree(
            &src.join(crate::release_common::ICONS_DIR),
            &package,
            &format!("app/{}", crate::release_common::ICONS_DIR),
        )?;
        copy(&src.join("LICENSE"), &package, "app/LICENSE")?;
        copy(
            &src.join("THIRD_PARTY_NOTICES"),
            &package,
            "app/THIRD_PARTY_NOTICES",
        )?;
        copy_tree(&src.join("licenses"), &package, "app/licenses")?;
        copy(
            &src.join("native/application_core/OPENNURBS_LICENSE"),
            &package,
            "app/licenses/openNURBS-LICENSE.txt",
        )?;
        fs::write(package.join(LAUNCHER), LAUNCHER_TEXT).map_err(|e| e.to_string())?;
        fs::write(
            package.join("README-FIRST.txt"),
            format!(
                "Narwhal 3D {} early prerelease (Windows x86_64, exact native host)\r\n\r\n\
                 Extract the complete folder and run Narwhal3D.exe (Narwhal3D.cmd does the same). Keep the app folder beside it.\r\n\
                 Cross-built on Linux with MinGW-w64; unsigned, so Windows SmartScreen may warn.\r\n\
                 Physical-GPU and real-Windows acceptance are pending.\r\n",
                args.version
            ),
        )
        .map_err(|e| e.to_string())?;
        let manifest = json!({
            "schema": 1,
            "target": "windows-x86_64-exact",
            "version": args.version,
            "source_revision": args.source_revision,
            "host_build_features": String::from_utf8_lossy(HOST_BUILD_FEATURES_MARKER),
            "files": inventory(&package)?,
        });
        fs::write(
            package.join(MANIFEST),
            serde_json::to_string_pretty(&manifest).unwrap() + "\n",
        )
        .map_err(|e| e.to_string())?;
        let expected = Expected {
            version: &args.version,
            revision: &args.source_revision,
        };
        verify_directory(&package, &expected)?;
        write_zip(&package, &archive, args.source_date_epoch)
    };
    if let Err(e) = build() {
        let _ = fs::remove_dir_all(&package);
        let _ = fs::remove_file(&archive);
        return Err(e);
    }
    Ok((package, archive))
}

pub const USAGE: &str = "usage: windows-release assemble-exact --dist D --welcome W --launcher L --exact-save-helper H --helpers D --pdf-renderer P --source-root S --version V --source-revision R --source-date-epoch N --output-dir O
       windows-release verify-exact <dir|zip> --expected-version V --expected-source-revision R";

/// `windows-release assemble-exact|verify-exact ...` (dispatched by `windows_assemble::cli`).
pub fn cli(command: &str, rest: &[String]) -> R<()> {
    let mut flags = std::collections::BTreeMap::new();
    let mut positional = Vec::new();
    let mut i = 0;
    while i < rest.len() {
        if rest[i].starts_with("--") {
            let value = rest
                .get(i + 1)
                .ok_or(format!("{} needs a value\n{USAGE}", rest[i]))?;
            flags.insert(rest[i].as_str(), value.clone());
            i += 2;
        } else {
            positional.push(rest[i].clone());
            i += 1;
        }
    }
    let get = |k: &str| {
        flags
            .get(k)
            .cloned()
            .ok_or(format!("{k} is required\n{USAGE}"))
    };
    match command {
        "verify-exact" => {
            let [release] = positional.as_slice() else {
                return Err(USAGE.into());
            };
            let (version, revision) = (
                get("--expected-version")?,
                get("--expected-source-revision")?,
            );
            let report = verify(
                Path::new(release),
                &Expected {
                    version: &version,
                    revision: &revision,
                },
            )?;
            println!("Windows exact release verified: {} files", report["files"]);
            Ok(())
        }
        "assemble-exact" => {
            let args = AssembleArgs {
                dist: get("--dist")?.into(),
                welcome: get("--welcome")?.into(),
                launcher: get("--launcher")?.into(),
                exact_save_helper: get("--exact-save-helper")?.into(),
                helpers: get("--helpers")?.into(),
                pdf_renderer: get("--pdf-renderer")?.into(),
                source_root: get("--source-root")?.into(),
                version: get("--version")?,
                source_revision: get("--source-revision")?,
                source_date_epoch: get("--source-date-epoch")?
                    .parse()
                    .map_err(|_| "--source-date-epoch must be an integer")?,
                output_dir: get("--output-dir")?.into(),
            };
            let (package, archive) = assemble(&args)?;
            println!("{}\n{}", package.display(), archive.display());
            Ok(())
        }
        _ => Err(USAGE.into()),
    }
}

#[cfg(test)]
#[path = "windows_exact_tests.rs"]
mod tests;
