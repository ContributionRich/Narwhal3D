//! Independent recipe replays on scoped threads, for opening a document.
//!
//! OCCT is one shared set of libraries per process (the host's bindings link the same
//! binaries), so "each replay has its own shapes" is not enough: a replay may only run
//! beside another when no OCCT operation it reaches writes process-wide state. MEASURED
//! (OCCT 8.0.1 source audit, and a byte comparison of every writable OCCT segment around
//! each replay): the operations in `parallel_safe` write none once `warm_up` has run the
//! lazy initialisers that OCCT does not guard. Fillets, sweeps, lofts, offsets and surface
//! approximation do (`BRepBlend_*`, `FEmTool_*`, `AdvApp2Var` statics), so any tree holding
//! one is DEFERRED: reported as not run, for the caller's ordinary one-at-a-time replay.
//!
//! The result of each item is the exact bytes the single replay returns, stored under the
//! item's own index, so neither thread count nor finishing order can be observed.

use crate::recipe::{self, Refusal};
use crate::recipe_profiles::truthy;
use crate::{
    output_metadata_is_valid, span_metadata_is_valid, ERROR_INVALID_ARGUMENT, ERROR_LIMIT_EXCEEDED,
    ERROR_UNEXPECTED_FAILURE, MAX_BUFFER_BYTES,
};
use serde_json::{Map, Value};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::ptr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

/// The item was not replayed here; replay it on its own.
pub const ERROR_DEFERRED: i64 = -11;
/// One open document's solids; more is a caller error.
pub const MAX_ITEMS: usize = 1 << 20;
pub const MAX_THREADS: usize = 8;
/// A recipe this large is replayed alone, so that a few embedded solids of hundreds of
/// megabytes are never decoded side by side.
pub const MAX_ITEM_BYTES: usize = 32 * 1024 * 1024;
/// OCCT recursion and the 64-level recipe walk get the stack a main thread has.
const STACK_BYTES: usize = 16 * 1024 * 1024;

extern "C" {
    fn narwhal_occt_adapter_replay_warm() -> i32;
}

fn deferred(detail: impl Into<String>) -> Refusal {
    Refusal {
        code: ERROR_DEFERRED,
        detail: detail.into(),
    }
}

/// Whether every operation in the tree is known to write no shared OCCT state. Anything
/// unrecognised, malformed or merely unproven says no and is replayed one at a time.
pub fn parallel_safe(value: &Value, depth: usize) -> bool {
    let Some(tree) = value.as_object() else {
        return false;
    };
    if depth > recipe::MAX_RECIPE_DEPTH || !plain_transform(tree) {
        return false;
    }
    let operand = |key: &str| {
        tree.get(key)
            .is_some_and(|child| parallel_safe(child, depth + 1))
    };
    match tree.get("kind").and_then(Value::as_str) {
        Some(
            "box" | "cone" | "cylinder" | "native_master" | "planar_face" | "sphere" | "torus"
            | "truncated_cone" | "tube",
        ) => true,
        Some("boolean") => operand("a") && operand("b"),
        // Splitting at tangents runs the shape-upgrade tools, which are not audited.
        Some("prism") => !truthy(tree.get("split_at_tangents"), false) && operand("a"),
        // A drafted extrusion is lofted or capped.
        Some("extrusion") => match tree.get("draft") {
            None | Some(Value::Null) | Some(Value::Bool(false)) => true,
            Some(draft) => draft.as_f64() == Some(0.0),
        },
        _ => false,
    }
}

/// No transform, or a similarity. Any other affine map converts the solid to B-splines,
/// which may approximate.
fn plain_transform(tree: &Map<String, Value>) -> bool {
    match tree.get("xform") {
        None | Some(Value::Null) => true,
        Some(Value::Array(items)) if items.is_empty() => true,
        Some(xform) => {
            recipe::parse_matrix(xform).is_ok_and(|matrix| recipe::is_similarity(&matrix, 1e-12))
        }
    }
}

fn replay_one(json: &[u8]) -> Result<Vec<u8>, Refusal> {
    if json.len() > MAX_ITEM_BYTES {
        return Err(deferred("the recipe is too large to replay beside others"));
    }
    let safe = serde_json::from_slice::<Value>(json).is_ok_and(|tree| parallel_safe(&tree, 0));
    if !safe {
        return Err(deferred(
            "the recipe holds an operation that must run on its own",
        ));
    }
    recipe::replay_recipe_beside_others(json)
}

/// One recipe's exact bytes, or why there are none.
type Outcome = Result<Vec<u8>, Refusal>;

/// Replay `items` on up to `threads` threads. `keep_bytes` bounds the results held at once:
/// an item that would finish over it is dropped and deferred, as is everything after it.
pub fn replay_batch(items: &[&[u8]], threads: usize, keep_bytes: usize) -> Vec<Outcome> {
    let warm = unsafe { narwhal_occt_adapter_replay_warm() } == 0;
    let slots: Vec<Mutex<Option<Outcome>>> = items.iter().map(|_| Mutex::new(None)).collect();
    // Longest first (ties by index): a long replay started last would run alone at the end.
    let mut order: Vec<usize> = (0..items.len()).collect();
    order.sort_by_key(|&index| (std::cmp::Reverse(items[index].len()), index));
    let next = AtomicUsize::new(0);
    let held = AtomicUsize::new(0);
    let work = || {
        while let Some(&index) = order.get(next.fetch_add(1, Ordering::Relaxed)) {
            let result = if held.load(Ordering::Relaxed) >= keep_bytes {
                Err(deferred("the batch is holding as much as it may"))
            } else {
                catch_unwind(AssertUnwindSafe(|| replay_one(items[index]))).unwrap_or_else(|_| {
                    Err(Refusal {
                        code: ERROR_UNEXPECTED_FAILURE,
                        detail: "the replay panicked".into(),
                    })
                })
            };
            let result = result.and_then(|bytes| {
                let before = held.fetch_add(bytes.len(), Ordering::Relaxed);
                if before.saturating_add(bytes.len()) > keep_bytes {
                    return Err(deferred("the batch is holding as much as it may"));
                }
                Ok(bytes)
            });
            if let Ok(mut slot) = slots[index].lock() {
                *slot = Some(result);
            }
        }
    };
    let threads = threads.clamp(1, MAX_THREADS).min(items.len());
    if warm {
        std::thread::scope(|scope| {
            for number in 1..threads {
                // A thread the system will not give is work the others do.
                let _ = std::thread::Builder::new()
                    .name(format!("narwhal-replay-{number}"))
                    .stack_size(STACK_BYTES)
                    .spawn_scoped(scope, work);
            }
            work();
        });
    }
    slots
        .into_iter()
        .map(|slot| {
            slot.into_inner()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .unwrap_or_else(|| Err(deferred("the batch did not reach this recipe")))
        })
        .collect()
}

/// Results of one batch, owned by the library until `_free_v1`.
pub struct RecipeReplayBatch(Vec<Outcome>);

unsafe fn batch_impl(
    inputs: *const *const u8,
    lengths: *const usize,
    count: usize,
    threads: u32,
    keep_bytes: usize,
) -> Option<Box<RecipeReplayBatch>> {
    if count == 0 || count > MAX_ITEMS || inputs.is_null() || lengths.is_null() {
        return None;
    }
    let inputs = std::slice::from_raw_parts(inputs, count);
    let lengths = std::slice::from_raw_parts(lengths, count);
    let mut items = Vec::with_capacity(count);
    for (&input, &length) in inputs.iter().zip(lengths) {
        if length == 0 || length > MAX_BUFFER_BYTES || !span_metadata_is_valid(input, length) {
            return None;
        }
        items.push(std::slice::from_raw_parts(input, length));
    }
    // The single replay holds the same lock, so one never runs beside a batch.
    let _alone = recipe::exclusive();
    Some(Box::new(RecipeReplayBatch(replay_batch(
        &items,
        threads as usize,
        keep_bytes,
    ))))
}

/// Replay `count` recipes (UTF-8 JSON) at once. NULL when the arguments are unusable.
///
/// `keep_bytes` bounds the result bytes held. Read each item with `_item_v1`, then release
/// the batch with `_free_v1`. No other OCCT work may run in the process during the call.
///
/// # Safety
///
/// `inputs` and `lengths` must hold `count` entries, each a readable span.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_recipe_replay_batch_v1(
    inputs: *const *const u8,
    lengths: *const usize,
    count: usize,
    threads: u32,
    keep_bytes: usize,
) -> *mut RecipeReplayBatch {
    catch_unwind(AssertUnwindSafe(|| unsafe {
        batch_impl(inputs, lengths, count, threads, keep_bytes)
    }))
    .ok()
    .flatten()
    .map_or(ptr::null_mut(), Box::into_raw)
}

/// Item `index`: its byte count, copied to `output` and released once `capacity` holds it;
/// or its own error, named in `detail` (`ERROR_DEFERRED`: not run, replay it alone).
///
/// # Safety
///
/// `batch` must come from `_batch_v1` and be unreleased; `output` and `detail` must be
/// writable for their capacities when nonzero.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_recipe_replay_batch_item_v1(
    batch: *mut RecipeReplayBatch,
    index: usize,
    output: *mut u8,
    capacity: usize,
    detail: *mut u8,
    detail_capacity: usize,
) -> i64 {
    recipe::write_detail(detail, detail_capacity, "");
    let Some(slot) = (unsafe { batch.as_mut() }).and_then(|batch| batch.0.get_mut(index)) else {
        return ERROR_INVALID_ARGUMENT;
    };
    if capacity > MAX_BUFFER_BYTES {
        return ERROR_LIMIT_EXCEEDED;
    }
    if !output_metadata_is_valid(output, capacity) {
        return ERROR_INVALID_ARGUMENT;
    }
    match slot {
        Err(refusal) => {
            recipe::write_detail(detail, detail_capacity, &refusal.detail);
            refusal.code
        }
        Ok(bytes) => {
            let length = bytes.len();
            if capacity >= length {
                unsafe { ptr::copy_nonoverlapping(bytes.as_ptr(), output, length) };
                *slot = Err(deferred("the result was already taken"));
            }
            length as i64
        }
    }
}

/// Release a batch. NULL is ignored.
///
/// # Safety
///
/// `batch` must come from `_batch_v1` and not have been released.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_recipe_replay_batch_free_v1(
    batch: *mut RecipeReplayBatch,
) {
    if !batch.is_null() {
        drop(unsafe { Box::from_raw(batch) });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::recipe::{replay_recipe, ERROR_RECIPE_REFUSED, NATIVE_KINDS};

    const FILLET: &str =
        r#"{"kind":"fillet","a":{"kind":"box","dx":4,"dy":4,"dz":4},"edges":[1,2,5],"size":0.5}"#;

    fn at(x: f64, y: f64, z: f64) -> String {
        format!("[1,0,0,{x},0,1,0,{y},0,0,1,{z},0,0,0,1]")
    }

    /// A closed cubic B-spline, smooth where its ends meet, without being periodic.
    fn closed_nurbs(size: f64) -> String {
        let poles: Vec<String> = [
            (1.0, 0.0),
            (1.0, 0.6),
            (0.4, 1.1),
            (-0.5, 0.9),
            (-1.1, 0.3),
            (-1.1, -0.3),
            (-0.5, -0.9),
            (0.4, -1.1),
            (1.0, -0.6),
            (1.0, 0.0),
        ]
        .iter()
        .map(|(x, y)| format!("[{},{},0]", x * size, y * size))
        .collect();
        format!(
            r#"{{"ctype":"nurbs","degree":3,"poles":[{}],"weights":[1,1,1,1,1,1,1,1,1,1],"knots":[0,0,0,1,2,3,4,5,6,7,7,7],"periodic":false}}"#,
            poles.join(",")
        )
    }

    fn boolean(op: &str, a: &str, b: &str) -> String {
        format!(r#"{{"kind":"boolean","op":"{op}","a":{a},"b":{b}}}"#)
    }

    /// One recipe per safe kind, then booleans deep enough to overlap each other in time.
    fn recipes() -> Vec<String> {
        let mut out = vec![
            r#"{"kind":"cone","radius":2,"height":5}"#.into(),
            r#"{"kind":"torus","major":5,"minor":1.5}"#.into(),
            r#"{"kind":"tube","outer":4,"inner":3,"height":7}"#.into(),
            format!(
                r#"{{"kind":"extrusion","profile":{},"dir":[0,0,4]}}"#,
                closed_nurbs(6.0)
            ),
            r#"{"kind":"planar_face","loops":[[{"ctype":"polyline","points":[[0,0,0],[9,0,0],[9,9,0],[0,9,0],[0,0,0]]}],[{"ctype":"circle","center":[4,4,0],"normal":[0,0,1],"xaxis":[1,0,0],"radius":2}]]}"#.into(),
        ];
        out.push(format!(
            r#"{{"kind":"prism","a":{},"dir":[0,1,6]}}"#,
            out[4]
        ));
        out.push(cut_closed_nurbs(
            r#"{"kind":"cylinder","radius":1,"height":9}"#,
        ));
        for k in 0..13 {
            let shift = 0.13 * f64::from(k);
            let mut tree = r#"{"kind":"box","dx":20,"dy":20,"dz":6}"#.to_string();
            for (n, tool) in [
                r#""kind":"cylinder","radius":1.5,"height":9"#,
                r#""kind":"sphere","radius":2.5"#,
                r#""kind":"truncated_cone","radius":2,"top":1,"height":8"#,
                r#""kind":"torus","major":3,"minor":1"#,
            ]
            .iter()
            .enumerate()
            {
                let place = at(4.0 + 3.5 * n as f64 + shift, 9.0 - shift, 1.0);
                let op = if n % 2 == 0 { "DIFFERENCE" } else { "UNION" };
                tree = boolean(op, &tree, &format!(r#"{{{tool},"xform":{place}}}"#));
            }
            out.push(tree);
        }
        let solid = replay_recipe(out[7].as_bytes(), 0).unwrap();
        let data = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, solid);
        out.push(format!(r#"{{"kind":"native_master","data":"{data}"}}"#));
        out
    }

    /// An extruded closed spline with `tool` cut away.
    fn cut_closed_nurbs(tool: &str) -> String {
        let wall = format!(
            r#"{{"kind":"extrusion","profile":{},"dir":[0,0,4]}}"#,
            closed_nurbs(6.0)
        );
        boolean("DIFFERENCE", &wall, tool)
    }

    /// Cut through opposite the seam, the wall is two faces that meet smoothly at the seam,
    /// which is where the merge may approximate the surface.
    fn slotted() -> String {
        cut_closed_nurbs(&format!(
            r#"{{"kind":"box","dx":8,"dy":1,"dz":9,"xform":{}}}"#,
            at(-9.0, -0.5, -1.0)
        ))
    }

    fn bytes(items: &[String]) -> Vec<&[u8]> {
        items.iter().map(String::as_bytes).collect()
    }

    fn code(json: &str) -> i64 {
        match &replay_batch(&[json.as_bytes()], 1, usize::MAX)[0] {
            Ok(bytes) => bytes.len() as i64,
            Err(refusal) => refusal.code,
        }
    }

    #[test]
    fn a_batch_returns_the_single_replays_bytes_at_any_thread_count() {
        let items = recipes();
        let single: Vec<_> = items
            .iter()
            .map(|json| replay_recipe(json.as_bytes(), 0))
            .collect();
        assert!(single.iter().all(Result::is_ok), "{single:?}");
        for round in 0..12 {
            for threads in [1, 2, 4, 8] {
                let batch = replay_batch(&bytes(&items), threads, usize::MAX);
                for (index, (one, other)) in single.iter().zip(&batch).enumerate() {
                    assert!(
                        one == other,
                        "item {index}, {threads} threads, round {round}"
                    );
                }
            }
        }
    }

    #[test]
    fn only_the_audited_kinds_run_beside_others() {
        let safe: Vec<&str> = NATIVE_KINDS
            .iter()
            .copied()
            .filter(|kind| {
                let leaf = serde_json::json!({"kind": "box"});
                let tree = serde_json::json!({"kind": kind, "a": leaf, "b": leaf});
                parallel_safe(&tree, 0)
            })
            .collect();
        assert_eq!(
            safe,
            [
                "boolean",
                "box",
                "cone",
                "cylinder",
                "extrusion",
                "native_master",
                "planar_face",
                "prism",
                "sphere",
                "torus",
                "truncated_cone",
                "tube"
            ]
        );
        assert_eq!(code(FILLET), ERROR_DEFERRED);
        assert!(replay_recipe(FILLET.as_bytes(), 0).is_ok());
        let cube = r#"{"kind":"box","dx":4,"dy":4,"dz":4}"#;
        for nested in [
            boolean("UNION", FILLET, cube),
            boolean("UNION", cube, FILLET),
        ] {
            assert_eq!(code(&nested), ERROR_DEFERRED);
        }
        let polygon = r#"{"ctype":"polyline","points":[[0,0,0],[4,0,0],[0,4,0],[0,0,0]]}"#;
        let face = format!(r#"{{"kind":"planar_face","loops":[[{polygon}]]}}"#);
        for (json, runs) in [
            (
                format!(r#"{{"kind":"prism","a":{face},"dir":[0,0,3]}}"#),
                true,
            ),
            (
                format!(r#"{{"kind":"prism","a":{face},"dir":[0,0,3],"split_at_tangents":true}}"#),
                false,
            ),
            (
                format!(r#"{{"kind":"extrusion","profile":{polygon},"dir":[0,0,3],"draft":0.0}}"#),
                true,
            ),
            (
                format!(r#"{{"kind":"extrusion","profile":{polygon},"dir":[0,0,3],"draft":2.0}}"#),
                false,
            ),
            (
                r#"{"kind":"sphere","radius":2,"xform":[2,0,0,1,0,2,0,0,0,0,2,0,0,0,0,1]}"#.into(),
                true,
            ),
            (
                r#"{"kind":"sphere","radius":2,"xform":[2,0,0,1,0,1,0,0,0,0,1,0,0,0,0,1]}"#.into(),
                false,
            ),
        ] {
            let got = code(&json);
            assert_eq!(got != ERROR_DEFERRED, runs, "{json}: {got}");
            assert!(!runs || got > 0, "{json}: {got}");
        }
    }

    #[test]
    fn a_merge_that_may_approximate_waits_for_its_own_turn() {
        let slotted = slotted();
        assert_eq!(code(&slotted), ERROR_DEFERRED);
        assert!(replay_recipe(slotted.as_bytes(), 0).is_ok());
        // A hole leaves the wall one face, with nothing to merge it with.
        let drilled = cut_closed_nurbs(r#"{"kind":"cylinder","radius":1,"height":9}"#);
        assert_eq!(
            replay_batch(&[drilled.as_bytes()], 1, usize::MAX)[0],
            replay_recipe(drilled.as_bytes(), 0)
        );
        // Without the merge there is nothing to approximate.
        let raw = slotted.replacen("\"op\"", "\"merge_coplanar\":false,\"op\"", 1);
        assert_eq!(
            replay_batch(&[raw.as_bytes()], 1, usize::MAX)[0],
            replay_recipe(raw.as_bytes(), 0)
        );
    }

    #[test]
    fn an_error_stays_with_its_own_recipe() {
        let mut items = recipes();
        let apart = boolean(
            "INTERSECTION",
            r#"{"kind":"box","dx":1,"dy":1,"dz":1}"#,
            &format!(
                r#"{{"kind":"sphere","radius":1,"xform":{}}}"#,
                at(50.0, 0.0, 0.0)
            ),
        );
        items[2] = r#"{"kind":"cone","radius":2}"#.into();
        items[9] = apart;
        items[13] = "not json".into();
        let batch = replay_batch(&bytes(&items), 4, usize::MAX);
        for (index, result) in batch.iter().enumerate() {
            let one = replay_recipe(items[index].as_bytes(), 0);
            match index {
                2 | 9 => assert!(*result == one && one.is_err(), "{index}: {result:?}"),
                13 => assert_eq!(result.as_ref().unwrap_err().code, ERROR_DEFERRED),
                _ => assert!(*result == one && one.is_ok(), "{index}"),
            }
        }
        assert_eq!(batch[2].as_ref().unwrap_err().code, ERROR_RECIPE_REFUSED);
        assert!(batch[2].as_ref().unwrap_err().detail.contains("cone"));
        assert!(batch[9].as_ref().unwrap_err().detail.contains("overlap"));
    }

    #[test]
    fn held_results_stay_within_the_limit() {
        let items = recipes();
        let all = replay_batch(&bytes(&items), 4, usize::MAX);
        let size = |batch: &[Result<Vec<u8>, Refusal>]| -> usize {
            batch.iter().flatten().map(Vec::len).sum()
        };
        let limit = size(&all) / 3;
        for threads in [1, 4] {
            let some = replay_batch(&bytes(&items), threads, limit);
            assert!(size(&some) <= limit && size(&some) > 0);
            for (one, other) in all.iter().zip(&some) {
                match other {
                    Ok(_) => assert_eq!(one, other),
                    Err(refusal) => assert_eq!(refusal.code, ERROR_DEFERRED),
                }
            }
        }
        let huge = format!("{}{}", " ".repeat(MAX_ITEM_BYTES), items[0]);
        assert_eq!(code(&huge), ERROR_DEFERRED);
    }

    #[test]
    fn the_c_interface_hands_each_result_over_once() {
        let items = recipes();
        let inputs: Vec<*const u8> = items.iter().map(|json| json.as_ptr()).collect();
        let lengths: Vec<usize> = items.iter().map(String::len).collect();
        unsafe {
            let batch = narwhal_geometry_core_recipe_replay_batch_v1(
                inputs.as_ptr(),
                lengths.as_ptr(),
                items.len(),
                4,
                usize::MAX,
            );
            assert!(!batch.is_null());
            let mut detail = [0u8; 256];
            let mut item = |index: usize, out: &mut [u8]| {
                narwhal_geometry_core_recipe_replay_batch_item_v1(
                    batch,
                    index,
                    if out.is_empty() {
                        ptr::null_mut()
                    } else {
                        out.as_mut_ptr()
                    },
                    out.len(),
                    detail.as_mut_ptr(),
                    detail.len(),
                )
            };
            for (index, json) in items.iter().enumerate() {
                let length = item(index, &mut []);
                let mut short = vec![7u8; length as usize - 1];
                assert_eq!(item(index, &mut short), length);
                assert!(short.iter().all(|&byte| byte == 7));
                let mut out = vec![0u8; length as usize];
                assert_eq!(item(index, &mut out), length);
                assert_eq!(out, replay_recipe(json.as_bytes(), 0).unwrap());
                assert_eq!(item(index, &mut out), ERROR_DEFERRED);
            }
            assert_eq!(item(items.len(), &mut []), ERROR_INVALID_ARGUMENT);
            narwhal_geometry_core_recipe_replay_batch_free_v1(batch);
            narwhal_geometry_core_recipe_replay_batch_free_v1(ptr::null_mut());
            let none = narwhal_geometry_core_recipe_replay_batch_v1;
            assert!(none(ptr::null(), lengths.as_ptr(), 1, 4, 1).is_null());
            assert!(none(inputs.as_ptr(), ptr::null(), 1, 4, 1).is_null());
            assert!(none(inputs.as_ptr(), lengths.as_ptr(), 0, 4, 1).is_null());
            assert!(none([ptr::null()].as_ptr(), [4].as_ptr(), 1, 4, 1).is_null());
            assert!(none(inputs.as_ptr(), [0].as_ptr(), 1, 4, 1).is_null());
        }
    }

    /// The claim everything here rests on, checked against the real libraries: with every
    /// writable OCCT page made read-only, the safe operations still run. The same protection
    /// stops a replay that has first-use initialisation left to do, so it does see writes.
    #[cfg(all(target_os = "linux", target_pointer_width = "64"))]
    mod shared_state {
        use super::*;
        use std::process::Command;

        use std::ffi::{c_char, c_void, CStr};
        use std::ops::Range;
        use std::os::unix::process::ExitStatusExt;
        use std::process::Output;

        // Linux ELF64 ABI; only the prefix of dl_phdr_info is needed here.
        #[repr(C)]
        struct ProgramHeader {
            kind: u32,
            flags: u32,
            offset: u64,
            vaddr: u64,
            paddr: u64,
            filesz: u64,
            memsz: u64,
            align: u64,
        }

        #[repr(C)]
        struct LoaderInfo {
            base: usize,
            name: *const c_char,
            headers: *const ProgramHeader,
            count: u16,
        }

        extern "C" {
            fn dl_iterate_phdr(
                visit: unsafe extern "C" fn(*const LoaderInfo, usize, *mut c_void) -> i32,
                data: *mut c_void,
            ) -> i32;
            fn getpagesize() -> i32;
            fn mprotect(address: *mut c_void, length: usize, protection: i32) -> i32;
            fn _exit(status: i32) -> !;
        }

        unsafe extern "C" fn collect_writable_loads(
            info: *const LoaderInfo,
            _: usize,
            data: *mut c_void,
        ) -> i32 {
            let info = &*info;
            let name = CStr::from_ptr(info.name).to_bytes();
            let file = name.rsplit(|&byte| byte == b'/').next().unwrap_or(name);
            if file.starts_with(b"libTK") && !file.starts_with(b"libTKernel") {
                let loads = &mut *data.cast::<Vec<Range<usize>>>();
                for header in std::slice::from_raw_parts(info.headers, usize::from(info.count)) {
                    // PT_LOAD with PF_W; p_memsz includes the anonymous zero-filled tail.
                    if header.kind == 1 && header.flags & 2 != 0 && header.memsz != 0 {
                        let start = info.base + header.vaddr as usize;
                        loads.push(start..start + header.memsz as usize);
                    }
                }
            }
            0
        }

        fn writable_mappings() -> impl Iterator<Item = Range<usize>> {
            let maps = std::fs::read_to_string("/proc/self/maps").unwrap();
            maps.lines()
                .filter_map(|line| {
                    let mut fields = line.split_whitespace();
                    let addresses = fields.next().unwrap();
                    if !fields.next().unwrap().starts_with("rw") {
                        return None;
                    }
                    let (from, to) = addresses.split_once('-').unwrap();
                    Some(
                        usize::from_str_radix(from, 16).unwrap()
                            ..usize::from_str_radix(to, 16).unwrap(),
                    )
                })
                .collect::<Vec<_>>()
                .into_iter()
        }

        fn writable_occt_pages(loads: &[Range<usize>]) -> Vec<Range<usize>> {
            writable_mappings()
                .flat_map(|mapping| {
                    loads.iter().filter_map(move |load| {
                        let start = mapping.start.max(load.start);
                        let end = mapping.end.min(load.end);
                        (start < end).then_some(start..end)
                    })
                })
                .collect()
        }

        /// Use the loader's segment bounds: an adjacent anonymous mapping need not belong
        /// to OCCT, and a zero-filled tail can share a mapping with unrelated pages.
        /// Exclude TKernel: its traced write is the lock around its own message table.
        fn protect_occt() {
            let mut loads = Vec::<Range<usize>>::new();
            let page = unsafe { getpagesize() } as usize;
            assert!(page.is_power_of_two());
            assert_eq!(
                unsafe {
                    dl_iterate_phdr(collect_writable_loads, (&mut loads as *mut Vec<_>).cast())
                },
                0
            );
            for load in &mut loads {
                load.start &= !(page - 1);
                load.end = load.end.next_multiple_of(page);
            }
            let writable = writable_occt_pages(&loads);
            assert!(!writable.is_empty(), "no writable OCCT pages to protect");
            for range in writable {
                assert_eq!(
                    unsafe { mprotect(range.start as *mut _, range.len(), 1) },
                    0
                );
            }
            assert!(
                writable_occt_pages(&loads).is_empty(),
                "OCCT pages remained writable"
            );
        }

        /// Runs alone in a child process (see below), never in the ordinary test pass.
        #[test]
        #[ignore = "started by the test below in its own process"]
        fn child() {
            let items = [r#"{"kind":"tube","outer":4,"inner":3,"height":7}"#.to_string()];
            let items = match std::env::var("NARWHAL_REPLAY_SHARED_STATE").as_deref() {
                Ok("settled") => recipes(),
                Ok("unsettled") => items.to_vec(),
                _ => return,
            };
            if items.len() > 1 {
                // Once, so that guarded first-use initialisation is behind us.
                for json in &items {
                    replay_recipe(json.as_bytes(), 0).unwrap();
                }
            }
            protect_occt();
            println!("protected");
            for json in &items {
                replay_recipe(json.as_bytes(), 0).unwrap();
            }
            println!("finished");
            // The libraries' own exit handlers do write.
            unsafe { _exit(0) };
        }

        fn run(case: &str) -> Output {
            Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "--ignored", "--nocapture", "--test-threads=1"])
                .arg("recipe_batch::tests::shared_state::child")
                .env("NARWHAL_REPLAY_SHARED_STATE", case)
                .output()
                .unwrap()
        }

        #[test]
        fn safe_operations_write_no_occt_global() {
            let settled = run("settled");
            let text = String::from_utf8_lossy(&settled.stdout);
            assert!(
                settled.status.success() && text.contains("finished"),
                "{settled:?}"
            );
            let unsettled = run("unsettled");
            let text = String::from_utf8_lossy(&unsettled.stdout);
            assert!(text.contains("protected"), "{unsettled:?}");
            assert_eq!(unsettled.status.signal(), Some(11), "{unsettled:?}");
            assert!(!text.contains("finished"), "{unsettled:?}");
        }
    }
}
