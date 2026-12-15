//! `nc_planarsrf_plan`: the activated PlanarSrf (#715) decisions, through the C record
//! the host calls. Expected values are the retired Python `PlanarSrfCmd.execute`
//! messages (MEASURED, research_all_13 #106) and its row handling.
use narwhal_command_core::other_commands::planarsrf_plan::*;
use narwhal_command_core::{ABI_VERSION, CAPACITY, MALFORMED, OK};

const CLOSED: u8 = PLANARSRF_CURVE | PLANARSRF_CLOSED;
const OPEN: u8 = PLANARSRF_CURVE;
const NOT_CURVE: u8 = 0;

#[derive(Debug, PartialEq)]
struct Out {
    status: i32,
    outcome: u32,
    build: Vec<u8>,
    message: String,
    message_len: usize,
}

fn call(phase: u32, rows: &[u8], names: &[&str], built: usize, capacity: usize) -> Out {
    let mut joined = Vec::new();
    for n in names {
        joined.extend_from_slice(n.as_bytes());
        joined.push(0);
    }
    let mut build = vec![0xEEu8; rows.len()];
    let mut message = vec![0u8; capacity];
    let mut r = PlanarSrfPlan {
        version: ABI_VERSION,
        size: std::mem::size_of::<PlanarSrfPlan>() as u32,
        phase,
        outcome: 99,
        rows: rows.as_ptr(),
        count: rows.len(),
        names: joined.as_ptr(),
        names_len: joined.len(),
        built,
        build: build.as_mut_ptr(),
        message: message.as_mut_ptr(),
        message_capacity: capacity,
        message_len: 0,
    };
    let status = unsafe { nc_planarsrf_plan(&mut r) };
    let len = r.message_len.min(capacity);
    Out {
        status,
        outcome: r.outcome,
        build,
        message: String::from_utf8(message[..len].to_vec()).unwrap(),
        message_len: r.message_len,
    }
}

fn plan(rows: &[u8]) -> Out {
    call(PLANARSRF_PLAN, rows, &[], 0, 256)
}

fn result(rows: &[u8], names: &[&str], built: usize) -> Out {
    call(PLANARSRF_RESULT, rows, names, built, 256)
}

#[test]
fn unusable_selections_finish_with_the_python_messages() {
    for rows in [&[][..], &[NOT_CURVE][..], &[NOT_CURVE, NOT_CURVE][..]] {
        let out = plan(rows);
        assert_eq!(
            (out.status, out.outcome, out.message.as_str()),
            (OK, PLANARSRF_DONE, "PlanarSrf: select planar curves"),
            "{rows:?}"
        );
    }
    for rows in [
        &[OPEN][..],
        &[OPEN, NOT_CURVE][..],
        &[NOT_CURVE, OPEN, OPEN][..],
    ] {
        let out = plan(rows);
        assert_eq!(
            (out.status, out.outcome, out.message.as_str()),
            (
                OK,
                PLANARSRF_DONE,
                "No faces were made. Curve must be closed and planar."
            ),
            "{rows:?}"
        );
    }
    // An open-flag-free "closed" bit on a non-curve is not a closed curve.
    assert_eq!(
        plan(&[PLANARSRF_CLOSED]).message,
        "PlanarSrf: select planar curves"
    );
}

#[test]
fn every_curve_goes_to_the_builder_and_non_curves_are_ignored_by_name() {
    // Open curves travel with the closed ones: the builder refuses the batch by name.
    let out = plan(&[NOT_CURVE, CLOSED, OPEN, NOT_CURVE, CLOSED]);
    assert_eq!(
        (out.status, out.outcome, out.message.as_str()),
        (OK, PLANARSRF_BUILD, "")
    );
    assert_eq!(out.build, vec![0, 1, 1, 0, 1]);

    let out = result(&[CLOSED], &["S"], 1);
    assert_eq!(
        (out.status, out.outcome, out.message.as_str()),
        (OK, PLANARSRF_DONE, "")
    );
    let out = result(
        &[CLOSED, NOT_CURVE, CLOSED, NOT_CURVE],
        &["S", "Nope", "H", "B"],
        2,
    );
    assert_eq!(
        (out.status, out.outcome, out.message.as_str()),
        (OK, PLANARSRF_DONE, "Not curves, ignored: Nope, B")
    );
    // Nothing built (the builder made no face): refused by name, never silent.
    let out = result(&[CLOSED], &["S"], 0);
    assert_eq!(out.message, "PlanarSrf: exact service built no surfaces");
}

#[test]
fn capacity_and_malformed_records() {
    let out = call(PLANARSRF_RESULT, &[CLOSED, NOT_CURVE], &["S", "B"], 1, 4);
    assert_eq!(
        (out.status, out.message_len),
        (CAPACITY, "Not curves, ignored: B".len())
    );
    // RESULT needs one name per row; an unknown row flag or phase is refused.
    assert_eq!(result(&[CLOSED, NOT_CURVE], &["S"], 1).status, MALFORMED);
    assert_eq!(plan(&[4]).status, MALFORMED);
    assert_eq!(call(2, &[CLOSED], &[], 0, 256).status, MALFORMED);
    assert_eq!(
        unsafe { nc_planarsrf_plan(std::ptr::null_mut()) },
        MALFORMED
    );
    // Names must end with their NUL terminator.
    let rows = [CLOSED];
    let mut build = [0u8];
    let names = b"S";
    let mut r = PlanarSrfPlan {
        version: ABI_VERSION,
        size: std::mem::size_of::<PlanarSrfPlan>() as u32,
        phase: PLANARSRF_RESULT,
        outcome: 0,
        rows: rows.as_ptr(),
        count: 1,
        names: names.as_ptr(),
        names_len: 1,
        built: 1,
        build: build.as_mut_ptr(),
        message: std::ptr::null_mut(),
        message_capacity: 0,
        message_len: 0,
    };
    assert_eq!(unsafe { nc_planarsrf_plan(&mut r) }, MALFORMED);
    r.size -= 1;
    r.names_len = 0;
    assert_eq!(unsafe { nc_planarsrf_plan(&mut r) }, MALFORMED);
}
