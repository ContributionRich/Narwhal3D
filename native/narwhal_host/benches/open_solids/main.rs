// SPDX-License-Identifier: GPL-3.0-or-later
//! What opening 300 exact solids costs (#1266): recipe replay, the other kernel work and
//! the display meshes, on the code path of Open (read, restore the masters, prepare the
//! display). Every round is a process of its own, as the host remembers checked recipes.
//!
//! `cargo bench --features exact --bench open_solids [-- <rounds>]`
#[path = "fixture.rs"]
mod fixture;

use narwhal_document_core::sha256::{hex, Sha256};
use narwhal_host::authority::Authority;
use narwhal_host::exact::{self, Work};
use narwhal_host::{document::Document, Scene};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::{Duration, Instant};

const SOLIDS: usize = 300;
const ROUND: &str = "--one-open";

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1e3
}

fn since(a: Work, b: Work) -> Value {
    json!({
        "replays": b.replays - a.replays, "replaying": ms(b.replaying - a.replaying),
        "meshes": b.meshes - a.meshes, "meshing": ms(b.meshing - a.meshing),
        "facts": ms(b.facts - a.facts),
    })
}

/// Opens `path` once and prints what it took and what was opened, as one JSON line.
fn one_open(path: &Path) {
    let mut scene = Scene::new(Document::default(), 1920.0, 1080.0);
    let w0 = exact::work_on_this_thread();
    let t0 = Instant::now();
    let (authority, shown, lost) = Authority::open_reported(path).unwrap();
    let (read, w1) = (t0.elapsed(), exact::work_on_this_thread());
    scene.replace_document(shown);
    let (total, w2) = (t0.elapsed(), exact::work_on_this_thread());
    assert!(lost.is_empty(), "{lost:?}");
    assert!(scene.exact.errors(&scene.doc).is_empty());

    let (mut masters, mut kinds, mut volume) = (Sha256::new(), [0u64; 11], 0.0);
    for o in authority.doc.objects() {
        let m = o.master.as_ref().expect("an exact master");
        masters.update(&m.bintools);
        let i = exact::inspect_brep(&m.bintools).unwrap();
        assert_eq!((i.valid, i.airtight), (1, 1));
        volume += i.volume;
        (0..11).for_each(|k| kinds[k] += i.kinds[k]);
    }
    let mut display = Sha256::new();
    for p in scene.shaded.positions.iter() {
        display.update(format!("{p:?}").as_bytes());
    }
    for p in scene.wires.points.iter() {
        display.update(format!("{p:?}").as_bytes());
    }
    println!(
        "{}",
        json!({
            "open": ms(read), "display": ms(total - read), "total": ms(total),
            "opening": since(w0, w1), "displaying": since(w1, w2),
            "same": {"solids": authority.doc.objects().count(), "masters": hex(&masters.finalize()),
                "display": hex(&display.finalize()), "kinds": kinds, "volume": volume},
        })
    );
}

fn median(rows: &[Value], at: &str) -> f64 {
    let mut v: Vec<f64> = rows
        .iter()
        .map(|r| r.pointer(at).and_then(Value::as_f64).expect("a number"))
        .collect();
    v.sort_by(f64::total_cmp);
    v[v.len() / 2]
}

fn replay_time(tree: &Value) -> Duration {
    let json = tree.to_string();
    let begun = Instant::now();
    exact::replay(&json).unwrap();
    begun.elapsed()
}

/// The largest sub-trees of `tree` that were seen before: how many, and their replay time.
fn repeated(
    tree: &Value,
    seen: &mut HashSet<String>,
    cost: &mut HashMap<String, Duration>,
) -> (usize, Duration) {
    let mut sum = (0, Duration::ZERO);
    for operand in ["a", "b"].iter().filter_map(|k| tree.get(k)) {
        let json = operand.to_string();
        let (n, t) = if seen.contains(&json) {
            (1, *cost.entry(json).or_insert_with(|| replay_time(operand)))
        } else {
            seen.insert(json);
            repeated(operand, seen, cost)
        };
        sum = (sum.0 + n, sum.1 + t);
    }
    sum
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(k) = args.iter().position(|a| a == ROUND) {
        return one_open(Path::new(&args[k + 1]));
    }
    let rounds = args.iter().find_map(|a| a.parse().ok()).unwrap_or(5usize);

    println!("One replay of each recipe, by tree depth (ms per solid):");
    let mut all = Duration::ZERO;
    let mut by_depth = vec![Vec::new(); fixture::DEPTHS + 1];
    for k in 0..SOLIDS {
        let t = replay_time(&fixture::recipe(k));
        by_depth[fixture::depth(k)].push(ms(t));
        all += t;
    }
    for (depth, v) in by_depth.iter().enumerate().skip(1) {
        let (mean, most) = (
            v.iter().sum::<f64>() / v.len() as f64,
            v.iter().copied().fold(0.0, f64::max),
        );
        println!(
            "  depth {depth}: {} solids, mean {mean:.2}, longest {most:.2}",
            v.len()
        );
    }
    let (mut seen, mut cost) = (HashSet::new(), HashMap::new());
    let (n, t) = (0..SOLIDS).fold((0, Duration::ZERO), |sum, k| {
        let (n, t) = repeated(&fixture::recipe(k), &mut seen, &mut cost);
        (sum.0 + n, sum.1 + t)
    });
    println!(
        "  all {SOLIDS} solids once: {:.1} ms; {n} operands occur earlier in the file, {:.1} ms",
        ms(all),
        ms(t)
    );

    let dir = std::env::temp_dir().join(format!("narwhal-open-solids-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for kind in ["3dm", "narwhal"] {
        let path = dir.join(format!("solids.{kind}"));
        fixture::write(0..SOLIDS, &path);
        let rows: Vec<Value> = (0..rounds)
            .map(|_| {
                let out = std::process::Command::new(std::env::current_exe().unwrap())
                    .arg(ROUND)
                    .arg(&path)
                    .output()
                    .unwrap();
                assert!(
                    out.status.success(),
                    "{}",
                    String::from_utf8_lossy(&out.stderr)
                );
                let text = String::from_utf8(out.stdout).unwrap();
                serde_json::from_str(text.lines().last().unwrap()).unwrap()
            })
            .collect();
        assert!(
            rows.iter().all(|r| r["same"] == rows[0]["same"]),
            "the rounds differ"
        );
        println!("\n.{kind}, {SOLIDS} solids, median of {rounds} opens (ms):");
        println!(
            "  {:<11}{:>9}{:>9}{:>10}{:>9}{:>8}{:>10}{:>9}",
            "", "total", "replays", "replaying", "facts", "meshes", "meshing", "other"
        );
        for (name, wall, work) in [
            ("open", "/open", "/opening"),
            ("display", "/display", "/displaying"),
        ] {
            let at = |k: &str| median(&rows, &format!("{work}/{k}"));
            let total = median(&rows, wall);
            let (replaying, facts, meshing) = (at("replaying"), at("facts"), at("meshing"));
            println!(
                "  {name:<11}{total:>9.1}{:>9}{replaying:>10.1}{facts:>9.1}{:>8}{meshing:>10.1}{:>9.1}",
                at("replays"), at("meshes"), total - replaying - facts - meshing
            );
        }
        let totals: Vec<f64> = rows.iter().map(|r| r["total"].as_f64().unwrap()).collect();
        println!(
            "  total {:.1}, {:.2} per solid; all rounds {totals:.1?}",
            median(&rows, "/total"),
            median(&rows, "/total") / SOLIDS as f64
        );
        println!("  opened: {}", rows[0]["same"]);
    }
    std::fs::remove_dir_all(&dir).ok();
}
