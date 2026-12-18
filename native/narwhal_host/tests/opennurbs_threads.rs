// SPDX-License-Identifier: GPL-3.0-or-later
//! openNURBS keeps process-wide state that is not thread-safe, so every call the host
//! makes into it -- its own reader glue and host_document's -- holds the ONE lock
//! host_document owns. Many threads opening, saving and building the display at once must
//! neither crash nor corrupt what they read.
#![cfg(has_opennurbs)]

use narwhal_host::authority::{display_cache, Authority};
use narwhal_host::document;
use narwhal_host_document as hd;

#[test]
fn many_threads_open_save_and_draw() {
    let dir = std::env::temp_dir().join(format!("nh-threads-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let fixture = dir.join("fixture.3dm");
    document::write_fixture(&fixture).unwrap();
    let want = document::open(&fixture).unwrap().objects.len();
    let threads: Vec<_> = (0..16)
        .map(|t| {
            let (fixture, dir) = (fixture.clone(), dir.clone());
            std::thread::spawn(move || {
                for k in 0..30 {
                    // The host's own reader glue.
                    assert_eq!(document::open(&fixture).unwrap().objects.len(), want);
                    // host_document: open, draw (display cache), save, reopen.
                    let (mut a, shown) = Authority::open(&fixture).unwrap();
                    assert_eq!(shown.objects.len(), want);
                    let out = dir.join(format!("t{t}-{k}.3dm"));
                    a.save(&out).unwrap();
                    let (b, _) = Authority::open(&out).unwrap();
                    assert_eq!(display_cache(&b.doc).unwrap().objects.len(), want);
                    document::write_fixture(&dir.join(format!("f{t}-{k}.3dm"))).unwrap();
                    // Dimension styles (fonts: openNURBS's managed font list).
                    let st = dir.join(format!("s{t}-{k}.3dm"));
                    hd::testing::write_structures_fixture(&st).unwrap();
                    let mut d = hd::Document::open_3dm(&st).unwrap();
                    let style = d.dim_styles()[0].id;
                    let mut tx = d.begin("Dimension style");
                    tx.edit_dim_style(style, 2.0 + k as f64, 1.0).unwrap();
                    tx.commit();
                    d.save_3dm(&st).unwrap();
                    let again = hd::Document::open_3dm(&st).unwrap();
                    assert_eq!(again.dim_styles()[0].text_height, 2.0 + k as f64);
                    display_cache(&again).unwrap();
                }
            })
        })
        .collect();
    for t in threads {
        t.join().expect("a thread failed");
    }
    std::fs::remove_dir_all(&dir).ok();
}

/// Deterministic: while another thread holds host_document's openNURBS lock, neither the
/// host's reader glue nor host_document (open, save, display) gets into openNURBS.
#[test]
fn every_opennurbs_route_waits_for_the_one_lock() {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Barrier};
    let dir = std::env::temp_dir().join(format!("nh-lock-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let fixture = dir.join("fixture.3dm");
    document::write_fixture(&fixture).unwrap();
    type Route = Box<dyn Fn() + Send + Sync>;
    let routes: [(&str, Route); 4] = [
        (
            "host reader",
            Box::new({
                let f = fixture.clone();
                move || drop(document::open(&f).unwrap())
            }),
        ),
        (
            "host fixture writer",
            Box::new({
                let f = dir.join("w.3dm");
                move || document::write_fixture(&f).unwrap()
            }),
        ),
        (
            "document open + display",
            Box::new({
                let f = fixture.clone();
                move || drop(Authority::open(&f).unwrap())
            }),
        ),
        (
            "document save",
            Box::new({
                let (f, out) = (fixture.clone(), dir.join("s.3dm"));
                let (a, _) = Authority::open(&f).unwrap();
                let a = std::sync::Mutex::new(a);
                move || a.lock().unwrap().save(&out).unwrap()
            }),
        ),
    ];
    for (name, route) in routes {
        let released = Arc::new(AtomicBool::new(false));
        let barrier = Arc::new(Barrier::new(2));
        let holder = {
            let (released, barrier) = (released.clone(), barrier.clone());
            std::thread::spawn(move || {
                hd::with_opennurbs(|| {
                    barrier.wait();
                    std::thread::sleep(std::time::Duration::from_millis(200));
                    released.store(true, Ordering::SeqCst);
                })
            })
        };
        barrier.wait();
        route();
        assert!(
            released.load(Ordering::SeqCst),
            "{name} ran openNURBS while the lock was held"
        );
        holder.join().unwrap();
    }
    std::fs::remove_dir_all(&dir).ok();
}
