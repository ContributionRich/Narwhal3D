//! Native admission of the required cores, before any Python process starts.
//!
//! The pure, selection and CorelDRAW cores have no Python fallback. Each must be found,
//! load, report its ABI version and export every symbol its runtime adapter binds. A
//! failure here stops startup before the Python semantic preflight
//! (`launch/check_native.py`) and before the runtime.
//!
//! Library lookup mirrors the Python loaders exactly. An explicit `NARWHAL_*_CORE` path
//! is the only candidate. Without one, the packaged slot `narwhal3d/native/` is used, and
//! the CDR core also tries its two development slots. Admission never quietly prefers a
//! copy the application itself would not load.
//!
//! The geometry core is deliberately absent: on Windows its OCCT dependencies are found
//! through the Python SDK path, so only the Python preflight can load it the way the
//! application does.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

/// One required native core and the ABI contract its runtime adapter binds.
#[derive(Clone, Copy, Debug)]
pub struct Core {
    /// Owner name used in diagnostics ("required {owner} native core ...").
    pub component: &'static str,
    /// Explicit library override, as read by the Python loader.
    pub env: &'static str,
    /// Library stem: `lib{stem}.so` or `{stem}.dll`.
    pub stem: &'static str,
    /// `extern "C" fn() -> u32` returning the ABI version.
    pub abi_symbol: &'static str,
    pub abi: u32,
    pub exports: &'static [&'static str],
    /// The Python loader expands `~` in the explicit override.
    pub expand_user: bool,
    /// The Python loader also tries `runtime/<platform>/bin` and `artifacts/<dir>/<platform>`.
    pub development_slots: Option<&'static str>,
}

/// Exports bound by the pure-core adapters. `launch/check_native.py` also calls most of them.
pub const PURE_EXPORTS: &[&str] = &[
    "narwhal_pure_core_interpolate_helper_v1",
    "narwhal_pure_core_interpolate",
    "narwhal_pure_core_interpolate_periodic",
    "narwhal_pure_core_skin_control_net",
    "narwhal_pure_core_coil_plan",
    "narwhal_pure_core_catenary_plan_v2",
    "narwhal_pure_core_stl_size_owned",
    "narwhal_pure_core_stl_encode_owned",
    "narwhal_pure_core_stl_file_size",
    "narwhal_pure_core_stl_file_decode",
    "narwhal_pure_core_stl_import_mesh_decode",
    "narwhal_pure_core_stl_normal",
    "narwhal_pure_core_obj_encode_into",
    "narwhal_pure_core_vector_encode_v1",
    "narwhal_pure_core_vector_len_v1",
    "narwhal_pure_core_vector_copy_v1",
    "narwhal_pure_core_vector_free_v1",
    "narwhal_pure_core_vector_validate_v1",
    "narwhal_pure_core_dxf_owned_abi_version",
    "narwhal_pure_core_dxf_owned_colors",
    "narwhal_pure_core_dxf_owned_units",
    "narwhal_pure_core_dxf_owned_capacity",
    "narwhal_pure_core_dxf_owned_encode",
    "narwhal_pure_core_tween_plan_v1",
    "narwhal_pure_core_tween_knots_v1",
    "narwhal_pure_core_tween_lengths_v1",
    "narwhal_pure_core_ear_clip_display",
    "narwhal_pure_core_earclip_signed_area_v1",
    "narwhal_pure_core_control_point_curve_preview",
    "narwhal_pure_core_preview_sample_v1",
    "narwhal_pure_core_dxf_reader24_abi_version",
    "narwhal_pure_core_dxf_reader24_decode",
    "narwhal_pure_core_nearest_on_nurbs",
    "narwhal_pure_core_nearest_on_callbacks_v1",
    "narwhal_pure_core_nearest_on_curve_record",
    "narwhal_pure_core_nearest_primitive_target_v1",
    "narwhal_pure_core_nearest_accept_v1",
    "narwhal_pure_core_options_abi",
    "narwhal_pure_core_options_resolve",
    "narwhal_pure_core_options_prompt",
    "narwhal_pure_core_options_parse_bool",
    "narwhal_pure_core_options_format_bool",
    "narwhal_pure_core_options_key_split",
    "narwhal_pure_core_options_format_option",
    "narwhal_pure_core_options_coerce",
    "narwhal_pure_core_remove_join_cv_v1",
    "narwhal_pure_core_sample_nurbs",
    "narwhal_pure_core_line_samples",
    "narwhal_pure_core_polyline_samples",
    "narwhal_pure_core_polycurve_samples",
    "narwhal_pure_core_brep_edge_samples",
    "narwhal_pure_core_offset_fit",
    "narwhal_pure_core_dxf_approx_points",
    "narwhal_pure_core_surface_offset",
    "narwhal_pure_core_planar_area_centroid",
    "narwhal_pure_core_curve_plane_v1",
    "narwhal_pure_core_surface_mass_total_v1",
    "narwhal_pure_core_combine_centroids_v1",
    "narwhal_pure_core_angle_between_v1",
    "narwhal_pure_core_surface_grid",
    "narwhal_pure_core_surface_display_params",
    "narwhal_pure_core_sweep_style_v1",
    "narwhal_pure_core_sweep1_route_v1",
    "narwhal_pure_core_sweep_pipe_plan_v1",
    "narwhal_pure_core_sweep_pipe_circle_v1",
    "narwhal_pure_core_sweep_transforms_v1",
    "narwhal_pure_core_sweep1_frames_v1",
    "narwhal_pure_core_sweep2_frames_v1",
    "narwhal_pure_core_conic_net_v1",
    "narwhal_pure_core_curve_input_reference_v1",
    "narwhal_pure_core_curve_input_segment_v1",
    "narwhal_pure_core_curve_input_edge_owner_v1",
    "narwhal_pure_core_curve_input_edge_source_v1",
    "narwhal_pure_core_curve_input_edge_v1",
    "narwhal_pure_core_curve_input_pick_v1",
    "narwhal_pure_core_curve_input_observe_v1",
    "narwhal_pure_core_curve_input_order_v1",
];

/// `narwhal3d/native_selection.py` `_REQUIRED_EXPORTS`, in the same order.
pub const SELECTION_EXPORTS: &[&str] = &[
    "narwhal_project_points_f32",
    "narwhal_projected_segments_rect_query_f32",
    "narwhal_projected_curves_rect_query_f32",
    "narwhal_nearest_projected_curve_f32",
    "narwhal_projected_snap_distances_f64",
    "narwhal_project_display_points_f64",
    "narwhal_nearest_projected_polylines_f64",
    "narwhal_nearest_projected_polylines_clipped_f64",
    "narwhal_nearest_screen_polyline_f64",
    "narwhal_gumball_polyline_distances_f64",
    "narwhal_screen_rects_from_aabbs_f64",
    "narwhal_reached_screen_rect_indices_f64",
    "narwhal_reached_aabb_indices_f64",
    "narwhal_min_screen_rect_distances2_f64",
    "narwhal_screen_boxes_from_world_f64",
    "narwhal_discrete_snap_survivors_f64",
    "narwhal_oriented_bbox_center_f64",
    "narwhal_ordered_selection_apply_u32",
    "narwhal_world_rect_hit_mask_f64",
    "narwhal_screen_boxes_from_clip_f64",
    "narwhal_nearest_projected_point_f64",
    "narwhal_nearest_projected_sample_f64",
    "narwhal_projected_points_rect_query_f64",
    "narwhal_intersection_snaps_f64",
    "narwhal_dynamic_perp_tan_snaps_f64",
    "narwhal_subobject_pick_part_v1",
    "narwhal_subobject_nearest_polyline_v1",
    "narwhal_subobject_toggle_v1",
    "narwhal_pick_hits_v1",
    "narwhal_pick_padded_bounds_f64",
    "narwhal_pick_crossing_touched_v1",
    "narwhal_triangle_bvh_build_f64",
    "narwhal_triangle_bvh_ray_cast_f64",
    "narwhal_triangle_bvh_free",
];

/// `narwhal3d/native_cdr.py` `_REQUIRED_EXPORTS`, in the same order.
pub const CDR_EXPORTS: &[&str] = &[
    "narwhal_cdr_v15_riff",
    "narwhal_cdr_v15_package",
    "narwhal_cdr_v15_validate_package",
    "narwhal_cdr_v15_read",
    "narwhal_cdr_v15_read_error",
];

pub const PURE: Core = Core {
    component: "pure",
    env: "NARWHAL_PURE_CORE",
    stem: "narwhal_pure_core",
    abi_symbol: "narwhal_pure_core_abi_version",
    abi: 1,
    exports: PURE_EXPORTS,
    expand_user: true,
    development_slots: None,
};

pub const SELECTION: Core = Core {
    component: "selection",
    env: "NARWHAL_SELECTION_CORE",
    stem: "narwhal_selection_core",
    abi_symbol: "narwhal_selection_core_abi_version",
    abi: 1,
    exports: SELECTION_EXPORTS,
    expand_user: true,
    development_slots: None,
};

pub const CDR: Core = Core {
    component: "CDR",
    env: "NARWHAL_CDR_CORE",
    stem: "narwhal_cdr_core",
    abi_symbol: "narwhal_cdr_abi_version",
    abi: 3,
    exports: CDR_EXPORTS,
    expand_user: false,
    development_slots: Some("cdr-core"),
};

/// Plain observer ABI; native document clients admit this descriptor before use.
pub const DOCUMENT_OBSERVER: Core = Core {
    component: "document observer",
    env: "NARWHAL_DOCUMENT_OBSERVER_CORE",
    stem: "narwhal_document_observer",
    abi_symbol: "nwo_abi_version",
    abi: 1,
    exports: &["nwo_observe_v1", "nwo_free_v1"],
    expand_user: true,
    development_slots: Some("document-observer-core"),
};

/// Python-free exact native document mirror reader.
pub const DOCUMENT_MIRROR: Core = Core {
    component: "document mirror",
    env: "NARWHAL_DOCUMENT_MIRROR_CORE",
    stem: "narwhal_document_mirror",
    abi_symbol: "nwm_reader_abi_version",
    abi: 1,
    exports: &["nwm_read_v1", "nwm_free"],
    expand_user: true,
    development_slots: Some("document-mirror-core"),
};

/// Every core admitted before the Python preflight, in admission order.
pub const REQUIRED: [Core; 3] = [PURE, SELECTION, CDR];

/// The platform's file name for a library stem.
pub fn library_file(stem: &str) -> String {
    if cfg!(windows) {
        format!("{stem}.dll")
    } else {
        format!("lib{stem}.so")
    }
}

/// Candidate paths for `core`, in the order its Python loader tries them.
pub fn candidates(
    core: &Core,
    root: &Path,
    explicit: Option<&OsStr>,
    home: Option<&Path>,
) -> Vec<PathBuf> {
    if let Some(explicit) = explicit.filter(|value| !value.is_empty()) {
        let path = Path::new(explicit);
        let path = match (core.expand_user, home, path.strip_prefix("~")) {
            (true, Some(home), Ok(rest)) => home.join(rest),
            _ => path.to_path_buf(),
        };
        return vec![path];
    }
    let name = library_file(core.stem);
    let mut paths = vec![root.join("narwhal3d").join("native").join(&name)];
    if let Some(directory) = core.development_slots {
        // Same as native_cdr.py: every non-Windows platform uses the linux-x86_64 slot.
        let platform = if cfg!(windows) {
            "windows-x86_64"
        } else {
            "linux-x86_64"
        };
        paths.push(root.join("runtime").join(platform).join("bin").join(&name));
        paths.push(
            root.join("artifacts")
                .join(directory)
                .join(platform)
                .join(&name),
        );
    }
    paths
}

/// Load one library and check its ABI version and exports.
pub fn admit_path(core: &Core, path: &Path) -> Result<(), String> {
    #[cfg(windows)]
    crate::pe::validate_windows_x64_dll(path)
        .map_err(|error| format!("{}: load failed: {error}", path.display()))?;
    let library =
        Library::open(path).map_err(|error| format!("{}: load failed: {error}", path.display()))?;
    let version = library.symbol(core.abi_symbol).ok_or_else(|| {
        format!(
            "{} lacks required export {}",
            path.display(),
            core.abi_symbol
        )
    })?;
    // SAFETY: every core declares its ABI symbol as `extern "C" fn() -> u32`.
    let version: extern "C" fn() -> u32 = unsafe { std::mem::transmute(version) };
    let found = version();
    if found != core.abi {
        return Err(format!(
            "{}: ABI version {found}, expected {}",
            path.display(),
            core.abi
        ));
    }
    if let Some(missing) = core
        .exports
        .iter()
        .find(|name| library.symbol(name).is_none())
    {
        return Err(format!(
            "{} lacks required export {missing}",
            path.display()
        ));
    }
    Ok(())
}

/// Admit `core`: the first candidate that exists and passes [`admit_path`] wins.
pub fn admit(
    core: &Core,
    root: &Path,
    explicit: Option<&OsStr>,
    home: Option<&Path>,
) -> Result<PathBuf, String> {
    let paths = candidates(core, root, explicit, home);
    let mut status = None;
    for path in &paths {
        if !path.is_file() {
            continue;
        }
        match admit_path(core, path) {
            Ok(()) => return Ok(path.clone()),
            Err(error) => status = Some(error),
        }
    }
    let status = status.unwrap_or_else(|| {
        let listed: Vec<_> = paths
            .iter()
            .map(|path| path.display().to_string())
            .collect();
        format!("no library at {}", listed.join(", "))
    });
    Err(format!(
        "required {} native core unavailable: {status}",
        core.component
    ))
}

/// Admit every [`REQUIRED`] core for the application at `root`, using the process
/// environment for explicit overrides.
pub fn admit_required(root: &Path) -> Result<(), String> {
    let home = crate::home_dir();
    for core in &REQUIRED {
        let explicit: Option<OsString> = std::env::var_os(core.env);
        admit(core, root, explicit.as_deref(), home.as_deref())?;
    }
    Ok(())
}

struct Library(*mut std::ffi::c_void);

#[cfg(unix)]
mod platform {
    use std::ffi::{c_char, c_int, c_void, CStr};
    extern "C" {
        pub fn dlopen(filename: *const c_char, flags: c_int) -> *mut c_void;
        pub fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
        pub fn dlclose(handle: *mut c_void) -> c_int;
        fn dlerror() -> *mut c_char;
    }
    pub const RTLD_NOW: c_int = 2;
    pub const RTLD_LOCAL: c_int = 0;

    pub fn last_error() -> String {
        // SAFETY: dlerror returns null or a thread-local C string valid until the next call.
        let message = unsafe { dlerror() };
        if message.is_null() {
            "unknown dynamic loader error".to_owned()
        } else {
            unsafe { CStr::from_ptr(message) }
                .to_string_lossy()
                .into_owned()
        }
    }
}

#[cfg(windows)]
mod platform {
    use std::ffi::{c_char, c_void};
    #[link(name = "kernel32")]
    extern "system" {
        pub fn LoadLibraryExW(name: *const u16, file: *mut c_void, flags: u32) -> *mut c_void;
        pub fn GetProcAddress(module: *mut c_void, name: *const c_char) -> *mut c_void;
        pub fn FreeLibrary(module: *mut c_void) -> i32;
    }
    /// LOAD_LIBRARY_SEARCH_DEFAULT_DIRS | LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, as ctypes uses.
    pub const SEARCH_FLAGS: u32 = 0x0000_1100;
}

impl Library {
    #[cfg(unix)]
    fn open(path: &Path) -> Result<Self, String> {
        use std::os::unix::ffi::OsStrExt;
        let name = std::ffi::CString::new(path.as_os_str().as_bytes())
            .map_err(|_| "path contains NUL".to_owned())?;
        // SAFETY: a valid C string; the handle is released in Drop.
        let handle =
            unsafe { platform::dlopen(name.as_ptr(), platform::RTLD_NOW | platform::RTLD_LOCAL) };
        if handle.is_null() {
            Err(platform::last_error())
        } else {
            Ok(Self(handle))
        }
    }

    #[cfg(windows)]
    fn open(path: &Path) -> Result<Self, String> {
        use std::os::windows::ffi::OsStrExt;
        // LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR requires a fully-qualified non-verbatim path;
        // std::path::absolute avoids the \\?\ prefix that can break sibling DLL lookup
        // while ensuring Windows never falls back to CWD or PATH search order.
        let resolved = std::path::absolute(path)
            .map_err(|error| format!("cannot resolve DLL path: {error}"))?;
        let wide: Vec<u16> = resolved.as_os_str().encode_wide().chain(Some(0)).collect();
        // SAFETY: a NUL-terminated wide string; the handle is released in Drop.
        let handle = unsafe {
            platform::LoadLibraryExW(wide.as_ptr(), std::ptr::null_mut(), platform::SEARCH_FLAGS)
        };
        if handle.is_null() {
            Err(std::io::Error::last_os_error().to_string())
        } else {
            Ok(Self(handle))
        }
    }

    fn symbol(&self, name: &str) -> Option<*mut std::ffi::c_void> {
        let name = std::ffi::CString::new(name).ok()?;
        #[cfg(unix)]
        // SAFETY: a live handle and a valid C string.
        let address = unsafe { platform::dlsym(self.0, name.as_ptr()) };
        #[cfg(windows)]
        // SAFETY: a live handle and a valid C string.
        let address = unsafe { platform::GetProcAddress(self.0, name.as_ptr()) };
        (!address.is_null()).then_some(address)
    }
}

impl Drop for Library {
    fn drop(&mut self) {
        // SAFETY: the handle came from a successful open and is released once.
        #[cfg(unix)]
        unsafe {
            platform::dlclose(self.0);
        }
        #[cfg(windows)]
        unsafe {
            platform::FreeLibrary(self.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixtures::{build_stub, scratch, Stub};
    use std::collections::BTreeSet;
    use std::fs;

    fn repository() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
    }

    /// Quoted identifiers starting with `prefix`, e.g. `'narwhal_x'` or `"narwhal_x"`.
    fn quoted_names(text: &str, prefix: &str) -> BTreeSet<String> {
        let mut names = BTreeSet::new();
        for quote in ['"', '\''] {
            let opening = format!("{quote}{prefix}");
            for (index, _) in text.match_indices(&opening) {
                let rest = &text[index + 1..];
                let length = rest
                    .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                    .unwrap_or(rest.len());
                if rest[length..].starts_with(quote) {
                    names.insert(rest[..length].to_owned());
                }
            }
        }
        names
    }

    fn python_tuple(path: &str, name: &str) -> BTreeSet<String> {
        let text = fs::read_to_string(repository().join(path))
            .unwrap()
            .replace("\r\n", "\n");
        let start = text.find(&format!("\n{name} = (")).unwrap();
        let end = start + text[start..].find("\n)").unwrap();
        quoted_names(&text[start..end], "narwhal_")
    }

    fn set(names: &[&str]) -> BTreeSet<String> {
        names.iter().map(|name| (*name).to_owned()).collect()
    }

    #[test]
    fn export_lists_match_the_python_loaders_and_preflight() {
        assert_eq!(
            set(SELECTION_EXPORTS),
            python_tuple("narwhal3d/native_selection.py", "_REQUIRED_EXPORTS")
        );
        assert_eq!(
            set(CDR_EXPORTS),
            python_tuple("narwhal3d/native_cdr.py", "_REQUIRED_EXPORTS")
        );
        // The pure core's required set is spread over check_native.py's probes and the
        // launcher contract test; both must stay inside the native list and vice versa.
        let mut pure = BTreeSet::new();
        for path in [
            "launch/check_native.py",
            "spike/test_desktop_native_startup.py",
        ] {
            let text = fs::read_to_string(repository().join(path)).unwrap();
            pure.extend(quoted_names(&text, "narwhal_pure_core_"));
        }
        pure.remove(PURE.abi_symbol);
        // This launcher alone requires the sweep planning and curve input rules: no Python
        // probe repeats them.
        for rules_file in [
            "native/pure_core/src/sweep_plan.rs",
            "native/pure_core/src/curve_input.rs",
        ] {
            let rules = fs::read_to_string(repository().join(rules_file)).unwrap();
            let exported = rules.split("extern \"C\" fn ").skip(1);
            pure.extend(exported.map(|rest| rest.split('(').next().unwrap().to_owned()));
        }
        assert_eq!(set(PURE_EXPORTS), pure);
        for (path, constant, core) in [
            ("narwhal3d/native_pure.py", "_ABI_VERSION = ", PURE),
            (
                "narwhal3d/native_selection.py",
                "_ABI_VERSION = ",
                SELECTION,
            ),
            ("narwhal3d/native_cdr.py", "_ABI = ", CDR),
        ] {
            let text = fs::read_to_string(repository().join(path)).unwrap();
            let line = text
                .lines()
                .find(|line| line.starts_with(constant))
                .unwrap();
            assert_eq!(
                line[constant.len()..].trim(),
                core.abi.to_string(),
                "{path}"
            );
        }
    }

    #[test]
    fn candidates_follow_the_python_loaders() {
        let root = Path::new("/app");
        let name = |core: &Core| library_file(core.stem);
        assert_eq!(
            candidates(&PURE, root, None, None),
            vec![root.join("narwhal3d").join("native").join(name(&PURE))]
        );
        assert_eq!(
            candidates(&SELECTION, root, Some(OsStr::new("")), None).len(),
            1
        );
        let platform = if cfg!(windows) {
            "windows-x86_64"
        } else {
            "linux-x86_64"
        };
        assert_eq!(
            candidates(&CDR, root, None, None),
            vec![
                root.join("narwhal3d").join("native").join(name(&CDR)),
                root.join("runtime")
                    .join(platform)
                    .join("bin")
                    .join(name(&CDR)),
                root.join("artifacts")
                    .join("cdr-core")
                    .join(platform)
                    .join(name(&CDR)),
            ]
        );
        // An explicit path is the only candidate; `~` expands where the loader expands it.
        let home = Path::new("/home/user");
        assert_eq!(
            candidates(&PURE, root, Some(OsStr::new("~/p.so")), Some(home)),
            vec![home.join("p.so")]
        );
        assert_eq!(
            candidates(&CDR, root, Some(OsStr::new("~/c.so")), Some(home)),
            vec![PathBuf::from("~/c.so")]
        );
    }

    #[test]
    fn admission_refuses_missing_wrong_abi_and_missing_exports() {
        let dir = scratch("admission");
        for core in REQUIRED {
            let root = dir.join(core.component);
            let native = root.join("narwhal3d").join("native");
            fs::create_dir_all(&native).unwrap();
            let packaged = native.join(library_file(core.stem));

            // Nothing installed: refused, naming the owner and the searched path.
            let error = admit(&core, &root, None, None).unwrap_err();
            assert!(
                error.starts_with(&format!(
                    "required {} native core unavailable: no library at",
                    core.component
                )),
                "{error}"
            );
            assert!(error.contains(&packaged.display().to_string()), "{error}");

            // A complete stub in the packaged slot is admitted.
            build_stub(&packaged, &Stub::complete(&core));
            assert_eq!(admit(&core, &root, None, None), Ok(packaged.clone()));

            // An explicit override never falls back to the healthy packaged copy.
            let missing = root.join("explicit-missing");
            let error = admit(&core, &root, Some(missing.as_os_str()), None).unwrap_err();
            assert!(
                error.contains("no library at") && error.contains("explicit-missing"),
                "{error}"
            );

            // Wrong ABI.
            let wrong = root.join(format!("wrong-{}", library_file(core.stem)));
            let mut stub = Stub::complete(&core);
            stub.abi = core.abi + 1;
            build_stub(&wrong, &stub);
            let error = admit(&core, &root, Some(wrong.as_os_str()), None).unwrap_err();
            assert!(
                error.contains(&format!(
                    "ABI version {}, expected {}",
                    core.abi + 1,
                    core.abi
                )),
                "{error}"
            );

            // Each holder's last export missing (the loop must reach the end of the list).
            let partial = root.join(format!("partial-{}", library_file(core.stem)));
            let last = *core.exports.last().unwrap();
            let mut stub = Stub::complete(&core);
            stub.exports.retain(|name| *name != last);
            build_stub(&partial, &stub);
            let error = admit(&core, &root, Some(partial.as_os_str()), None).unwrap_err();
            assert!(
                error.ends_with(&format!("lacks required export {last}")),
                "{error}"
            );

            // A file that is not a library is a load failure, not a crash or a pass.
            let junk = root.join("junk.so");
            fs::write(&junk, b"not a library").unwrap();
            let error = admit(&core, &root, Some(junk.as_os_str()), None).unwrap_err();
            assert!(error.contains("load failed"), "{error}");
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn cdr_admission_skips_an_inadmissible_slot_like_its_loader() {
        let dir = scratch("cdr-slots");
        let name = library_file(CDR.stem);
        let packaged = dir.join("narwhal3d").join("native").join(&name);
        let platform = if cfg!(windows) {
            "windows-x86_64"
        } else {
            "linux-x86_64"
        };
        let development = dir
            .join("artifacts")
            .join("cdr-core")
            .join(platform)
            .join(&name);
        let mut stale = Stub::complete(&CDR);
        stale.abi = 2;
        build_stub(&packaged, &stale);
        build_stub(&development, &Stub::complete(&CDR));
        assert_eq!(admit(&CDR, &dir, None, None), Ok(development));
        fs::remove_dir_all(dir).unwrap();
    }

    /// The real cores named by the gate environment pass admission. Skipped (with a
    /// message) only when the environment does not name them.
    #[test]
    fn real_cores_from_the_environment_are_admitted() {
        if REQUIRED
            .iter()
            .any(|core| std::env::var_os(core.env).is_none())
        {
            eprintln!(
                "real-core admission skipped: NARWHAL_PURE_CORE/SELECTION_CORE/CDR_CORE not set"
            );
            return;
        }
        admit_required(Path::new("/nonexistent-root")).unwrap();
    }
}
