//! Parallel driver for `run_tests.sh` (`source_tools gate-run`).
//!
//! The shell file stays the single declaration of every suite. A planner replay
//! (`NARWHAL_GATE_MODE=plan`) records its contiguous groups (`gate_group NAME --after A,B
//! --uses R,S`) and each suite label; each group then runs in its own replay of the same
//! file (`NARWHAL_GATE_MODE=exec`) that executes only that group's suites. This driver
//! only schedules and reports:
//!
//! * a group starts when every group it names in `--after` has passed, no running group
//!   holds one of its `--uses` resources in a conflicting mode (`NAME` is exclusive;
//!   `NAME:shared` admits other shared holders of NAME only, as flock's LOCK_SH does
//!   against LOCK_EX), and a lane is free; the most critical ready
//!   group (longest remaining dependency chain, weighted by the previous run's suite
//!   seconds when known) starts first, file order breaking ties;
//! * a group that uses `solo` (suites with wall-clock budgets) runs only when no other
//!   group is running, and nothing else starts until it finishes;
//! * the first failure starts nothing new; running groups finish and are reported;
//! * each group's combined output and timing rows are emitted in the file's order, so
//!   the `PASS:`/`FAIL:`/`TIME:` lines and the timing ledger read as a serial run would;
//! * a group that exits 0 must have executed exactly its planned labels, all passing.
//!
//! Scheduling history is a hint for ordering only; it never decides an outcome.
use std::{
    collections::BTreeMap,
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

const HEADER: &str = "suite\tstatus\telapsed_seconds";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group {
    pub name: String,
    pub after: Vec<String>,
    pub uses: Vec<String>,
    pub labels: Vec<String>,
    /// Suites the active profile does not run (`K\tlabel`): reported, never run or passed.
    pub skipped: Vec<String>,
}

/// Parse planner output: `G\tname\tafter,csv\tuses,csv` then `S\tlabel` rows.
pub fn parse_plan(text: &str) -> Result<Vec<Group>, String> {
    let mut groups: Vec<Group> = Vec::new();
    for (number, line) in text.lines().enumerate() {
        let fields: Vec<&str> = line.split('\t').collect();
        match fields.as_slice() {
            ["G", name, after, uses] => {
                let valid = !name.is_empty()
                    && name
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
                if !valid {
                    return Err(format!("plan line {}: bad group name {name:?}", number + 1));
                }
                if groups.iter().any(|g| g.name == *name) {
                    return Err(format!("plan: group {name} declared twice"));
                }
                let list = |csv: &str| -> Vec<String> {
                    csv.split(',')
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                        .collect()
                };
                groups.push(Group {
                    name: (*name).to_owned(),
                    after: list(after),
                    uses: list(uses),
                    labels: Vec::new(),
                    skipped: Vec::new(),
                });
            }
            ["S", label] => groups
                .last_mut()
                .ok_or(format!("plan line {}: suite before any group", number + 1))?
                .labels
                .push((*label).to_owned()),
            ["K", label] => groups
                .last_mut()
                .ok_or(format!("plan line {}: suite before any group", number + 1))?
                .skipped
                .push((*label).to_owned()),
            _ => return Err(format!("plan line {}: malformed {line:?}", number + 1)),
        }
    }
    if groups.is_empty() {
        return Err("plan: no groups".into());
    }
    for group in &groups {
        for (i, resource) in group.uses.iter().enumerate() {
            let (name, shared) = claim(resource);
            if name.is_empty() || (shared && name == SOLO) {
                return Err(format!(
                    "plan: group {} has bad resource {resource:?}",
                    group.name
                ));
            }
            if group.uses[..i].iter().any(|u| claim(u).0 == name) {
                return Err(format!(
                    "plan: group {} names resource {name} twice",
                    group.name
                ));
            }
        }
    }
    for group in &groups {
        if group.labels.is_empty() && group.skipped.is_empty() {
            return Err(format!("plan: group {} has no suites", group.name));
        }
        if group.after.contains(&group.name) {
            return Err(format!("plan: group {} waits on itself", group.name));
        }
    }
    Ok(groups)
}

/// Dependency indices per group. A name no group declares belongs to a block the shell
/// left out on this host (for example the geometry gate without OCCT sources): it
/// constrains nothing. Static validation of the full file is a separate contract.
pub fn dependencies(groups: &[Group]) -> Result<Vec<Vec<usize>>, String> {
    let index: BTreeMap<&str, usize> = groups
        .iter()
        .enumerate()
        .map(|(i, g)| (g.name.as_str(), i))
        .collect();
    let deps: Vec<Vec<usize>> = groups
        .iter()
        .map(|g| {
            g.after
                .iter()
                .filter_map(|n| index.get(n.as_str()).copied())
                .collect()
        })
        .collect();
    // Kahn: every group must be reachable in some order.
    let mut remaining: Vec<usize> = deps.iter().map(Vec::len).collect();
    let mut ready: Vec<usize> = (0..groups.len()).filter(|&i| remaining[i] == 0).collect();
    let mut seen = 0;
    while let Some(done) = ready.pop() {
        seen += 1;
        for (i, d) in deps.iter().enumerate() {
            if d.contains(&done) {
                remaining[i] -= 1;
                if remaining[i] == 0 {
                    ready.push(i);
                }
            }
        }
    }
    if seen != groups.len() {
        return Err("plan: dependency cycle between gate groups".into());
    }
    Ok(deps)
}

/// Longest weighted chain from each group to the end of the run (itself included).
pub fn priorities(weights: &[u64], deps: &[Vec<usize>]) -> Vec<u64> {
    let n = weights.len();
    let mut memo: Vec<Option<u64>> = vec![None; n];
    fn visit(i: usize, w: &[u64], deps: &[Vec<usize>], memo: &mut Vec<Option<u64>>) -> u64 {
        if let Some(v) = memo[i] {
            return v;
        }
        let tail = (0..w.len())
            .filter(|&j| deps[j].contains(&i))
            .map(|j| visit(j, w, deps, memo))
            .max()
            .unwrap_or(0);
        let v = w[i] + tail;
        memo[i] = Some(v);
        v
    }
    (0..n).map(|i| visit(i, weights, deps, &mut memo)).collect()
}

/// Labels may repeat in the file; history is keyed by (label, occurrence).
fn occurrence_keys(labels: impl Iterator<Item = String>) -> Vec<(String, usize)> {
    let mut count: BTreeMap<String, usize> = BTreeMap::new();
    labels
        .map(|l| {
            let n = count.entry(l.clone()).or_default();
            *n += 1;
            (l, *n)
        })
        .collect()
}

pub fn read_history(text: &str) -> BTreeMap<(String, usize), u64> {
    let mut rows = Vec::new();
    for line in text.lines().skip(1) {
        let f: Vec<&str> = line.split('\t').collect();
        if f.len() == 3 {
            if let Ok(s) = f[2].parse::<u64>() {
                rows.push((f[0].to_owned(), s));
            }
        }
    }
    let keys = occurrence_keys(rows.iter().map(|(l, _)| l.clone()));
    keys.into_iter()
        .zip(rows.into_iter().map(|(_, s)| s))
        .collect()
}

pub fn weights(groups: &[Group], history: &BTreeMap<(String, usize), u64>) -> Vec<u64> {
    let keys = occurrence_keys(groups.iter().flat_map(|g| g.labels.iter().cloned()));
    let mut keys = keys.into_iter();
    groups
        .iter()
        .map(|g| {
            g.labels
                .iter()
                .map(|_| {
                    let key = keys.next().unwrap();
                    // Unknown suites weigh one second plus a start cost.
                    1 + history.get(&key).copied().unwrap_or(1)
                })
                .sum()
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub label: String,
    pub status: i32,
}

pub fn parse_rows(text: &str) -> Result<Vec<Row>, String> {
    let mut lines = text.lines();
    if lines.next() != Some(HEADER) {
        return Err("group timing file lacks its header".into());
    }
    lines
        .map(|line| {
            let f: Vec<&str> = line.split('\t').collect();
            if f.len() != 3 || f[2].parse::<u64>().is_err() {
                return Err(format!("bad group timing row: {line:?}"));
            }
            Ok(Row {
                label: f[0].to_owned(),
                status: f[1]
                    .parse()
                    .map_err(|_| format!("bad status in row: {line:?}"))?,
            })
        })
        .collect()
}

/// Why a finished group is not a clean pass, if it is not.
pub fn verdict(group: &Group, exit: i32, rows: &[Row]) -> Option<String> {
    let executed: Vec<&str> = rows.iter().map(|r| r.label.as_str()).collect();
    let planned: Vec<&str> = group.labels.iter().map(String::as_str).collect();
    if exit == 0 {
        if executed != planned {
            return Some(format!(
                "group {} exited 0 but executed {} of {} planned suites in a different set/order",
                group.name,
                executed.len(),
                planned.len()
            ));
        }
        if let Some(r) = rows.iter().find(|r| r.status != 0) {
            return Some(format!(
                "group {} exited 0 after a failed suite: {}",
                group.name, r.label
            ));
        }
        return None;
    }
    if executed.len() > planned.len() || planned[..executed.len()] != executed[..] {
        return Some(format!(
            "group {} (exit {exit}) executed suites outside its plan",
            group.name
        ));
    }
    Some(format!("group {} failed (exit {exit})", group.name))
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum State {
    Pending,
    Running,
    Done(i32),
}

/// A pending group that can never start: something it waits on failed.
fn blocked(deps: &[Vec<usize>], states: &[State], i: usize) -> bool {
    deps[i].iter().any(|&d| match states[d] {
        State::Done(code) => code != 0,
        State::Pending => blocked(deps, states, d),
        State::Running => false,
    })
}

/// The states `pick` schedules from. A KEEP_GOING trial is never a verdict, so a failed
/// group still orders its dependents but no longer blocks them: they run and surface
/// their own failures in the same pass (a missing artifact shows up as its own failure).
/// Without KEEP_GOING a failure still stops everything that waits on it.
fn dependency_view(states: &[State], keep_going: bool) -> Vec<State> {
    states
        .iter()
        .map(|s| match s {
            State::Done(_) if keep_going => State::Done(0),
            other => other.clone(),
        })
        .collect()
}

/// Pick the next group to start, or None.
/// `--uses solo`: the group's suites hold wall-clock budgets, so it runs with no other
/// group alongside it. It never drains running lanes; it starts when they are empty.
pub const SOLO: &str = "solo";
/// `--uses NAME:shared`: held alongside other shared holders of NAME, never alongside
/// an exclusive holder.
pub const SHARED: &str = ":shared";

/// (resource name, shared?) of one `--uses` entry.
fn claim(resource: &str) -> (&str, bool) {
    match resource.strip_suffix(SHARED) {
        Some(name) => (name, true),
        None => (resource, false),
    }
}

/// True when two `--uses` entries cannot be held at once.
pub fn conflicts(a: &str, b: &str) -> bool {
    let ((x, x_shared), (y, y_shared)) = (claim(a), claim(b));
    x == y && !(x_shared && y_shared)
}

fn pick(
    groups: &[Group],
    deps: &[Vec<usize>],
    prio: &[u64],
    states: &[State],
    lanes: usize,
) -> Option<usize> {
    let running: Vec<usize> = (0..groups.len())
        .filter(|&i| states[i] == State::Running)
        .collect();
    if running.len() >= lanes {
        return None;
    }
    let solo = |i: usize| groups[i].uses.iter().any(|u| u == SOLO);
    if running.iter().any(|&i| solo(i)) {
        return None;
    }
    let held: Vec<&str> = running
        .iter()
        .flat_map(|&i| groups[i].uses.iter().map(String::as_str))
        .collect();
    let ready = || {
        (0..groups.len())
            .filter(|&i| states[i] == State::Pending)
            .filter(|&i| deps[i].iter().all(|&d| states[d] == State::Done(0)))
            .filter(|&i| {
                groups[i]
                    .uses
                    .iter()
                    .all(|u| held.iter().all(|h| !conflicts(u, h)))
            })
    };
    let best = |i: &usize| (std::cmp::Reverse(prio[*i]), *i);
    // A solo group runs only on an idle machine, and takes it as soon as it is idle.
    if running.is_empty() {
        if let Some(i) = ready().filter(|&i| solo(i)).min_by_key(best) {
            return Some(i);
        }
    }
    ready().filter(|&i| !solo(i)).min_by_key(best)
}

struct Options {
    script: PathBuf,
    scratch: PathBuf,
    timings: PathBuf,
    lanes: usize,
    history: Option<PathBuf>,
    keep_going: bool,
}

fn options(args: &[String]) -> Result<Options, String> {
    let mut map: BTreeMap<&str, &str> = BTreeMap::new();
    let mut keep_going = false;
    let mut it = args.iter();
    while let Some(key) = it.next() {
        if key == "--keep-going" {
            keep_going = true;
            continue;
        }
        let value = it.next().ok_or(format!("{key} needs a value"))?;
        match key.as_str() {
            "--script" | "--scratch" | "--timings" | "--lanes" | "--history" => {
                if map.insert(key, value).is_some() {
                    return Err(format!("{key} given twice"));
                }
            }
            _ => return Err(format!("unknown gate-run option {key}")),
        }
    }
    let need = |k: &str| -> Result<PathBuf, String> {
        map.get(k)
            .map(PathBuf::from)
            .ok_or(format!("gate-run needs {k}"))
    };
    let lanes: usize = map
        .get("--lanes")
        .ok_or("gate-run needs --lanes")?
        .parse()
        .map_err(|_| "--lanes must be a positive integer")?;
    if lanes == 0 {
        return Err("--lanes must be a positive integer".into());
    }
    Ok(Options {
        script: need("--script")?,
        scratch: need("--scratch")?,
        timings: need("--timings")?,
        lanes,
        history: map.get("--history").map(PathBuf::from),
        keep_going,
    })
}

fn say(line: &str) {
    let mut out = io::stdout().lock();
    let _ = writeln!(out, "{line}");
    let _ = out.flush();
}

fn spawn(script: &Path, env: &[(&str, String)], log: &Path) -> Result<Child, String> {
    let file = fs::File::create(log).map_err(|e| format!("{}: {e}", log.display()))?;
    let err = file.try_clone().map_err(|e| e.to_string())?;
    let mut command = Command::new("bash");
    command
        .arg(script)
        .stdin(Stdio::null())
        .stdout(file)
        .stderr(err);
    for (k, v) in env {
        command.env(k, v);
    }
    command
        .spawn()
        .map_err(|e| format!("cannot start bash {}: {e}", script.display()))
}

#[cfg(unix)]
fn exit_code(status: std::process::ExitStatus) -> i32 {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        status
            .code()
            .unwrap_or_else(|| 128 + status.signal().unwrap_or(0))
    }
    #[cfg(not(unix))]
    {
        status.code().unwrap_or(1)
    }
}

#[cfg(not(unix))]
fn exit_code(status: std::process::ExitStatus) -> i32 {
    status.code().unwrap_or(1)
}

fn plan(o: &Options, work: &Path) -> Result<Vec<Group>, String> {
    let file = work.join("plan.tsv");
    let log = work.join("plan.log");
    fs::write(&file, "").map_err(|e| e.to_string())?;
    let env = [
        ("NARWHAL_GATE_MODE", "plan".to_string()),
        ("NARWHAL_GATE_PLAN", file.display().to_string()),
        ("NARWHAL_GATE_SCRATCH", o.scratch.display().to_string()),
        (
            "NARWHAL_TEST_TIMINGS_FILE",
            work.join("plan-timings.tsv").display().to_string(),
        ),
    ];
    let status = spawn(&o.script, &env, &log)?
        .wait()
        .map_err(|e| e.to_string())?;
    if !status.success() {
        let text = fs::read_to_string(&log).unwrap_or_default();
        return Err(format!(
            "planner replay failed ({}):\n{text}",
            exit_code(status)
        ));
    }
    parse_plan(&fs::read_to_string(&file).map_err(|e| e.to_string())?)
}

/// Entry point; returns the process exit code.
///
/// `--keep-going` (diagnostic only) keeps starting groups whose dependencies all
/// passed after a failure, to surface every independent failure in one run; the exit
/// status is still the earliest failure's.
pub fn main(args: &[String]) -> i32 {
    match drive(args) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("GATE ERROR: {e}");
            2
        }
    }
}

fn drive(args: &[String]) -> Result<i32, String> {
    let o = options(args)?;
    let work = o.scratch.join("gate");
    fs::create_dir_all(&work).map_err(|e| e.to_string())?;
    let groups = plan(&o, &work)?;
    let deps = dependencies(&groups)?;
    let history = o
        .history
        .as_ref()
        .and_then(|p| fs::read_to_string(p).ok())
        .map(|t| read_history(&t))
        .unwrap_or_default();
    let prio = priorities(&weights(&groups, &history), &deps);
    let total: usize = groups.iter().map(|g| g.labels.len()).sum();
    say(&format!(
        "GATE: {} suites in {} groups, up to {} lanes",
        total,
        groups.len(),
        o.lanes
    ));

    let started = Instant::now();
    let n = groups.len();
    let mut states = vec![State::Pending; n];
    let mut children: BTreeMap<usize, (Child, Instant)> = BTreeMap::new();
    let mut failure: Option<(usize, i32)> = None;
    let mut emitted = 0;
    let mut problems: Vec<String> = Vec::new();
    let mut all_rows = String::new();
    let paths = |i: usize| {
        (
            work.join(format!("{i:03}-{}.log", groups[i].name)),
            work.join(format!("{i:03}-{}.tsv", groups[i].name)),
        )
    };
    loop {
        while failure.is_none() || o.keep_going {
            let Some(i) = pick(
                &groups,
                &deps,
                &prio,
                &dependency_view(&states, o.keep_going),
                o.lanes,
            ) else {
                break;
            };
            let (log, tsv) = paths(i);
            // A private TMPDIR no longer than the serial `$RUN_SCRATCH/tmp`: suites bind
            // Unix sockets under it (SUN_LEN) and must not share fixed tempfile names.
            let tmp = o.scratch.join(format!("g{i:02}"));
            fs::create_dir(&tmp).map_err(|e| format!("{}: {e}", tmp.display()))?;
            let env = [
                ("NARWHAL_GATE_MODE", "exec".to_string()),
                ("NARWHAL_GATE_GROUP", groups[i].name.clone()),
                ("NARWHAL_GATE_SCRATCH", o.scratch.display().to_string()),
                ("NARWHAL_GATE_TMPDIR", tmp.display().to_string()),
                ("NARWHAL_TEST_TIMINGS_FILE", tsv.display().to_string()),
            ];
            let child = spawn(&o.script, &env, &log)?;
            say(&format!(
                "GATE: start {} ({} suites) at {}s",
                groups[i].name,
                groups[i].labels.len(),
                started.elapsed().as_secs()
            ));
            children.insert(i, (child, Instant::now()));
            states[i] = State::Running;
        }
        if children.is_empty() {
            break;
        }
        let mut finished = Vec::new();
        for (&i, (child, _)) in children.iter_mut() {
            if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
                finished.push((i, exit_code(status)));
            }
        }
        if finished.is_empty() {
            thread::sleep(Duration::from_millis(250));
            continue;
        }
        for (i, code) in finished {
            let (_, began) = children.remove(&i).unwrap();
            let (_, tsv) = paths(i);
            let rows = fs::read_to_string(&tsv)
                .map_err(|e| e.to_string())
                .and_then(|t| parse_rows(&t));
            let verdict = match &rows {
                Ok(rows) => verdict(&groups[i], code, rows),
                Err(e) => Some(format!("group {}: {e}", groups[i].name)),
            };
            let code = if verdict.is_some() && code == 0 {
                1
            } else {
                code
            };
            states[i] = State::Done(code);
            say(&format!(
                "GATE: done {} exit {} after {}s",
                groups[i].name,
                code,
                began.elapsed().as_secs()
            ));
            if let Some(v) = verdict {
                problems.push(v);
                if failure.is_none_or(|(f, _)| i < f) {
                    failure = Some((i, code));
                }
            }
        }
        // Emit, in file order, every finished group not preceded by a running one.
        while emitted < n {
            match states[emitted] {
                State::Done(_) => {
                    let (log, tsv) = paths(emitted);
                    let mut out = io::stdout().lock();
                    let _ = out.write_all(&fs::read(&log).unwrap_or_default());
                    let _ = out.flush();
                    drop(out);
                    let body = fs::read_to_string(&tsv).unwrap_or_default();
                    let rows: String = body.lines().skip(1).map(|l| format!("{l}\n")).collect();
                    append(&o.timings, &rows)?;
                    all_rows.push_str(&rows);
                    emitted += 1;
                }
                State::Pending
                    if failure.is_some() && !o.keep_going && blocked(&deps, &states, emitted) =>
                {
                    emitted += 1
                }
                _ => break,
            }
        }
    }
    let not_started: Vec<&str> = (0..n)
        .filter(|&i| states[i] == State::Pending)
        .map(|i| groups[i].name.as_str())
        .collect();
    for label in groups.iter().flat_map(|g| &g.skipped) {
        say(&format!("SKIPPED (lean profile): {label}"));
    }
    say(&format!(
        "GATE: wall {}s, {} groups finished, {} not started",
        started.elapsed().as_secs(),
        n - not_started.len(),
        not_started.len()
    ));
    if let Some(path) = &o.history {
        if failure.is_none() {
            if let Some(parent) = path.parent() {
                let _ = fs::create_dir_all(parent);
            }
            let _ = fs::write(path, format!("{HEADER}\n{all_rows}"));
        }
    }
    match failure {
        None => Ok(0),
        Some((_, code)) => {
            for p in &problems {
                eprintln!("GATE FAILURE: {p}");
            }
            if !not_started.is_empty() {
                eprintln!(
                    "GATE: not started after the failure: {}",
                    not_started.join(", ")
                );
            }
            Ok(code)
        }
    }
}

fn append(path: &Path, text: &str) -> Result<(), String> {
    let mut f = fs::OpenOptions::new()
        .append(true)
        .open(path)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    f.write_all(text.as_bytes()).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn g(name: &str, after: &[&str], uses: &[&str], n: usize) -> Group {
        Group {
            name: name.into(),
            after: after.iter().map(|s| s.to_string()).collect(),
            uses: uses.iter().map(|s| s.to_string()).collect(),
            labels: (0..n).map(|i| format!("{name} {i}")).collect(),
            skipped: Vec::new(),
        }
    }

    #[test]
    fn plan_keeps_profile_skips_apart_from_the_suites_it_runs() {
        let plan = "G\ta\t\t\nS\tx\nK\tskipped one\nG\tb\ta\t\nK\tskipped two\n";
        let groups = parse_plan(plan).unwrap();
        assert_eq!(groups[0].labels, vec!["x".to_owned()]);
        assert_eq!(groups[0].skipped, vec!["skipped one".to_owned()]);
        assert!(groups[1].labels.is_empty());
        assert_eq!(groups[1].skipped, vec!["skipped two".to_owned()]);
        assert!(parse_plan("K\torphan\n").is_err());
    }

    #[test]
    fn plan_parses_groups_and_refuses_malformed_input() {
        let plan = "G\ta\t\theavy\nS\tx\nS\tx\nG\tb\ta\t\nS\ty\n";
        let groups = parse_plan(plan).unwrap();
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].labels, ["x", "x"]);
        assert_eq!(groups[0].uses, ["heavy"]);
        assert_eq!(groups[1].after, ["a"]);
        for bad in [
            "S\tx\n",
            "G\ta\t\t\n",
            "G\ta\t\t\nS\tx\nG\ta\t\t\nS\ty\n",
            "G\tA\t\t\nS\tx\n",
            "G\ta\ta\t\nS\tx\n",
            "G\ta\t\t\nS\tx\ty\n",
            "",
        ] {
            assert!(parse_plan(bad).is_err(), "accepted {bad:?}");
        }
    }

    #[test]
    fn cycles_are_refused_and_undeclared_groups_constrain_nothing() {
        let ok = [g("a", &["absent"], &[], 1), g("b", &["a"], &[], 1)];
        assert_eq!(dependencies(&ok).unwrap(), vec![vec![], vec![0]]);
        let forward = [g("a", &["b"], &[], 1), g("b", &[], &[], 1)];
        assert_eq!(dependencies(&forward).unwrap(), vec![vec![1], vec![]]);
        let cycle = [g("a", &["b"], &[], 1), g("b", &["a"], &[], 1)];
        assert!(dependencies(&cycle).is_err());
    }

    #[test]
    fn scheduling_respects_dependencies_resources_lanes_and_criticality() {
        let groups = [
            g("a", &[], &["heavy"], 1),
            g("b", &[], &["heavy"], 1),
            g("c", &["a"], &[], 1),
            g("d", &[], &[], 1),
        ];
        let deps = dependencies(&groups).unwrap();
        let prio = priorities(&[10, 50, 100, 1], &deps);
        assert_eq!(prio, vec![110, 50, 100, 1]);
        let mut s = vec![State::Pending; 4];
        // c waits for a; a outranks b through c.
        assert_eq!(pick(&groups, &deps, &prio, &s, 4), Some(0));
        s[0] = State::Running;
        // b shares heavy with running a.
        assert_eq!(pick(&groups, &deps, &prio, &s, 4), Some(3));
        assert_eq!(pick(&groups, &deps, &prio, &s, 1), None);
        s[3] = State::Running;
        assert_eq!(pick(&groups, &deps, &prio, &s, 4), None);
        s[0] = State::Done(0);
        assert_eq!(pick(&groups, &deps, &prio, &s, 4), Some(2));
        s[0] = State::Done(1);
        assert_eq!(pick(&groups, &deps, &prio, &s, 4), Some(1));
    }

    #[test]
    fn a_solo_group_runs_alone_and_first_once_idle() {
        let groups = [
            g("a", &[], &[], 1),
            g("s", &[], &["solo"], 1),
            g("b", &[], &[], 1),
        ];
        let deps = dependencies(&groups).unwrap();
        let prio = priorities(&[1, 1, 100], &deps);
        let mut s = vec![State::Pending; 3];
        // Idle: the solo group goes first even though b is more critical.
        assert_eq!(pick(&groups, &deps, &prio, &s, 4), Some(1));
        s[1] = State::Running;
        // Nothing joins a running solo group.
        assert_eq!(pick(&groups, &deps, &prio, &s, 4), None);
        s[1] = State::Pending;
        s[2] = State::Running;
        // A solo group never joins running work; others still start.
        assert_eq!(pick(&groups, &deps, &prio, &s, 4), Some(0));
        s[0] = State::Running;
        assert_eq!(pick(&groups, &deps, &prio, &s, 4), None);
    }

    #[test]
    fn shared_holders_overlap_one_another_but_never_an_exclusive_holder() {
        assert!(conflicts("heavy", "heavy"));
        assert!(conflicts("heavy", "heavy:shared"));
        assert!(conflicts("heavy:shared", "heavy"));
        assert!(!conflicts("heavy:shared", "heavy:shared"));
        assert!(!conflicts("heavy:shared", "gui"));
        assert!(!conflicts("heavy", "heavy-shared"));
        let groups = [
            g("s1", &[], &["heavy:shared"], 1),
            g("s2", &[], &["heavy:shared", "gui"], 1),
            g("x", &[], &["heavy"], 1),
            g("d", &[], &["gui"], 1),
        ];
        let deps = dependencies(&groups).unwrap();
        let prio = priorities(&[1, 1, 100, 1], &deps);
        let mut s = vec![State::Pending; 4];
        // Idle: the most critical exclusive holder goes first and excludes both shared.
        assert_eq!(pick(&groups, &deps, &prio, &s, 4), Some(2));
        s[2] = State::Running;
        assert_eq!(pick(&groups, &deps, &prio, &s, 4), Some(3));
        s[3] = State::Running;
        assert_eq!(pick(&groups, &deps, &prio, &s, 4), None);
        s[2] = State::Done(0);
        // Shared holders join each other; s2 also needs gui, held by d.
        assert_eq!(pick(&groups, &deps, &prio, &s, 4), Some(0));
        s[0] = State::Running;
        assert_eq!(pick(&groups, &deps, &prio, &s, 4), None);
        s[3] = State::Done(0);
        assert_eq!(pick(&groups, &deps, &prio, &s, 4), Some(1));
        // A running shared holder keeps a pending exclusive holder out.
        let mut s = vec![State::Pending; 4];
        s[0] = State::Running;
        s[3] = State::Done(0);
        assert_eq!(pick(&groups, &deps, &prio, &s, 4), Some(1));
        s[1] = State::Running;
        assert_eq!(pick(&groups, &deps, &prio, &s, 4), None);
        for bad in [
            "G\ta\t\theavy,heavy:shared\nS\tx\n",
            "G\ta\t\tsolo:shared\nS\tx\n",
            "G\ta\t\t:shared\nS\tx\n",
        ] {
            assert!(parse_plan(bad).is_err(), "accepted {bad:?}");
        }
        assert!(parse_plan("G\ta\t\theavy:shared,gui\nS\tx\n").is_ok());
    }

    #[test]
    fn history_weights_follow_label_occurrences() {
        let h = read_history(&format!("{HEADER}\nx\t0\t5\ny\t0\t7\nx\t0\t9\n"));
        let groups = [g("a", &[], &[], 0), g("b", &[], &[], 0)];
        let mut groups = groups.to_vec();
        groups[0].labels = vec!["x".into()];
        groups[1].labels = vec!["y".into(), "x".into(), "z".into()];
        assert_eq!(weights(&groups, &h), vec![6, 8 + 10 + 2]);
    }

    #[test]
    fn verdict_requires_exactly_the_planned_suites() {
        let group = g("a", &[], &[], 2);
        let row = |i: usize, status| Row {
            label: format!("a {i}"),
            status,
        };
        assert_eq!(verdict(&group, 0, &[row(0, 0), row(1, 0)]), None);
        assert!(verdict(&group, 0, &[row(0, 0)]).is_some());
        assert!(verdict(&group, 0, &[row(1, 0), row(0, 0)]).is_some());
        assert!(verdict(&group, 0, &[row(0, 0), row(1, 3)]).is_some());
        assert!(verdict(&group, 7, &[row(0, 0), row(1, 7)])
            .unwrap()
            .contains("exit 7"));
        assert!(verdict(&group, 7, &[row(1, 7)])
            .unwrap()
            .contains("outside its plan"));
        assert!(parse_rows("x\t0\t1\n").is_err());
        assert_eq!(
            parse_rows(&format!("{HEADER}\na 0\t0\t3\n")).unwrap(),
            [row(0, 0)]
        );
    }

    #[test]
    fn keep_going_runs_dependents_of_a_failed_group() {
        let groups = vec![g("a", &[], &[], 1), g("b", &["a"], &[], 1)];
        let deps = vec![vec![], vec![0]];
        let prio = vec![1, 1];
        let s = vec![State::Done(1), State::Pending];
        assert_eq!(
            pick(&groups, &deps, &prio, &dependency_view(&s, false), 4),
            None
        );
        assert_eq!(
            pick(&groups, &deps, &prio, &dependency_view(&s, true), 4),
            Some(1)
        );
        // A running dependency still orders its dependents in both modes.
        let s = vec![State::Running, State::Pending];
        assert_eq!(
            pick(&groups, &deps, &prio, &dependency_view(&s, true), 4),
            None
        );
    }
}
