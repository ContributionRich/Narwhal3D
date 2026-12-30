//! `narwhal-host --preflight`: the native route's required-component check, run by the
//! launcher (`native/welcome` launch.rs) before any window opens. The Blender route's
//! equivalent is `launch/check_native.py`; this one needs no interpreter.
//!
//! The Rust cores are linked into this executable, so a missing or mismatched shared
//! library (OCCT, geometry_core) stops the process in the system loader, which names the
//! library on stderr before `main` runs -- the same message a Python `ctypes` load gives
//! today. What is left to check here is what a link cannot prove:
//!
//! * the build carries the exact OCCT kernel (`--features exact`) and the native file
//!   dialogs (`--features dialogs`): a release without either must not start;
//! * exact replay: a cylinder recipe is 3 analytic faces `{PLANE: 2, CYLINDER: 1}`,
//!   airtight, volume `12 pi` (MEASURED `check_geometry_consumers`, the same solid);
//! * supervised exact Cap: the cylinder's wall capped in the supervised worker is again
//!   `{PLANE: 2, CYLINDER: 1}`, airtight, `12 pi` (MEASURED `check_cap_consumers`).
//!
//! On failure the launcher prints/logs `STARTUP_ERROR` and opens no window.

/// The line printed when every check passed (as `check_native.py` prints it).
pub const PASSED: &str = "[narwhal3d] required native startup checks passed";

/// The features a startable build must carry: `Err` names the first one missing.
pub fn require_features(exact: bool, dialogs: bool) -> Result<(), String> {
    if !exact {
        return Err("this native host was built without the exact OCCT kernel \
                    (build narwhal-host with --features exact,dialogs)"
            .into());
    }
    if !dialogs {
        return Err(
            "this native host was built without the native file dialogs \
                    (build narwhal-host with --features exact,dialogs)"
                .into(),
        );
    }
    Ok(())
}

/// Every check, in order; `Err` is the first reason the application cannot start.
pub fn run() -> Result<(), String> {
    require_features(cfg!(feature = "exact"), cfg!(feature = "dialogs"))?;
    exact_checks()
}

#[cfg(feature = "exact")]
mod occt {
    /// geometry_core's ABI-1 inspection record (`NarwhalBrepInspectionV1`).
    #[repr(C)]
    #[derive(Default, Debug)]
    pub struct Inspection {
        pub struct_size: u32,
        pub abi_version: u32,
        pub valid: u32,
        pub airtight: u32,
        pub face_count: u64,
        pub edge_count: u64,
        pub vertex_count: u64,
        pub volume: f64,
        /// plane, cylinder, cone, sphere, torus, bezier, bspline, revolution, extrusion,
        /// offset, other.
        pub kinds: [u64; 11],
    }
    extern "C" {
        fn narwhal_geometry_core_inspect_brep(p: *const u8, n: usize, out: *mut Inspection) -> i32;
    }

    pub fn inspect(bytes: &[u8]) -> Result<Inspection, String> {
        let mut i = Inspection {
            struct_size: std::mem::size_of::<Inspection>() as u32,
            abi_version: 1,
            ..Default::default()
        };
        let status =
            unsafe { narwhal_geometry_core_inspect_brep(bytes.as_ptr(), bytes.len(), &mut i) };
        if status != 0 {
            return Err(format!("exact BRep inspection failed ({status})"));
        }
        Ok(i)
    }
}

/// A cylinder of radius 2, height 3 (the Python preflight's solid).
pub const CYLINDER: &str = r#"{"kind":"cylinder","radius":2.0,"height":3.0}"#;

/// Whether an inspected shape is the closed exact cylinder: 3 faces, 2 planes and 1
/// cylinder, airtight, volume `12 pi`.
#[cfg(feature = "exact")]
fn is_exact_cylinder(i: &occt::Inspection) -> bool {
    let expected = 12.0 * std::f64::consts::PI;
    let mut kinds = [0u64; 11];
    kinds[0] = 2;
    kinds[1] = 1;
    i.valid == 1
        && i.airtight == 1
        && i.face_count == 3
        && i.kinds == kinds
        && ((i.volume - expected) / expected).abs() <= 1e-10
}

/// A 2 x 3 x 4 box recipe: the document layer must measure it as 6 PLANE faces, airtight,
/// volume 24.
pub const BOX: &str = r#"{"kind":"box","dx":2.0,"dy":3.0,"dz":4.0}"#;

/// The document layer (native/host_document) measures an exact master through its own
/// geometry_core link. MEASURED (0.5.0 Windows/macOS): that crate was built without it
/// while this executable's own link worked, so the cylinder checks passed and every Box,
/// Loft, Boolean and STEP failed with "geometry_core not linked".
#[cfg(feature = "exact")]
fn document_checks() -> Result<(), String> {
    if !narwhal_host_document::geometry_core_available() {
        return Err(
            "the document layer was built without the exact OCCT kernel \
                    (geometry_core not linked into host_document)"
                .into(),
        );
    }
    let bytes = crate::exact::replay(BOX).map_err(|e| format!("exact Box replay: {e}"))?;
    let master = narwhal_host_document::Master::measure(bytes.into())
        .map_err(|e| format!("document exact Box master: {}", e.message()))?;
    let s = &master.summary;
    let faces = s["face_types"].as_object();
    let planes = faces.map(|f| (f.len(), f.get("PLANE").and_then(|v| v.as_u64())));
    let volume = s["volume"].as_f64().unwrap_or(f64::NAN);
    if planes != Some((1, Some(6))) || s["airtight"] != true || (volume - 24.0).abs() > 1e-9 {
        return Err(format!(
            "document exact Box master is not 6 airtight planes of volume 24: {}",
            serde_json::Value::Object((**s).clone())
        ));
    }
    Ok(())
}

#[cfg(feature = "exact")]
fn exact_checks() -> Result<(), String> {
    document_checks()?;
    let solid = crate::exact::replay(CYLINDER).map_err(|e| format!("exact replay: {e}"))?;
    if !is_exact_cylinder(&occt::inspect(&solid)?) {
        return Err("exact replay did not build a closed analytic cylinder".into());
    }
    let wall = (1..=3)
        .map(|index| format!(r#"{{"kind":"face","index":{index},"a":{CYLINDER}}}"#))
        .find(|face| {
            crate::exact::replay(face)
                .and_then(|b| occt::inspect(&b))
                .is_ok_and(|i| i.face_count == 1 && i.kinds[1] == 1)
        })
        .ok_or("exact replay did not extract the cylinder's wall")?;
    let cap = format!(r#"{{"kind":"cap","tolerance":0.01,"a":{wall}}}"#);
    let capped = crate::exact::replay(&cap).map_err(|e| format!("exact Cap: {e}"))?;
    if !is_exact_cylinder(&occt::inspect(&capped)?) {
        return Err("supervised exact Cap did not close the cylinder exactly".into());
    }
    Ok(())
}

#[cfg(not(feature = "exact"))]
fn exact_checks() -> Result<(), String> {
    Err("exact OCCT solids need a native host built with the `exact` feature".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_build_without_exact_or_dialogs_is_refused_by_name() {
        assert!(require_features(false, true)
            .unwrap_err()
            .contains("exact OCCT"));
        assert!(require_features(true, false)
            .unwrap_err()
            .contains("file dialogs"));
        assert_eq!(require_features(true, true), Ok(()));
    }

    /// The real checks pass on a correctly built host (exact + dialogs).
    #[cfg(all(feature = "exact", feature = "dialogs"))]
    #[test]
    fn the_preflight_passes_on_an_exact_dialogs_build() {
        assert_eq!(run(), Ok(()));
    }

    /// The document layer measures the exact Box master (fails on a host_document built
    /// without geometry_core).
    #[cfg(feature = "exact")]
    #[test]
    fn the_document_layer_measures_an_exact_box() {
        assert_eq!(document_checks(), Ok(()));
    }

    /// A faceted or open shape fails the cylinder check.
    #[cfg(feature = "exact")]
    #[test]
    fn an_open_or_faceted_cylinder_fails() {
        let wall = crate::exact::replay(&format!(r#"{{"kind":"face","index":1,"a":{CYLINDER}}}"#))
            .unwrap();
        assert!(!is_exact_cylinder(&occt::inspect(&wall).unwrap()));
        let solid = crate::exact::replay(CYLINDER).unwrap();
        let mut i = occt::inspect(&solid).unwrap();
        assert!(is_exact_cylinder(&i));
        i.kinds = [5, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        assert!(!is_exact_cylinder(&i), "planes only: faceted");
    }
}
