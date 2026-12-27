// SPDX-License-Identifier: GPL-3.0-or-later
//! The change feed remembers a large document by fingerprints, not by a second copy of
//! every object (#1262). Its own binary: the allocator below counts this thread only.

use narwhal_automation::host_service::Outcome;
use narwhal_host_automation::{HostAutomation, HostFacts};
use narwhal_host_document::Document;
use serde_json::Value;
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

struct Counting;
thread_local! {
    static HELD: Cell<isize> = const { Cell::new(0) };
}
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        let _ = HELD.try_with(|h| h.set(h.get() + l.size() as isize));
        unsafe { System.alloc(l) }
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        let _ = HELD.try_with(|h| h.set(h.get() - l.size() as isize));
        unsafe { System.dealloc(p, l) }
    }
}
#[global_allocator]
static A: Counting = Counting;

fn held() -> isize {
    HELD.with(Cell::get)
}

fn events(auto: &mut HostAutomation, doc: &mut Document, facts: &HostFacts) -> Value {
    let out = auto.execute(doc, facts, "narwhal.events_since", br#"{"revision":0}"#);
    let Outcome::Result(text) = out else {
        panic!("no result")
    };
    serde_json::from_slice(&text).unwrap()
}

#[test]
fn ten_thousand_objects_are_remembered_by_fingerprint() {
    if !narwhal_host_document::opennurbs_available() {
        assert!(
            std::env::var_os("NARWHAL_HOSTDOC_REQUIRE_OPENNURBS").is_none(),
            "openNURBS glue required but not built"
        );
        eprintln!("skipped: openNURBS glue not built");
        return;
    }
    const N: usize = 10_000;
    let mut doc = Document::new().unwrap();
    let mut ids = Vec::new();
    let mut t = doc.begin("dots");
    for i in 0..N {
        let name = format!("a dot with a fairly long label so a copy would show {i}");
        ids.push(t.add_text_dot([i as f64, 0.0, 0.0], &name).unwrap());
    }
    assert!(t.commit());
    let facts = HostFacts {
        ui_ready: true,
        title: "Untitled".into(),
        current_layer: Some(doc.layers()[0].id),
        ..Default::default()
    };
    let mut auto =
        HostAutomation::new("0.37-test", "0123456789abcdef0123456789abcdef", false).unwrap();
    let before = held();
    auto.observe(&doc, &facts);
    let kept = held() - before;
    // An id and a fingerprint per object, in a hash map: well under 64 bytes each. A copy of
    // every object is several hundred.
    assert!(
        kept < (64 * N) as isize,
        "the feed keeps {kept} bytes for {N} objects"
    );
    // Still sees one change among them, and only that one.
    let mut t = doc.begin("rename");
    t.set_object_name(ids[N / 2], "renamed").unwrap();
    assert!(t.commit());
    let v = events(&mut auto, &mut doc, &facts);
    let all = v["events"].as_array().unwrap();
    assert_eq!(all.len(), 1, "{v}");
    assert_eq!(all[0]["kind"], "changed");
    assert_eq!(all[0]["object_id"], ids[N / 2].to_uuid_string());
    let v = events(&mut auto, &mut doc, &facts);
    assert_eq!(v["events"].as_array().unwrap().len(), 1, "nothing new");
}
