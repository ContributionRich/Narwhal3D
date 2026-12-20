//! Headless runner, batch driver and benchmark/report tool for Smart Patch.
//!
//! ```text
//! patch_cli solve  --demo four | --input spec.json [--output result.json]
//! patch_cli render --demo four [--shading zebra] [--cv-net] [--out preview.ppm]
//! patch_cli fuzz   [--cases 1000] [--seed 0] [--json outcomes.json]
//! patch_cli bench  [--runs 3]
//! patch_cli report [--json report.json]
//! patch_cli demo   <name>
//! ```

use patch_core::demo;
use patch_core::fuzz;
use patch_core::render::{render_result, RenderOptions, ShadingMode};
use patch_core::solver::solve;
use patch_core::spec::{PatchResult, PatchSpec};
use std::io::Read;

fn main() {
    if let Err(e) = run() {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}

fn print_help() {
    println!(
        "smart patch CLI\n\
         \n\
         commands:\n\
         \x20 solve   solve a spec (JSON) or a demo and print the result JSON\n\
         \x20 render  solve and rasterise a preview to a PPM file\n\
         \x20 fuzz    run the randomized robustness harness\n\
         \x20 bench   time solves across span counts\n\
         \x20 report  run every demo and print a metrics table\n\
         \x20 demo    print a demo spec as JSON (names: {})\n\
         \n\
         common flags: --demo NAME, --input FILE, --output FILE, --json FILE,\n\
         --width N, --height N, --shading shaded|flat|zebra|gaussian|normals,\n\
         --cv-net, --isocurves, --comb, --trim, --auto, --spans N, --cases N, --seed N",
        demo::DEMO_NAMES.join(", ")
    );
}

fn flag_value(args: &[String], name: &str) -> Option<String> {
    args.windows(2).find(|w| w[0] == name).map(|w| w[1].clone())
}

fn has_flag(args: &[String], name: &str) -> bool {
    args.iter().any(|a| a == name)
}

fn read_spec(args: &[String]) -> Result<PatchSpec, String> {
    if let Some(name) = flag_value(args, "--demo") {
        return demo::by_name(&name).ok_or_else(|| format!("unknown demo '{name}'"));
    }
    let text = if let Some(path) = flag_value(args, "--input") {
        std::fs::read_to_string(&path).map_err(|e| format!("read {path}: {e}"))?
    } else {
        let mut buf = String::new();
        std::io::stdin()
            .read_to_string(&mut buf)
            .map_err(|e| format!("read stdin: {e}"))?;
        buf
    };
    serde_json::from_str(&text).map_err(|e| format!("parse spec JSON: {e}"))
}

fn apply_common_spec_flags(spec: &mut PatchSpec, args: &[String]) {
    if has_flag(args, "--auto") {
        spec.settings.auto_fit = true;
    }
    if let Some(s) = flag_value(args, "--spans") {
        if let Ok(n) = s.parse::<usize>() {
            spec.settings.spans_u = n;
            spec.settings.spans_v = n;
        }
    }
    if let Some(d) = flag_value(args, "--degree") {
        if let Ok(n) = d.parse::<usize>() {
            spec.settings.degree_u = n;
            spec.settings.degree_v = n;
        }
    }
    if let Some(f) = flag_value(args, "--fairness") {
        if let Ok(v) = f.parse::<f64>() {
            spec.settings.fairness = v;
        }
    }
}

fn write_out(path: Option<String>, data: &[u8]) -> Result<(), String> {
    match path {
        Some(p) => std::fs::write(&p, data).map_err(|e| format!("write {p}: {e}")),
        None => {
            use std::io::Write;
            std::io::stdout()
                .write_all(data)
                .map_err(|e| format!("write stdout: {e}"))
        }
    }
}

fn run() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        None | Some("help") | Some("--help") | Some("-h") => {
            print_help();
            Ok(())
        }
        Some("solve") => cmd_solve(&args[1..]),
        Some("render") => cmd_render(&args[1..]),
        Some("fuzz") => cmd_fuzz(&args[1..]),
        Some("bench") => cmd_bench(&args[1..]),
        Some("report") => cmd_report(&args[1..]),
        Some("demo") => cmd_demo(&args[1..]),
        Some(other) => Err(format!("unknown command '{other}'; try --help")),
    }
}

fn cmd_solve(args: &[String]) -> Result<(), String> {
    let mut spec = read_spec(args)?;
    apply_common_spec_flags(&mut spec, args);
    let result = solve(&spec).map_err(|e| e.to_string())?;
    let json = serde_json::to_string_pretty(&result).map_err(|e| e.to_string())?;
    write_out(flag_value(args, "--output"), json.as_bytes())
}

fn cmd_demo(args: &[String]) -> Result<(), String> {
    let name = args.first().ok_or_else(|| {
        format!(
            "usage: demo <name> (names: {})",
            demo::DEMO_NAMES.join(", ")
        )
    })?;
    let spec = demo::by_name(name).ok_or_else(|| format!("unknown demo '{name}'"))?;
    let json = serde_json::to_string_pretty(&spec).map_err(|e| e.to_string())?;
    write_out(flag_value(args, "--output"), json.as_bytes())
}

fn cmd_render(args: &[String]) -> Result<(), String> {
    let mut spec = read_spec(args)?;
    apply_common_spec_flags(&mut spec, args);
    let result = solve(&spec).map_err(|e| e.to_string())?;
    let mut opts = RenderOptions {
        width: flag_value(args, "--width")
            .and_then(|v| v.parse().ok())
            .unwrap_or(640),
        height: flag_value(args, "--height")
            .and_then(|v| v.parse().ok())
            .unwrap_or(480),
        ..RenderOptions::default()
    };
    opts.show_cv_net = has_flag(args, "--cv-net") || spec.settings.show_cv_net;
    opts.show_isocurves = has_flag(args, "--isocurves");
    opts.show_comb = has_flag(args, "--comb") || spec.settings.analysis.curvature_comb;
    opts.trim = has_flag(args, "--trim") || !result.trim_loops.is_empty();
    opts.shading = match flag_value(args, "--shading").as_deref() {
        Some("flat") => ShadingMode::Flat,
        Some("zebra") => ShadingMode::Zebra,
        Some("gaussian") => ShadingMode::Gaussian,
        Some("normals") => ShadingMode::Normals,
        _ => ShadingMode::Smooth,
    };
    let img = render_result(&result, &opts);
    let out = flag_value(args, "--output")
        .or_else(|| flag_value(args, "--out"))
        .unwrap_or_else(|| "preview.ppm".into());
    std::fs::write(&out, img.ppm()).map_err(|e| format!("write {out}: {e}"))?;
    eprintln!(
        "wrote {out} ({}x{}, {} spans, max dev {:.3e})",
        img.width, img.height, result.metrics.spans_u, result.metrics.max_deviation
    );
    Ok(())
}

fn cmd_fuzz(args: &[String]) -> Result<(), String> {
    let cases: usize = flag_value(args, "--cases")
        .and_then(|v| v.parse().ok())
        .unwrap_or(1000);
    let seed: u64 = flag_value(args, "--seed")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let (summary, outcomes) = fuzz::run(seed, cases);
    if let Some(path) = flag_value(args, "--json") {
        let text = serde_json::to_string_pretty(&outcomes).map_err(|e| e.to_string())?;
        std::fs::write(&path, text).map_err(|e| format!("write {path}: {e}"))?;
    }
    println!(
        "fuzz: {} cases (seed {}), solved {}, typed failures {}, panics {}, non-finite {}, bound exceeded {}, max {:.1} ms, mean {:.1} ms",
        summary.cases,
        seed,
        summary.solved,
        summary.failed,
        summary.panics,
        summary.nonfinite,
        summary.exceeded_bound,
        summary.max_solve_ms,
        summary.mean_solve_ms
    );
    for o in outcomes.iter().filter(|o| !o.clean()).take(12) {
        println!(
            "  dirty seed {} ({}): panic={} nonfinite={} bound_exceeded={} dev={:.3e} err={:?}",
            o.seed,
            o.family.label(),
            o.panicked,
            o.nonfinite,
            o.exceeded_bound,
            o.max_deviation,
            o.error
        );
    }
    if summary.panics > 0 || summary.nonfinite > 0 || summary.exceeded_bound > 0 {
        return Err("fuzz found dirty cases".into());
    }
    Ok(())
}

fn time_solve(spec: &PatchSpec, runs: usize) -> (f64, Option<PatchResult>) {
    let mut times = Vec::new();
    let mut last = None;
    for _ in 0..runs.max(1) {
        let t0 = std::time::Instant::now();
        match solve(spec) {
            Ok(r) => {
                times.push(t0.elapsed().as_secs_f64() * 1000.0);
                last = Some(r);
            }
            Err(_) => return (f64::NAN, None),
        }
    }
    times.sort_by(|a, b| a.partial_cmp(b).unwrap());
    (times[times.len() / 2], last)
}

fn cmd_bench(args: &[String]) -> Result<(), String> {
    let runs: usize = flag_value(args, "--runs")
        .and_then(|v| v.parse().ok())
        .unwrap_or(3);
    println!("| case | spans | constraints | unknowns | solve ms (median) |");
    println!("|---|---:|---:|---:|---:|");
    for spans in [1usize, 2, 4, 6, 8] {
        let mut spec = demo::four_sided();
        spec.settings.spans_u = spans;
        spec.settings.spans_v = spans;
        let (ms, r) = time_solve(&spec, runs);
        if let Some(r) = r {
            println!(
                "| four | {}x{} | {} | {} | {:.2} |",
                spans, spans, r.metrics.constraint_count, r.metrics.unknown_count, ms
            );
        }
    }
    for n in [0usize, 1, 4, 16] {
        let mut spec = demo::four_sided();
        spec.settings.spans_u = 4;
        spec.settings.spans_v = 4;
        for k in 0..n {
            let t = (k + 1) as f64 / (n + 1) as f64;
            spec.interior_points
                .push(patch_core::spec::InteriorPoint::hard(
                    patch_core::math::Vec3::new(
                        0.3 + 1.4 * t,
                        0.4 + 1.2 * (k as f64 * 0.7).sin().abs(),
                        0.4,
                    ),
                ));
        }
        let (ms, r) = time_solve(&spec, runs);
        if let Some(r) = r {
            println!(
                "| four + {n} interior | 4x4 | {} | {} | {:.2} |",
                r.metrics.constraint_count, r.metrics.unknown_count, ms
            );
        }
    }
    Ok(())
}

fn describe(name: &str, r: &Result<PatchResult, patch_core::spec::PatchError>) -> String {
    match r {
        Ok(res) => {
            let m = &res.metrics;
            let edges: Vec<String> = res
                .edges
                .iter()
                .map(|e| {
                    format!(
                        "{}: g0 {:.1e} g1 {:.2}° g2 {:.1e}",
                        e.name, e.g0_max, e.g1_max_deg, e.g2_max
                    )
                })
                .collect();
            format!(
                "| {name} | {} | {:.2e} | {:.2e} | {}x{} | {} | {:.1} | {:.2e} | {} |",
                if m.pass { "pass" } else { "FAIL" },
                m.max_deviation,
                m.rms_deviation,
                m.spans_u,
                m.spans_v,
                m.cv_count,
                m.solve_ms,
                m.interior_max_error,
                edges.join("; ")
            )
        }
        Err(e) => format!("| {name} | error | {e} |"),
    }
}

fn cmd_report(args: &[String]) -> Result<(), String> {
    let mut rows = Vec::new();
    rows.push(
        "| demo | mode | pass | max dev | rms | spans | CVs | interior | edges |".to_string(),
    );
    rows.push("|---|---|---|---:|---:|---|---:|---:|---|".to_string());
    let mut json = Vec::new();
    for name in demo::DEMO_NAMES {
        let spec = demo::by_name(name).ok_or_else(|| format!("unknown demo '{name}'"))?;
        let r = solve(&spec);
        if let Ok(res) = &r {
            json.push((format!("{name}/explicit"), res.clone()));
        }
        rows.push(describe(&format!("{name}/explicit"), &r));
        let mut auto = spec.clone();
        auto.settings.auto_fit = true;
        auto.settings.fit_tolerance = 1e-3;
        let r = solve(&auto);
        if let Ok(res) = &r {
            json.push((format!("{name}/auto"), res.clone()));
        }
        rows.push(describe(&format!("{name}/auto"), &r));
    }
    println!("{}", rows.join("\n"));
    if let Some(path) = flag_value(args, "--json") {
        let map: serde_json::Map<String, serde_json::Value> = json
            .into_iter()
            .map(|(k, v)| (k, serde_json::to_value(v).unwrap_or_default()))
            .collect();
        let text = serde_json::to_string_pretty(&map).map_err(|e| e.to_string())?;
        std::fs::write(&path, text).map_err(|e| format!("write {path}: {e}"))?;
    }
    Ok(())
}
