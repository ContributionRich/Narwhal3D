//! `nc_dir_plan`: the `Dir` decisions and messages, through the C export the host calls.
use narwhal_command_core::{other_commands::dir_plan::*, CAPACITY, MALFORMED};

const C: u8 = DIR_CURVE;
const S: u8 = DIR_SURFACE;
const STAY: u8 = 0;
const DONE: u8 = 1;
const FLIP: u8 = 2;
const CHOOSE: u8 = 3;
const PARAM: u8 = 4;

fn raw(phase: u32, flipped: usize, kinds: &[u8], text: &[u8], out: &mut [u8]) -> isize {
    unsafe {
        nc_dir_plan(
            phase,
            flipped,
            kinds.as_ptr(),
            kinds.len(),
            text.as_ptr(),
            text.len(),
            out.as_mut_ptr(),
            out.len(),
        )
    }
}
/// Objects are named `a`, `b`, ...; returns (action, rows, message).
fn plan(phase: u32, flipped: usize, kinds: &[u8], text: &str) -> (u8, Vec<usize>, String) {
    let mut input: String = ('a'..).take(kinds.len()).flat_map(|n| [n, '\0']).collect();
    input.push_str(text);
    let mut out = [0u8; 512];
    let size = raw(phase, flipped, kinds, input.as_bytes(), &mut out);
    let reply = std::str::from_utf8(&out[..usize::try_from(size).unwrap()]).unwrap();
    let (head, message) = reply.split_once('\0').unwrap();
    let rows = head[1..].split(',').filter(|r| !r.is_empty());
    (
        head.as_bytes()[0] - b'0',
        rows.map(|r| r.parse().unwrap()).collect(),
        message.into(),
    )
}
fn says(message: &str) -> (u8, Vec<usize>, String) {
    (STAY, vec![], message.into())
}

#[test]
fn offered_options_follow_the_selection() {
    let offered = |kinds: &[u8]| plan(DIR_OPTIONS, 0, kinds, "").2;
    assert_eq!(offered(&[]), "");
    assert_eq!(offered(&[C]), "Flip");
    assert_eq!(offered(&[S]), "UReverse\nVReverse\nSwapUV\nFlip");
    assert_eq!(offered(&[C, C]), "FlipAll");
    let many = "FlipAll\nNextMode\nMode\nFlipU\nFlipV\nFlipNormal\nSwapUV";
    assert_eq!(offered(&[C, S]), many);
}

#[test]
fn showing_waits_for_a_click_or_ends_when_nothing_is_shown() {
    assert_eq!(
        plan(DIR_SHOWN, 0, &[], ""),
        (DONE, vec![], "Dir: nothing to show a direction on".into())
    );
    assert_eq!(
        plan(DIR_SHOWN, 0, &[C], ""),
        says("Dir: showing the direction of 1 object -- click an object to flip it")
    );
    assert_eq!(
        plan(DIR_SHOWN, 0, &[C, S], ""),
        says("Dir: showing the direction of 2 objects -- click an object to flip it")
    );
}

#[test]
fn options_flip_their_rows_or_refuse_by_name() {
    let option = |kinds: &[u8], name| plan(DIR_OPTION, 0, kinds, name);
    let flips = |rows: &[usize]| (FLIP, rows.to_vec(), String::new());
    assert_eq!(option(&[C], "Flip"), flips(&[0]));
    assert_eq!(
        option(&[C, C], "Flip"),
        says("Dir: Flip applies to a single object -- use FlipAll")
    );
    assert_eq!(option(&[C, S, C], "FlipAll"), flips(&[0, 1, 2]));
    assert_eq!(option(&[S, C, S], "FlipNormal"), flips(&[0, 2]));
    assert_eq!(
        option(&[C, C], "FlipNormal"),
        says("Dir: FlipNormal applies to surfaces -- none are selected")
    );
    for name in ["Mode", "NextMode"] {
        assert_eq!(
            option(&[S], name),
            says(&format!("Dir: {name} is not implemented yet"))
        );
    }
    let param = |rows: &[usize], op: &str| (PARAM, rows.to_vec(), op.to_string());
    assert_eq!(option(&[S], "UReverse"), param(&[0], "UReverse"));
    assert_eq!(option(&[S], "VReverse"), param(&[0], "VReverse"));
    assert_eq!(option(&[S], "SwapUV"), param(&[0], "SwapUV"));
    assert_eq!(option(&[S, C, S], "FlipU"), param(&[0, 2], "UReverse"));
    assert_eq!(option(&[C, S, S], "FlipV"), param(&[1, 2], "VReverse"));
    assert_eq!(option(&[S, C, S], "SwapUV"), param(&[0, 2], "SwapUV"));
    assert_eq!(
        option(&[C], "UReverse"),
        says("Dir: UReverse applies to surfaces -- none are selected")
    );
    assert_eq!(
        option(&[C, C], "FlipV"),
        says("Dir: FlipV applies to surfaces -- none are selected")
    );
    assert_eq!(
        option(&[S, S], "UReverse"),
        says("Dir: UReverse applies to a single surface -- use FlipU")
    );
    assert_eq!(
        option(&[], "FlipAll"),
        says("Dir: select the objects first, then choose FlipAll")
    );
}

#[test]
fn typed_text_is_enter_an_option_or_a_shown_object() {
    let typed = |text| plan(DIR_INPUT, 0, &[C, S], text);
    let ended = |n| plan(DIR_INPUT, n, &[C], "");
    assert_eq!(ended(0), (DONE, vec![], "Dir: 0 objects flipped".into()));
    assert_eq!(ended(1), (DONE, vec![], "Dir: 1 object flipped".into()));
    assert_eq!(ended(2), (DONE, vec![], "Dir: 2 objects flipped".into()));
    assert_eq!(typed("flip"), (CHOOSE, vec![], "Flip".into()));
    assert_eq!(typed("FLIPALL"), (CHOOSE, vec![], "FlipAll".into()));
    assert_eq!(typed("B"), (FLIP, vec![1], String::new()));
    assert_eq!(
        typed("Zed"),
        says("Dir: Zed is not one of the objects showing a direction")
    );
    // An object that happens to carry an option's name does not shadow the option.
    let mut out = [0u8; 64];
    let size = raw(DIR_INPUT, 0, &[C], b"Flip\0flip", &mut out);
    assert_eq!(&out[..size as usize], b"3\0Flip");
}

#[test]
fn malformed_and_short_requests_write_nothing() {
    let mut out = [7u8; 64];
    for (phase, kinds, text) in [
        (9, &[C][..], &b"a\0"[..]),
        (DIR_INPUT, &[C, C], b"a\0"),
        (DIR_INPUT, &[2], b"a\0"),
        (DIR_INPUT, &[C], b"\xff\0"),
        (DIR_OPTION, &[C], b"a\0Explode"),
    ] {
        let size = raw(phase, 0, kinds, text, &mut out);
        assert_eq!(size, -(MALFORMED as isize), "{phase} {kinds:?}");
    }
    let size = raw(DIR_INPUT, 0, &[], b"", &mut out[..5]);
    assert_eq!(size, -(CAPACITY as isize));
    assert_eq!(out, [7; 64]);
}
