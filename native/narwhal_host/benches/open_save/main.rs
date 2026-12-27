// SPDX-License-Identifier: GPL-3.0-or-later
//! Wall time of opening and saving a large .3dm in the native host (#1263):
//! `cargo bench --bench open_save [-- <objects>]`. The file is made here, always the same:
//! curves, surfaces, boxes, meshes and points on 50 layers, and nested blocks.
use narwhal_host::{authority::display_cache, camera::Camera, load_open, Scene};
use narwhal_host_document as hd;
use std::path::Path;
use std::time::{Duration, Instant};

mod fixture;

const RUNS: usize = 5;

fn best(name: &str, mut run: impl FnMut() -> Vec<(&'static str, Duration)>) {
    let runs: Vec<_> = (0..RUNS).map(|_| run()).collect();
    let mut total = Duration::ZERO;
    for i in 0..runs[0].len() {
        let d = runs.iter().map(|r| r[i].1).min().unwrap();
        println!(
            "{name:>5} {:<28} {:>9.1} ms",
            runs[0][i].0,
            d.as_secs_f64() * 1e3
        );
        total += d;
    }
    println!(
        "{name:>5} {:<28} {:>9.1} ms\n",
        "total",
        total.as_secs_f64() * 1e3
    );
}

/// One open as the window does it, up to the display of every object; `parts` times the
/// steps of the reader one by one instead.
fn open(file: &Path, cameras: &[Camera], parts: bool) -> Vec<(&'static str, Duration)> {
    let mut out = Vec::new();
    let mut t = Instant::now();
    let mut lap = |name| {
        out.push((name, t.elapsed()));
        t = Instant::now();
    };
    let now = load_open::Revision {
        generation: 0,
        document: 0,
        objects: 0,
    };
    let stage = load_open::stage_dir().unwrap();
    let pending = load_open::submit(file, &stage, now).unwrap();
    while !pending.poll(now).unwrap() {
        std::thread::sleep(Duration::from_millis(1));
    }
    let shown = if parts {
        lap("copy the file");
        pending
            .finish_with(now, |copy| {
                lap("check the copy");
                let mut doc = hd::Document::open_3dm(copy).unwrap();
                lap("read the file");
                doc.assign_app_names();
                lap("name the objects");
                let shown = display_cache(&doc)?;
                lap("geometry to display");
                Ok(shown)
            })
            .unwrap()
    } else {
        pending.finish(now).unwrap().shown
    };
    if !parts {
        lap("read the document");
    }
    std::hint::black_box(Scene::prepare_display(&shown, cameras));
    lap("build the display");
    out
}

fn main() {
    let count = std::env::args()
        .skip(1)
        .find_map(|a| a.parse().ok())
        .unwrap_or(10_000);
    let folder = std::env::temp_dir().join(format!("nw-open-save-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let file = folder.join("fixture.3dm");
    let mut doc = fixture::document(count);
    doc.save_3dm(&file).unwrap();
    println!(
        "{count} objects, {:.1} MB",
        std::fs::metadata(&file).unwrap().len() as f64 / 1e6
    );
    let cameras = Scene::new(Default::default(), 1600.0, 900.0).display_cameras();
    best("open", || open(&file, &cameras, false));
    best("open", || open(&file, &cameras, true));
    let mut opened = hd::Document::open_3dm(&file).unwrap();
    let again = folder.join("again.3dm");
    best("save", || {
        let t = Instant::now();
        opened.save_3dm_copy(&again).unwrap();
        vec![("unchanged document", t.elapsed())]
    });
    best("save", || {
        let t = Instant::now();
        doc.save_3dm_copy(&again).unwrap();
        vec![("new document", t.elapsed())]
    });
    std::fs::remove_dir_all(&folder).ok();
}
