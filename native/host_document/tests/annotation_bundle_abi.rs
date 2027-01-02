// SPDX-License-Identifier: GPL-3.0-or-later
//! The C interface of annotation bundles (#669): what a request may be, what is left alone
//! when one is refused, and how tokens live and end.
use narwhal_host_document::annotation_bundle::{Bundle, Status};
use narwhal_host_document::annotation_bundle_abi::*;
use narwhal_host_document::testing;
use std::sync::Mutex;

/// The tokens are one store for the process, and some tests fill it.
static ONE: Mutex<()> = Mutex::new(());

fn object(tag: u8) -> [u8; 16] {
    let mut out = [0; 16];
    (out[0], out[1], out[14], out[15]) = (0x69, 0x06, 0xA0, tag);
    out
}
fn model(name: &str, which: i32) -> Vec<u8> {
    let path =
        std::env::temp_dir().join(format!("nhd-bundle-abi-{}-{name}.3dm", std::process::id()));
    testing::write_bundle_fixture(&path, which).unwrap();
    let bytes = std::fs::read(&path).unwrap();
    std::fs::remove_file(&path).unwrap();
    bytes
}

const UNTOUCHED: u64 = 0xABCD_EF01_2345_6789;
struct Out {
    token: u64,
    words: [u8; 256],
    length: u64,
    id: [u8; 16],
}
impl Out {
    fn new() -> Self {
        Self {
            token: UNTOUCHED,
            words: [0xEE; 256],
            length: UNTOUCHED,
            id: [0xEE; 16],
        }
    }
    fn is_untouched(&self) -> bool {
        self.token == UNTOUCHED
            && self.words == [0xEE; 256]
            && self.length == UNTOUCHED
            && self.id == [0xEE; 16]
    }
}
fn empty(out: &mut Out) -> AnnotationBundleRequestV1 {
    AnnotationBundleRequestV1 {
        abi_version: 1,
        record_size: std::mem::size_of::<AnnotationBundleRequestV1>() as u32,
        flags: 0,
        reserved: 0,
        model: std::ptr::null(),
        model_len: 0,
        ids: std::ptr::null(),
        id_count: 0,
        id_byte_len: 0,
        bundle_token: 0,
        bundle: std::ptr::null(),
        bundle_len: 0,
        error_out: out.words.as_mut_ptr(),
        error_capacity: 256,
        error_len: &mut out.length,
        offending_id: out.id.as_mut_ptr(),
    }
}
fn extracting(out: &mut Out, model: &[u8], ids: &[[u8; 16]]) -> AnnotationBundleRequestV1 {
    AnnotationBundleRequestV1 {
        model: model.as_ptr(),
        model_len: model.len() as u64,
        ids: ids.as_ptr().cast(),
        id_count: ids.len() as u64,
        id_byte_len: 16 * ids.len() as u64,
        ..empty(out)
    }
}
fn extract(r: &AnnotationBundleRequestV1, out: &mut Out) -> i32 {
    unsafe { narwhal_annotation_bundle_extract_v1(r, &mut out.token) }
}
fn replace(r: &AnnotationBundleRequestV1, out: &mut Out) -> i32 {
    unsafe { narwhal_annotation_bundle_replace_v1(r, &mut out.token) }
}
fn read(token: u64) -> Vec<u8> {
    let n = unsafe { narwhal_annotation_bundle_read_v1(token, std::ptr::null_mut(), 0) };
    assert!(n > 0, "{n}");
    let mut bytes = vec![0; n as usize];
    let m = unsafe { narwhal_annotation_bundle_read_v1(token, bytes.as_mut_ptr(), n as u64) };
    assert_eq!(m, n);
    bytes
}
fn length(token: u64) -> i64 {
    unsafe { narwhal_annotation_bundle_read_v1(token, std::ptr::null_mut(), 0) }
}
fn lease(token: u64, out: &mut u64) -> i32 {
    unsafe { narwhal_annotation_bundle_lease_acquire_v1(token, out) }
}
fn release(token: u64) -> i32 {
    narwhal_annotation_bundle_release_v1(token)
}
/// A live bundle of A.
fn a_bundle(source: &[u8]) -> u64 {
    let mut out = Out::new();
    let r = extracting(&mut out, source, &[object(1)]);
    assert_eq!(extract(&r, &mut out), OK);
    assert!(out.token != 0 && out.token != UNTOUCHED);
    out.token
}

#[test]
fn a_bundle_goes_from_one_model_to_another_by_token_and_by_bytes() {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    assert_eq!(narwhal_annotation_bundle_abi(), 1);
    let (source, target) = (model("source", 0), model("target", 2));
    let token = a_bundle(&source);
    let bytes = read(token);
    assert_eq!(&bytes[..8], b"NHANNBN1");
    assert!(Bundle::decode(&bytes).unwrap().annotations[0].overridden);

    for by_token in [true, false] {
        let mut out = Out::new();
        let mut r = empty(&mut out);
        if by_token {
            r.bundle_token = token;
        } else {
            (r.bundle, r.bundle_len) = (bytes.as_ptr(), bytes.len() as u64);
        }
        assert_eq!(unsafe { narwhal_annotation_bundle_validate_v1(&r) }, OK);
        (r.model, r.model_len) = (target.as_ptr(), target.len() as u64);
        assert_eq!(replace(&r, &mut out), OK);
        let path = std::env::temp_dir().join(format!("nhd-bundle-abi-{}.3dm", std::process::id()));
        std::fs::write(&path, read(out.token)).unwrap();
        let words = testing::bundle_in_words(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        assert!(
            words.contains(
                "object 1 on Target: 'alpha' style d0/1 height 7 overridden 1 k v note on A\n"
            ),
            "{words}"
        );
        // a model is no bundle
        let mut wrong = Out::new();
        let mut r = empty(&mut wrong);
        (r.model, r.model_len) = (target.as_ptr(), target.len() as u64);
        r.bundle_token = out.token;
        assert_eq!(replace(&r, &mut wrong), Status::Invalid as i32);
        assert_eq!(wrong.token, UNTOUCHED);
        assert_eq!(release(out.token), OK);
    }
    assert_eq!(release(token), OK);
}

#[test]
fn a_malformed_request_is_refused_and_nothing_is_written() {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let source = model("malformed", 0);
    let ids = [object(1)];
    type Change = fn(&mut AnnotationBundleRequestV1);
    let (invalid, limit) = (Status::Invalid as i32, Status::Limit as i32);
    let cases: [(&str, i32, Change); 15] = [
        ("version 0", invalid, |r| r.abi_version = 0),
        ("version 2", invalid, |r| r.abi_version = 2),
        ("a shorter record", invalid, |r| r.record_size -= 8),
        ("a longer record", invalid, |r| r.record_size += 8),
        ("a flag", invalid, |r| r.flags = 1),
        ("the reserved field", invalid, |r| r.reserved = 1),
        ("no model but a length", invalid, |r| {
            r.model = std::ptr::null()
        }),
        ("a model without a length", invalid, |r| r.model_len = 0),
        ("ids that do not fill their bytes", invalid, |r| {
            r.id_byte_len = 15
        }),
        ("a count that overflows", invalid, |r| {
            (r.id_count, r.id_byte_len) = (1 << 60, 0)
        }),
        ("too many ids", limit, |r| {
            (r.id_count, r.id_byte_len) = (65_537, 65_537 * 16)
        }),
        ("too large a model", limit, |r| {
            r.model_len = (512 << 20) + 1
        }),
        ("too large a bundle", limit, |r| {
            (r.bundle, r.bundle_len) = (r.model, (256 << 20) + 1)
        }),
        ("a message in the model", invalid, |r| {
            r.error_out = r.model.cast_mut()
        }),
        ("the id in the message", invalid, |r| {
            r.offending_id = r.error_out.wrapping_add(250)
        }),
    ];
    for (what, status, change) in cases {
        let mut out = Out::new();
        let mut r = extracting(&mut out, &source, &ids);
        change(&mut r);
        let copy = source.clone();
        assert_eq!(extract(&r, &mut out), status, "{what}");
        assert!(out.is_untouched() && source == copy, "{what}");
    }
    let mut out = Out::new();
    let r = extracting(&mut out, &source, &ids);
    unsafe {
        let none = std::ptr::null_mut();
        assert_eq!(narwhal_annotation_bundle_extract_v1(&r, none), invalid);
        let null = std::ptr::null();
        let token: *mut u64 = &mut out.token;
        assert_eq!(narwhal_annotation_bundle_extract_v1(null, token), invalid);
        // not where a u64 may be, and inside the message
        let mut room = [0xEE_u8; 24];
        let at = (room.as_mut_ptr() as usize).next_multiple_of(8) + 1;
        let odd = at as *mut u64;
        assert_eq!(narwhal_annotation_bundle_extract_v1(&r, odd), invalid);
        assert_eq!(room, [0xEE; 24]);
        let inside = (out.words.as_mut_ptr() as usize).next_multiple_of(8) as *mut u64;
        assert_eq!(narwhal_annotation_bundle_extract_v1(&r, inside), invalid);
    }
    assert!(out.is_untouched());
}

#[test]
fn a_refusal_names_the_annotation_and_gives_its_words_only_whole() {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let source = model("refusal", 0);
    let mut out = Out::new();
    let r = extracting(&mut out, &source, &[object(1), object(50)]);
    assert_eq!(extract(&r, &mut out), Status::NotFound as i32);
    assert_eq!((out.token, out.id), (UNTOUCHED, object(50)));
    let n = out.length as usize;
    let words = std::str::from_utf8(&out.words[..n]).unwrap();
    assert!(
        words.contains("00000669-0000-0000-0000-00000000a032"),
        "{words}"
    );
    assert_eq!(out.words[n], 0xEE);

    let mut short = Out::new();
    let ids = [object(50)];
    let mut r = extracting(&mut short, &source, &ids);
    r.error_capacity = n as u64 - 1;
    assert_eq!(extract(&r, &mut short), Status::NotFound as i32);
    assert_eq!(short.length as usize, n);
    assert_eq!(short.words, [0xEE; 256]);

    // all places for the reasons may be left out
    let mut quiet = Out::new();
    let mut r = extracting(&mut quiet, &source, &ids);
    (r.error_out, r.error_capacity) = (std::ptr::null_mut(), 0);
    (r.error_len, r.offending_id) = (std::ptr::null_mut(), std::ptr::null_mut());
    assert_eq!(extract(&r, &mut quiet), Status::NotFound as i32);
    assert!(quiet.is_untouched());

    // the fields of another call
    let mut out = Out::new();
    let mut r = extracting(&mut out, &source, &ids);
    r.bundle_token = 1;
    assert_eq!(extract(&r, &mut out), Status::Invalid as i32);
    let r = extracting(&mut out, &source, &ids);
    assert_eq!(replace(&r, &mut out), Status::Invalid as i32);
    let checked = unsafe { narwhal_annotation_bundle_validate_v1(&r) };
    assert_eq!(checked, Status::Invalid as i32);
    // neither a bundle nor a token, and both
    let r = empty(&mut out);
    let checked = unsafe { narwhal_annotation_bundle_validate_v1(&r) };
    assert_eq!(checked, Status::Invalid as i32);
    assert_eq!(out.token, UNTOUCHED);
}

#[test]
fn a_short_buffer_is_left_as_it_was() {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let token = a_bundle(&model("buffer", 0));
    let n = length(token);
    let mut buffer = vec![0xEE; n as usize + 8];
    let p = buffer.as_mut_ptr();
    unsafe {
        let short = narwhal_annotation_bundle_read_v1(token, p, n as u64 - 1);
        assert_eq!(short, n);
        assert!(buffer.iter().all(|b| *b == 0xEE));
        assert_eq!(narwhal_annotation_bundle_read_v1(token, p, n as u64 + 8), n);
        assert_eq!(buffer[n as usize..], [0xEE; 8]);
        let invalid = -i64::from(Status::Invalid as i32);
        let null = std::ptr::null_mut();
        assert_eq!(
            narwhal_annotation_bundle_read_v1(token, null, n as u64),
            invalid
        );
    }
    assert_eq!(release(token), OK);
}

#[test]
fn a_released_token_is_absent_and_then_stale() {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let source = model("stale", 0);
    let first = a_bundle(&source);
    assert_eq!(release(first), OK);
    let absent = Status::Absent as i32;
    assert_eq!(release(first), absent);
    assert_eq!(length(first), -i64::from(absent));
    for token in [0, 7, 1 << 32, UNTOUCHED] {
        assert_eq!(release(token), absent, "{token}");
    }
    let second = a_bundle(&source);
    assert_ne!(first, second);
    assert_eq!(
        first & 0xFFFF_FFFF,
        second & 0xFFFF_FFFF,
        "the place is used again"
    );
    let stale = Status::Stale as i32;
    assert_eq!(release(first), stale);
    assert_eq!(length(first), -i64::from(stale));
    assert_eq!(narwhal_annotation_bundle_cancel_v1(first), stale);
    assert!(length(second) > 0);
    assert_eq!(release(second), OK);
}

#[test]
fn a_lease_keeps_a_closing_token_until_it_is_given_back() {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let token = a_bundle(&model("lease", 0));
    let (mut a, mut b) = (UNTOUCHED, UNTOUCHED);
    assert_eq!((lease(token, &mut a), lease(token, &mut b)), (OK, OK));
    assert_ne!(a, b);
    let busy = Status::Busy as i32;
    assert_eq!(release(token), busy);
    // closed at once for everything new
    let closed = Status::Closed as i32;
    let mut late = UNTOUCHED;
    assert_eq!(lease(token, &mut late), closed);
    assert_eq!(late, UNTOUCHED);
    assert_eq!(length(token), -i64::from(closed));
    assert_eq!(narwhal_annotation_bundle_cancel_v1(token), closed);
    assert_eq!(narwhal_annotation_bundle_lease_release_v1(a), OK);
    assert_eq!(release(token), busy);
    let absent = Status::Absent as i32;
    assert_eq!(narwhal_annotation_bundle_lease_release_v1(a), absent);
    assert_eq!(release(token), busy, "a lease counts once");
    assert_eq!(narwhal_annotation_bundle_lease_release_v1(b), OK);
    assert_eq!(release(token), OK);
}

#[test]
fn a_cancelled_token_takes_no_new_use_but_is_still_released() {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let source = model("cancel", 0);
    let token = a_bundle(&source);
    assert_eq!(narwhal_annotation_bundle_cancel_v1(token), OK);
    assert_eq!(narwhal_annotation_bundle_cancel_v1(token), OK);
    let cancelled = Status::Cancelled as i32;
    assert_eq!(length(token), -i64::from(cancelled));
    let mut out = Out::new();
    assert_eq!(lease(token, &mut out.token), cancelled);
    let mut r = empty(&mut out);
    r.bundle_token = token;
    (r.model, r.model_len) = (source.as_ptr(), source.len() as u64);
    assert_eq!(replace(&r, &mut out), cancelled);
    assert_eq!(out.token, UNTOUCHED);
    assert_eq!(release(token), OK);
}

/// A replace that is under way when its bundle is cancelled or closed gives no result, and
/// the token is not freed under it.
#[test]
fn giving_up_a_bundle_ends_a_replace_that_uses_it() {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let source = model("pending", 0);
    for close in [false, true] {
        let token = a_bundle(&source);
        // openNURBS is held here, so the replace starts and then waits for it
        let (code, out) = testing::while_opennurbs_waits(
            || {
                let mut out = Out::new();
                let mut r = empty(&mut out);
                r.bundle_token = token;
                (r.model, r.model_len) = (source.as_ptr(), source.len() as u64);
                (replace(&r, &mut out), out.token)
            },
            || {
                // the replace holds its bundle and waits for openNURBS
                if close {
                    assert_eq!(release(token), Status::Busy as i32);
                } else {
                    assert_eq!(narwhal_annotation_bundle_cancel_v1(token), OK);
                }
            },
        );
        let want = if close {
            Status::Closed
        } else {
            Status::Cancelled
        };
        assert_eq!((code, out), (want as i32, UNTOUCHED));
        assert_eq!(release(token), OK);
    }
}

#[test]
fn live_tokens_are_bounded() {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let source = model("many", 0);
    let mut tokens: Vec<u64> = (0..MAX_TOKENS).map(|_| a_bundle(&source)).collect();
    let mut out = Out::new();
    let r = extracting(&mut out, &source, &[object(1)]);
    assert_eq!(extract(&r, &mut out), Status::Limit as i32);
    assert_eq!(out.token, UNTOUCHED);
    assert_eq!(release(tokens.pop().unwrap()), OK);
    tokens.push(a_bundle(&source));
    for token in tokens {
        assert_eq!(release(token), OK);
    }
}

/// The header says what the code does: the record's size and places, and every status.
#[test]
fn the_header_agrees_with_the_code() {
    let header = include_str!("../include/narwhal_annotation_bundle.h");
    let value = |name: &str| -> i32 {
        let line = (header.lines())
            .find(|l| l.starts_with(&format!("#define NARWHAL_ANNOTATION_BUNDLE_{name} ")))
            .unwrap_or_else(|| panic!("{name}"));
        line.split_whitespace().nth(2).unwrap().parse().unwrap()
    };
    use Status::*;
    for (name, status) in [
        ("ABSENT", Absent),
        ("STALE", Stale),
        ("INVALID", Invalid),
        ("LIMIT", Limit),
        ("MISSING_STYLE", MissingStyle),
        ("CONFLICT", Conflict),
        ("CORRUPT", Corrupt),
        ("BUSY", Busy),
        ("CLOSED", Closed),
        ("CANCELLED", Cancelled),
        ("PANIC", Panic),
        ("POISONED", Poisoned),
        ("NOT_FOUND", NotFound),
        ("UNSUPPORTED", Unsupported),
        ("UNAVAILABLE", Unavailable),
    ] {
        assert_eq!(value(name), status as i32, "{name}");
    }
    assert_eq!(value("OK"), OK);
    // a C compiler's view of the same record
    let dir = std::env::temp_dir().join(format!("nhd-bundle-c-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("narwhal_annotation_bundle.h"), header).unwrap();
    let source = dir.join("size.c");
    std::fs::write(
        &source,
        format!(
            "#include \"narwhal_annotation_bundle.h\"\n\
             typedef narwhal_annotation_bundle_request_v1_t R;\n\
             _Static_assert(sizeof(R) == {}, \"size\");\n\
             _Static_assert(offsetof(R, bundle_token) == {}, \"token\");\n\
             _Static_assert(offsetof(R, offending_id) == {}, \"id\");\n",
            std::mem::size_of::<AnnotationBundleRequestV1>(),
            std::mem::offset_of!(AnnotationBundleRequestV1, bundle_token),
            std::mem::offset_of!(AnnotationBundleRequestV1, offending_id),
        )
        .replacen("#include", "#include <stddef.h>\n#include", 1),
    )
    .unwrap();
    // where there is no C compiler the numbers above still hold
    if let Ok(made) = std::process::Command::new("cc")
        .args(["-std=c11", "-Wall", "-Werror", "-fsyntax-only"])
        .arg(&source)
        .output()
    {
        assert!(
            made.status.success(),
            "{}",
            String::from_utf8_lossy(&made.stderr)
        );
    }
    std::fs::remove_dir_all(&dir).unwrap();
}
