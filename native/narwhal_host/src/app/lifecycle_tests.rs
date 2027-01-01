// SPDX-License-Identifier: GPL-3.0-or-later
//! #1136: ordered, cancellable startup jobs, the non-blocking Open and the ordered
//! shutdown (cancel load, prefs, autosave finish).
use super::lifecycle::{startup_jobs, sweep_stages, StartupJob};
use super::load_open_tests::{public_fixture, scratch};
use super::tests::{app, last, typed};
use super::*;
use narwhal_host_document::autosave::{pending_recoveries, AutosaveSettings};
use narwhal_ui_core::routing::Key;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

fn last_stage() -> PathBuf {
    crate::load_open::LAST_STAGE
        .with(|s| s.borrow().clone())
        .expect("a load ran on this thread")
}

/// Runs the job turn until nothing is pending (bounded).
fn drain(a: &mut App) {
    let deadline = Instant::now() + Duration::from_secs(60);
    while a.jobs_pending() {
        a.service_jobs();
        assert!(Instant::now() < deadline, "jobs did not finish");
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn direct_count(file: &Path) -> usize {
    crate::authority::Authority::open_reported(file)
        .unwrap()
        .1
        .objects
        .len()
}

/// A recovery file left by a "crashed" session, in its own AutoSave folder.
fn crashed_recovery() -> AutosaveSettings {
    let dir = scratch("autosave").parent().unwrap().join("autosave");
    std::fs::create_dir_all(&dir).unwrap();
    let settings = AutosaveSettings::resolve(None, &dir, Some("0.000001"));
    let mut a = app();
    a.autosave_settings = Some(settings.clone());
    a.autosave_tick(Instant::now()).unwrap();
    typed(&mut a, "Line\n0,0,0\n4,0,0\n");
    std::thread::sleep(Duration::from_millis(5));
    assert!(a.autosave_tick(Instant::now()).unwrap());
    a.autosave.as_mut().unwrap().2.wait().unwrap();
    drop(a); // crash: the recovery file stays
    assert_eq!(pending_recoveries(&settings.folder).unwrap().len(), 1);
    settings
}

#[test]
fn startup_order_is_sweep_then_file_or_recovery_offer() {
    let s = AutosaveSettings::resolve(None, Path::new("/x"), None);
    let f = PathBuf::from("/a.3dm");
    let with = startup_jobs(Some(f.clone()), &s);
    assert!(matches!(with[0], StartupJob::SweepStages));
    assert!(matches!(&with[1], StartupJob::Open(p) if *p == f));
    assert_eq!(
        with.len(),
        2,
        "a given file: no recovery offer (today's rule)"
    );
    let without = startup_jobs(None, &s);
    assert!(matches!(without[1], StartupJob::OfferRecovery(_)));
}

/// Async Open returns at once; the document is committed only by the job turn.
#[test]
fn async_open_returns_before_commit_then_commits() {
    let file = public_fixture("dxf_export/curves.3dm");
    let mut a = app();
    a.async_open = true;
    typed(&mut a, &format!("Open {}\n", file.display()));
    // MEASURED today's console: no "Opening ..." line, only "Opened ..." on commit.
    let t = a.hud.cmd.transcript();
    assert!(!t.iter().any(|l| l.starts_with("Opening")), "{t:?}");
    assert!(!t.iter().any(|l| l.starts_with("Opened")), "{t:?}");
    assert!(
        !t.iter().any(|l| l.trim().is_empty()),
        "no blank line: {t:?}"
    );
    assert!(a.loading(), "the load is in flight, not waited for");
    assert_eq!(a.scene.doc.objects.len(), 0, "nothing committed yet");
    drain(&mut a);
    assert!(last(&a).starts_with("Opened"), "{}", last(&a));
    assert_eq!(a.scene.doc.objects.len(), direct_count(&file));
    assert!(!last_stage().exists(), "stage removed");
}

/// A typed command after an async Open runs on the opened document.
#[test]
fn command_after_async_open_runs_after_it() {
    let file = public_fixture("dxf_export/curves.3dm");
    let mut a = app();
    a.async_open = true;
    typed(&mut a, &format!("Open {}\nSelAll\n", file.display()));
    assert!(!a.loading());
    let n = direct_count(&file);
    assert!(n > 0);
    assert_eq!(a.scene.doc.objects.len(), n);
    assert_eq!(a.scene.selected.len(), n, "SelAll saw the opened objects");
}

/// Esc cancels a startup Open: stage removed, document untouched, the queue goes on.
#[test]
fn esc_cancels_startup_open_and_the_queue_continues() {
    let file = public_fixture("dxf_export/curves.3dm");
    let settings = crashed_recovery();
    let mut a = app();
    a.async_open = true;
    a.queue_startup(vec![
        StartupJob::Open(file),
        StartupJob::OfferRecovery(settings.clone()),
    ]);
    let job = a.startup.pop_front().unwrap();
    a.run_startup_job(job);
    assert!(a.loading());
    a.key(Key::Esc, 0, "");
    assert!(last(&a).starts_with("Open cancelled"), "{}", last(&a));
    assert!(!a.loading());
    assert!(
        !last_stage().exists(),
        "cancelled stage drained and removed"
    );
    drain(&mut a);
    assert_eq!(
        a.scene.doc.objects.len(),
        0,
        "the cancelled file never committed"
    );
    assert!(
        matches!(a.doc_prompt, Some(super::docstate::DocPrompt::Recover(_))),
        "the next startup job (recovery offer) still ran"
    );
    std::fs::remove_dir_all(&settings.folder).ok();
}

/// Queued startup jobs run in order, one at a time: the last Open wins.
#[test]
fn startup_jobs_run_in_queue_order() {
    let first = public_fixture("dxf_export/curves.3dm");
    let second = scratch("solids.3dm");
    narwhal_host_document::testing::write_fixture(&second).unwrap();
    let mut a = app();
    a.async_open = true;
    a.queue_startup(vec![
        StartupJob::Open(first),
        StartupJob::Open(second.clone()),
    ]);
    drain(&mut a);
    assert!(
        last(&a).contains(&second.display().to_string()),
        "{}",
        last(&a)
    );
    assert_eq!(a.scene.doc.objects.len(), direct_count(&second));
}

/// Accepting recovery goes through the executor too; Esc cancels and keeps the file.
#[test]
fn async_recovery_is_cancellable_then_accepted() {
    let settings = crashed_recovery();
    let mut a = app();
    a.async_open = true;
    assert!(a.offer_recovery(&settings));
    typed(&mut a, "Yes\n");
    assert!(a.loading(), "{}", last(&a));
    a.key(Key::Esc, 0, "");
    assert!(last(&a).starts_with("Recovery cancelled"), "{}", last(&a));
    assert_eq!(pending_recoveries(&settings.folder).unwrap().len(), 1);
    assert!(a.offer_recovery(&settings));
    typed(&mut a, "Yes\n");
    drain(&mut a);
    assert!(last(&a).starts_with("Recovered 1"), "{}", last(&a));
    assert_eq!(a.scene.doc.objects.len(), 1);
    a.shutdown();
    assert!(pending_recoveries(&settings.folder).unwrap().is_empty());
    std::fs::remove_dir_all(&settings.folder).ok();
}

/// Shutdown, in order: queue dropped, load in flight cancelled (stage removed),
/// preferences written, autosave finished (recovery file deleted).
#[test]
fn shutdown_cancels_load_writes_prefs_and_finishes_autosave() {
    let dir = scratch("x").parent().unwrap().to_path_buf();
    let settings = AutosaveSettings::resolve(None, &dir.join("as"), Some("0.000001"));
    let mut a = app();
    a.autosave_settings = Some(settings.clone());
    a.autosave_tick(Instant::now()).unwrap();
    typed(&mut a, "Line\n0,0,0\n4,0,0\n");
    std::thread::sleep(Duration::from_millis(5));
    assert!(a.autosave_tick(Instant::now()).unwrap());
    let prefs = dir.join("prefs.json");
    a.load_prefs(prefs.clone());
    a.hud.toggle("ortho"); // a changed preference is written at exit
    a.async_open = true;
    a.queue_startup(vec![StartupJob::Open(public_fixture(
        "dxf_export/curves.3dm",
    ))]);
    let job = a.startup.pop_front().unwrap();
    a.run_startup_job(job);
    a.queue_startup(vec![StartupJob::SweepStages]);
    assert!(a.loading());
    let errors = a.shutdown();
    assert!(errors.is_empty(), "{errors:?}");
    assert!(!a.jobs_pending(), "queue dropped, load cancelled");
    assert!(!last_stage().exists(), "stage drained");
    assert!(prefs.exists(), "preferences written");
    assert!(
        pending_recoveries(&settings.folder).unwrap().is_empty(),
        "clean exit deletes the recovery file"
    );
    assert_eq!(
        a.scene.doc.objects.len(),
        1,
        "document untouched by the cancelled load"
    );
}

/// Another Narwhal that still runs keeps its stage. One that has exited loses it, even
/// while its starter still holds the process handle (as `Child` does here).
#[cfg(windows)]
#[test]
fn sweep_tells_running_and_exited_sessions_apart_on_windows() {
    let root = scratch("x").parent().unwrap().join("tmp-windows");
    let mut child = std::process::Command::new("cmd")
        .args(["/c", "set /p wait="])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let stage = root.join(format!("narwhal-load-{}-3", child.id()));
    std::fs::create_dir_all(&stage).unwrap();
    let running = (sweep_stages(&root), stage.exists());
    drop(child.stdin.take()); // end of input: cmd exits
    child.wait().unwrap();
    assert_eq!(running, (0, true), "a running session keeps its stage");
    assert_eq!(sweep_stages(&root), 1, "an exited one does not");
    assert!(!stage.exists());
    std::fs::remove_dir_all(&root).ok();
}

#[test]
fn sweep_removes_only_dead_sessions_stages() {
    let root = scratch("x").parent().unwrap().join("tmp");
    std::fs::create_dir_all(&root).unwrap();
    let dead = root.join("narwhal-load-4000000000-0");
    std::fs::create_dir_all(&dead).unwrap();
    std::fs::write(dead.join("a.stage"), b"x").unwrap();
    let mine = root.join(format!("narwhal-load-{}-7", std::process::id()));
    std::fs::create_dir_all(&mine).unwrap();
    let other = root.join("narwhal-loader-1-0");
    std::fs::create_dir_all(&other).unwrap();
    assert_eq!(sweep_stages(&root), 1);
    assert!(!dead.exists());
    assert!(mine.exists(), "this session's stage kept");
    assert!(other.exists(), "unrelated directory kept");
    std::fs::remove_dir_all(&root).ok();
}

/// Realenv hunt #4: opening a big document froze the window for minutes -- reading the
/// staged file (openNURBS + the OCCT rebuild of every exact solid) ran on the event-loop
/// thread. A SYNTHETIC heavy .3dm (never a user file) now opens while every job turn
/// returns at once; the reader runs on a worker.
#[cfg(feature = "exact")]
#[test]
fn a_heavy_open_never_blocks_the_event_loop() {
    let file = heavy_file("heavy.3dm");
    let n = direct_count(&file);
    assert_eq!(n, 2 * HEAVY_SOLIDS);
    // The blocking Open (scripts, tests): read + display build on the calling thread.
    let mut sync = app();
    let t = Instant::now();
    typed(&mut sync, &format!("Open {}\n", file.display()));
    let blocking = t.elapsed();
    assert!(last(&sync).starts_with("Opened"), "{}", last(&sync));
    let mut a = app();
    a.async_open = true;
    typed(&mut a, &format!("Open {}\n", file.display()));
    let mut longest = Duration::ZERO;
    let deadline = Instant::now() + Duration::from_secs(300);
    while a.jobs_pending() {
        let t = Instant::now();
        a.service_jobs();
        longest = longest.max(t.elapsed());
        assert!(Instant::now() < deadline, "the open did not finish");
        std::thread::sleep(Duration::from_millis(2));
    }
    eprintln!("heavy open: blocking {blocking:?}, longest job turn {longest:?}");
    assert!(last(&a).starts_with("Opened"), "{}", last(&a));
    assert_eq!(a.scene.doc.objects.len(), n);
    // The display built on the reader is the one the blocking Open builds.
    let (x, y) = (&a.scene, &sync.scene);
    assert_eq!(x.shaded.positions, y.shaded.positions);
    assert_eq!(x.shaded.triangles, y.shaded.triangles);
    assert_eq!(x.wires.points, y.wires.points);
    assert_eq!(x.wires.offsets, y.wires.offsets);
    assert!(
        longest * 4 < blocking,
        "a job turn took {longest:?} of the {blocking:?} read: the reader ran on the event loop"
    );
    std::fs::remove_dir_all(file.parent().unwrap()).ok();
}

/// Builds the synthetic heavy .3dm (boxes and cylinders, exact masters).
#[cfg(feature = "exact")]
fn heavy_file(name: &str) -> PathBuf {
    let file = scratch(name);
    let mut src = app();
    for k in 0..HEAVY_SOLIDS {
        let x = (k % 20) as f64 * 10.0;
        let y = (k / 20) as f64 * 10.0;
        typed(
            &mut src,
            &format!("Box\n{x},{y},0\n{},{},0\n4\n", x + 3.0, y + 2.0),
        );
        typed(
            &mut src,
            &format!("Cylinder\n{},{},-1\n0.5\n6\n", x + 1.5, y + 1.0),
        );
    }
    src.history.authority.as_mut().unwrap().save(&file).unwrap();
    file
}

/// The background Open shares no kernel state with the event loop: geometry_core is
/// byte-in/byte-out (every call builds its own shapes; its caches hold bytes behind
/// mutexes), openNURBS is behind host_document's one lock, and the opened objects stay on
/// the reader until hand-off. So main-thread kernel work while an Open is in flight --
/// re-tessellating an existing exact solid at two view scales, replaying a recipe --
/// gives exactly the bytes it gives alone, every time.
#[cfg(feature = "exact")]
#[test]
fn main_thread_kernel_work_during_a_heavy_open_is_unchanged() {
    let file = heavy_file("heavy-concurrent.3dm");
    // The main thread's own document: an exact sphere and cylinder.
    let mut b = app();
    typed(&mut b, "Sphere\n0,0,0\n2\n");
    typed(&mut b, "Cylinder\n5,0,0\n1\n3\n");
    let zoom = |b: &mut App, far: bool| {
        let r = if far { 200.0 } else { 3.0 };
        b.scene.camera_mut().zoom_extents([-r, -r, -r], [r, r, r]);
        assert!(b.scene.refresh_wires(), "the view change re-tessellates");
        (
            b.scene.shaded.positions.clone(),
            b.scene.wires.points.clone(),
        )
    };
    let near = zoom(&mut b, false);
    let far = zoom(&mut b, true);
    assert_ne!(
        near.0.len(),
        far.0.len(),
        "the two scales tessellate differently"
    );
    let recipe = b
        .history
        .authority
        .as_ref()
        .unwrap()
        .doc
        .objects()
        .find_map(|o| o.geometry.recipe().map(str::to_owned))
        .expect("an exact solid records its recipe");
    let replayed = crate::exact::replay(&recipe).unwrap();

    let mut a = app();
    a.async_open = true;
    typed(&mut a, &format!("Open {}\n", file.display()));
    let mut overlapped = 0;
    let deadline = Instant::now() + Duration::from_secs(300);
    while a.jobs_pending() {
        if a.hydrating.is_some() {
            assert_eq!(
                zoom(&mut b, false),
                near,
                "near re-tessellation during the open"
            );
            assert_eq!(
                zoom(&mut b, true),
                far,
                "far re-tessellation during the open"
            );
            assert_eq!(crate::exact::replay(&recipe).unwrap(), replayed);
            overlapped += 1;
        }
        a.service_jobs();
        assert!(Instant::now() < deadline, "the open did not finish");
    }
    assert!(
        overlapped >= 3,
        "kernel work overlapped the reader {overlapped} times"
    );
    assert!(last(&a).starts_with("Opened"), "{}", last(&a));
    assert_eq!(a.scene.doc.objects.len(), 2 * HEAVY_SOLIDS);
    std::fs::remove_dir_all(file.parent().unwrap()).ok();
}

#[cfg(feature = "exact")]
const HEAVY_SOLIDS: usize = 60;

/// #233: closing while a load's reader is still running exits within the wait limit;
/// the reader is left behind and its result is never committed.
#[test]
fn closing_while_a_load_runs_exits_within_the_wait_limit() {
    let mut a = app();
    a.shutdown_wait = Duration::from_millis(200);
    let (tx, rx) = std::sync::mpsc::channel::<super::lifecycle::TestHydrateResult>();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(30)); // a reader stuck in the kernel
        let _ = tx.send(Err("LATE".into()));
    });
    a.set_hydrating_for_test(super::lifecycle::Hydrating::for_test(rx, "slow.3dm".into()));
    assert!(a.loading());
    let t = Instant::now();
    let errors = a.shutdown();
    assert!(
        t.elapsed() < Duration::from_secs(3),
        "exit waited {:?}",
        t.elapsed()
    );
    assert!(errors.is_empty(), "{errors:?}");
    assert!(!a.loading(), "the load is cancelled");
}

/// #233: a result arriving after shutdown is dropped, and no job starts after it.
#[test]
fn a_late_result_after_shutdown_is_dropped() {
    let mut a = app();
    a.shutdown_wait = Duration::from_millis(20);
    typed(&mut a, "Line\n0,0,0\n4,0,0\n");
    let before = a.scene.doc.objects.len();
    let (tx, rx) = std::sync::mpsc::channel::<super::lifecycle::TestHydrateResult>();
    a.set_hydrating_for_test(super::lifecycle::Hydrating::for_test(rx, "late.3dm".into()));
    a.shutdown();
    assert!(
        tx.send(Err("LATE RESULT".into())).is_err(),
        "the late result has no receiver"
    );
    a.async_open = true;
    a.queue_startup(vec![StartupJob::Open(public_fixture(
        "dxf_export/curves.3dm",
    ))]);
    a.service_jobs();
    assert!(!a.loading(), "no job starts after shutdown");
    assert!(!last(&a).contains("LATE RESULT"), "{}", last(&a));
    assert_eq!(a.scene.doc.objects.len(), before, "document untouched");
    assert!(a.shutdown().is_empty(), "a second shutdown does nothing");
}

/// #233: shutdown keeps the exit order: a running Save completes first (the document
/// is saved), then preferences are written and autosave finishes.
#[test]
fn shutdown_finishes_a_running_save_before_prefs_and_autosave() {
    let dir = scratch("save").parent().unwrap().to_path_buf();
    let settings = AutosaveSettings::resolve(None, &dir.join("as-save"), Some("0.000001"));
    let mut a = app();
    a.background_saves = true;
    a.autosave_settings = Some(settings.clone());
    a.autosave_tick(Instant::now()).unwrap();
    typed(&mut a, "Line\n0,0,0\n4,0,0\n");
    std::thread::sleep(Duration::from_millis(5));
    assert!(a.autosave_tick(Instant::now()).unwrap());
    let prefs = dir.join("prefs-save.json");
    a.load_prefs(prefs.clone());
    a.hud.toggle("ortho");
    let file = dir.join("shutdown-save.narwhal");
    typed(&mut a, &format!("SaveAs {}\n", file.display()));
    assert!(a.save_busy(), "{}", last(&a));
    let errors = a.shutdown();
    assert!(errors.is_empty(), "{errors:?}");
    assert!(!a.save_busy(), "the Save finished first");
    assert!(file.exists(), "the Save was written");
    assert!(
        !a.history.authority.as_ref().unwrap().doc.is_modified(),
        "the document reads saved"
    );
    assert!(prefs.exists(), "preferences written");
    assert!(
        pending_recoveries(&settings.folder).unwrap().is_empty(),
        "clean exit deletes the recovery file"
    );
}
