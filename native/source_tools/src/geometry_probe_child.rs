//! `narwhal-source-tools geometry-probe-child LIBRARY ROOT EXPORTS REQUIRED`: the
//! disposable child that [`crate::geometry_artifact_receipt::probe`] runs against a
//! candidate geometry-core library. It replaces the retired interpreter one-liner and the
//! deleted `launch/check_native.py` producers (`check_geometry_consumers`,
//! `check_cap_consumers`) with direct C-ABI calls; no interpreter runs.
//!
//! It loads the library, resolves every export, reads its ABI and capabilities and, when
//! ROOT is non-empty, builds the exact Join and Cap startup semantics on disposable
//! geometry (the same solids the retired producers used):
//!
//! * Join: the three faces of a radius-2, height-3 cylinder sewn at 0.02 are one closed
//!   `{PLANE: 2, CYLINDER: 1}` solid of volume `12 pi`; its version-1 `join_exact` tree
//!   replays to the same solid and the tree with a changed frozen result is refused.
//! * Cap: the cylinder's wall capped at 0.01 (supervised replay) is the same closed
//!   solid; its version-1 `cap` tree replays and a changed frozen result is refused;
//!   the shifted straight loft between circles r5 at (20,0,0) and r3 at (20,0,6) caps to
//!   `{CONE: 1, PLANE: 2}` of volume `98 pi`.
//!
//! The packet is printed as JSON on stdout; every admission decision stays in the parent.

use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};
use std::f64::consts::PI;

const REPLAY_FLAG_SUPERVISED: u32 = 1;

/// geometry_core `NarwhalBrepInspectionV1` (ABI 1).
#[repr(C)]
#[derive(Default)]
struct Inspection {
    struct_size: u32,
    abi_version: u32,
    valid: u32,
    airtight: u32,
    face_count: u64,
    edge_count: u64,
    vertex_count: u64,
    volume: f64,
    /// plane, cylinder, cone, sphere, torus, bezier, bspline, revolution, extrusion,
    /// offset, other.
    kinds: [u64; 11],
}

type Replay = unsafe extern "C" fn(*const u8, usize, u32, *mut u8, usize, *mut u8, usize) -> i64;
type Inspect = unsafe extern "C" fn(*const u8, usize, *mut Inspection) -> i32;
type Bytes2 = unsafe extern "C" fn(*const u8, usize, *mut u8, usize) -> i64;
type JoinMapped =
    unsafe extern "C" fn(*const u8, usize, f64, *mut u8, usize, *mut JoinReport) -> i64;
type Part = unsafe extern "C" fn(*const u8, usize, u32, u32, *mut u8, usize) -> i64;

/// geometry_core `NarwhalJoinReportV1`.
#[repr(C)]
struct JoinReport {
    struct_size: u32,
    version: u32,
    status: i32,
    input_count: u32,
    group_count: u32,
    offsets: [u32; 257],
    members: [u32; 256],
    closed: [u32; 256],
}

struct Core {
    replay: Replay,
    inspect: Inspect,
    compound: Bytes2,
    join: JoinMapped,
    part: Part,
}

const CYLINDER: &str = r#"{"kind":"cylinder","radius":2.0,"height":3.0}"#;

impl Core {
    fn replay(&self, recipe: &Value, flags: u32) -> Result<Vec<u8>, String> {
        let text = recipe.to_string();
        let mut detail = vec![0u8; 2048];
        let call = |out: *mut u8, cap: usize, detail: &mut [u8]| unsafe {
            (self.replay)(
                text.as_ptr(),
                text.len(),
                flags,
                out,
                cap,
                detail.as_mut_ptr(),
                detail.len(),
            )
        };
        let n = call(std::ptr::null_mut(), 0, &mut detail);
        if n <= 0 || n > 256 * 1024 * 1024 {
            let why = String::from_utf8_lossy(&detail);
            return Err(format!(
                "replay refused ({n}): {}",
                why.trim_end_matches('\0')
            ));
        }
        let mut out = vec![0u8; n as usize];
        if call(out.as_mut_ptr(), out.len(), &mut detail) != n {
            return Err("replay changed size between passes".into());
        }
        Ok(out)
    }

    fn two_pass(
        &self,
        call: impl Fn(*mut u8, usize) -> i64,
        what: &str,
    ) -> Result<Vec<u8>, String> {
        let n = call(std::ptr::null_mut(), 0);
        if n <= 0 || n > 256 * 1024 * 1024 {
            return Err(format!("{what} refused ({n})"));
        }
        let mut out = vec![0u8; n as usize];
        if call(out.as_mut_ptr(), out.len()) != n {
            return Err(format!("{what} changed size between passes"));
        }
        Ok(out)
    }

    fn inspect(&self, bytes: &[u8]) -> Result<Inspection, String> {
        let mut i = Inspection {
            struct_size: std::mem::size_of::<Inspection>() as u32,
            abi_version: 1,
            ..Default::default()
        };
        let status = unsafe { (self.inspect)(bytes.as_ptr(), bytes.len(), &mut i) };
        if status != 0 {
            return Err(format!("exact BRep inspection failed ({status})"));
        }
        Ok(i)
    }

    /// Closed, valid, exactly `kinds` faces (index, count) and `volume`.
    fn is_closed(&self, bytes: &[u8], kinds: &[(usize, u64)], volume: f64) -> Result<bool, String> {
        let i = self.inspect(bytes)?;
        let mut want = [0u64; 11];
        for (k, n) in kinds {
            want[*k] = *n;
        }
        Ok(i.valid == 1
            && i.airtight == 1
            && i.face_count == want.iter().sum::<u64>()
            && i.kinds == want
            && ((i.volume - volume) / volume).abs() <= 1e-10)
    }

    /// `{kind: native_master, encoding, wrapper_type, data}` with the wrapper that replays.
    fn native_master(&self, bytes: &[u8]) -> Result<Value, String> {
        let data = STANDARD.encode(bytes);
        [
            "TopoDS_Solid",
            "TopoDS_Shell",
            "TopoDS_Compound",
            "TopoDS_CompSolid",
            "TopoDS_Face",
        ]
        .into_iter()
        .map(|w| {
            json!({"kind": "native_master", "encoding": "OCCT BinTools",
                            "wrapper_type": w, "data": data})
        })
        .find(|node| self.replay(node, 0).is_ok())
        .ok_or_else(|| "the exact result has no replayable native_master wrapper".into())
    }

    fn box_master(&self) -> Result<Value, String> {
        let b = self.replay(&json!({"kind": "box", "dx": 1.0, "dy": 1.0, "dz": 1.0}), 0)?;
        self.native_master(&b)
    }
}

const PLANE: usize = 0;
const CYL: usize = 1;
const CONE: usize = 2;

fn cylinder_faces(core: &Core) -> Result<Vec<(Value, Vec<u8>)>, String> {
    let source: Value = serde_json::from_str(CYLINDER).unwrap();
    (1..=3)
        .map(|index| {
            let face = json!({"kind": "face", "index": index, "a": source});
            let bytes = core.replay(&face, 0)?;
            Ok((face, bytes))
        })
        .collect()
}

fn join_semantics(core: &Core) -> Result<Value, String> {
    let faces = cylinder_faces(core)?;
    let mut packed = Vec::new();
    for (_, bytes) in &faces {
        packed.extend_from_slice(&(bytes.len() as u64).to_le_bytes());
        packed.extend_from_slice(bytes);
    }
    let compound = core.two_pass(
        |o, c| unsafe { (core.compound)(packed.as_ptr(), packed.len(), o, c) },
        "compound",
    )?;
    let mut report = Box::new(JoinReport {
        struct_size: std::mem::size_of::<JoinReport>() as u32,
        version: 1,
        status: 0,
        input_count: 0,
        group_count: 0,
        offsets: [0; 257],
        members: [0; 256],
        closed: [0; 256],
    });
    let report_ptr: *mut JoinReport = &mut *report;
    let groups = core.two_pass(
        |o, c| unsafe { (core.join)(compound.as_ptr(), compound.len(), 0.02, o, c, report_ptr) },
        "exact Join",
    )?;
    // One closed group holding every source face, in input order.
    if report.group_count != 1
        || report.offsets[..2] != [0, 3]
        || report.members[..3] != [0, 1, 2]
        || report.closed[0] != 1
    {
        return Err("exact Join lost source membership or closure".into());
    }
    let joined = core.two_pass(
        |o, c| unsafe { (core.part)(groups.as_ptr(), groups.len(), 0, 4, o, c) },
        "Join group",
    )?;
    let kinds = [(PLANE, 2), (CYL, 1)];
    if !core.is_closed(&joined, &kinds, 12.0 * PI)? {
        return Err("exact Join did not close three exact faces".into());
    }
    let operands: Vec<Value> = faces.iter().map(|(r, _)| r.clone()).collect();
    let mut tree = json!({"kind": "join_exact", "version": 1, "operands": operands,
                          "tolerance": 0.02, "result": core.native_master(&joined)?});
    if !core.is_closed(&core.replay(&tree, 0)?, &kinds, 12.0 * PI)? {
        return Err("exact Join recipe semantics differ".into());
    }
    tree["result"] = core.box_master()?;
    if core.replay(&tree, 0).is_ok() {
        return Err("exact Join verifier accepted changed frozen geometry".into());
    }
    Ok(
        json!({"suite": "exact Join startup", "exact_faces": 3, "closed": true,
              "operand_count": operands.len(), "recipe_verified": true}),
    )
}

fn cap_tree(core: &Core, a: &Value) -> Result<(Value, Vec<u8>), String> {
    let source = core.replay(a, 0)?;
    let result = core.replay(
        &json!({"kind": "cap", "a": a, "tolerance": 0.01}),
        REPLAY_FLAG_SUPERVISED,
    )?;
    let tree = json!({"kind": "cap", "version": 1, "a": a, "tolerance": 0.01,
        "source": core.native_master(&source)?, "result": core.native_master(&result)?});
    Ok((tree, result))
}

fn cap_semantics(core: &Core) -> Result<Value, String> {
    let wall = cylinder_faces(core)?
        .into_iter()
        .find(|(_, b)| {
            core.inspect(b)
                .is_ok_and(|i| i.face_count == 1 && i.kinds[CYL] == 1)
        })
        .ok_or("the cylinder has no exact wall face")?
        .0;
    let kinds = [(PLANE, 2), (CYL, 1)];
    let (mut tree, capped) = cap_tree(core, &wall)?;
    if !core.is_closed(&capped, &kinds, 12.0 * PI)? {
        return Err("exact Cap did not close the cylinder exactly".into());
    }
    if !core.is_closed(
        &core.replay(&tree, REPLAY_FLAG_SUPERVISED)?,
        &kinds,
        12.0 * PI,
    )? {
        return Err("exact Cap recipe semantics differ".into());
    }
    tree["result"] = core.box_master()?;
    if core.replay(&tree, REPLAY_FLAG_SUPERVISED).is_ok() {
        return Err("exact Cap verifier accepted changed frozen geometry".into());
    }
    // Shifted elementary seams: the cylinder alone cannot expose periodic rational-U
    // segmentation.
    let loft = json!({"kind": "loft", "style": "Straight", "curves": [
        {"ctype": "circle", "center": [20, 0, 0], "normal": [0, 0, 1], "radius": 5},
        {"ctype": "circle", "center": [20, 0, 6], "normal": [0, 0, 1], "radius": 3}]});
    let (cone_tree, cone) = cap_tree(core, &loft)?;
    let cone_kinds = [(PLANE, 2), (CONE, 1)];
    if !core.is_closed(&cone, &cone_kinds, 98.0 * PI)?
        || !core.is_closed(
            &core.replay(&cone_tree, REPLAY_FLAG_SUPERVISED)?,
            &cone_kinds,
            98.0 * PI,
        )?
    {
        return Err("shifted conical Cap geometry differs".into());
    }
    Ok(
        json!({"suite": "exact Cap startup", "exact_faces": 3, "closed": true,
              "recipe_verified": true, "supervised": true, "shifted_cone": true}),
    )
}

fn packet(args: &[String]) -> Result<Value, String> {
    let [library, root, exports, required] = args else {
        return Err("usage: geometry-probe-child LIBRARY ROOT EXPORTS REQUIRED".into());
    };
    let exports: Vec<String> = serde_json::from_str(exports).map_err(|e| e.to_string())?;
    let required: u64 = required.parse().map_err(|_| "REQUIRED is not an integer")?;
    let lib = unsafe { libloading::Library::new(library) }.map_err(|e| e.to_string())?;
    for name in &exports {
        unsafe { lib.get::<*const ()>(name.as_bytes()) }
            .map_err(|_| format!("missing export {name}"))?;
    }
    let sym = |name: &str| {
        unsafe { lib.get::<*const ()>(name.as_bytes()) }
            .map(|s| *s)
            .map_err(|_| format!("missing export {name}"))
    };
    // SAFETY: each symbol has the signature named in narwhal_geometry_core.h.
    let (abi, caps) = unsafe {
        let abi: unsafe extern "C" fn() -> u32 =
            std::mem::transmute(sym("narwhal_geometry_core_abi_version")?);
        let caps: unsafe extern "C" fn() -> u64 =
            std::mem::transmute(sym("narwhal_geometry_core_capabilities")?);
        (abi(), caps())
    };
    if abi != 4 || caps & required != required {
        return Err(format!("geometry ABI {abi} / capabilities {caps} differ"));
    }
    let mut result = json!({"abi": abi, "capabilities": caps, "exports": exports});
    if !root.is_empty() {
        let core = unsafe {
            Core {
                replay: std::mem::transmute::<*const (), Replay>(sym(
                    "narwhal_geometry_core_recipe_replay_v1",
                )?),
                inspect: std::mem::transmute::<*const (), Inspect>(sym(
                    "narwhal_geometry_core_inspect_brep",
                )?),
                compound: std::mem::transmute::<*const (), Bytes2>(sym(
                    "narwhal_geometry_core_compound_v1",
                )?),
                join: std::mem::transmute::<*const (), JoinMapped>(sym(
                    "narwhal_geometry_core_join_mapped_v1",
                )?),
                part: std::mem::transmute::<*const (), Part>(sym(
                    "narwhal_geometry_core_compound_part_v1",
                )?),
            }
        };
        result["join_semantics"] = join_semantics(&core)?;
        result["cap_semantics"] = cap_semantics(&core)?;
    }
    Ok(result)
}

/// CLI entry: print the packet, or the reason on stderr with exit status 1.
pub fn cli(args: &[String]) -> i32 {
    match packet(args) {
        Ok(p) => {
            println!("{p}");
            0
        }
        Err(e) => {
            eprintln!("geometry probe child: {e}");
            1
        }
    }
}
