//! Parallel shards of one document validation (BH-0017).
//!
//! Shards are fresh processes of the same worker, inside its process group and under its
//! limits; each re-reads and re-checks the whole candidate and runs the identical proofs.
//! They only report outcomes: the worker alone digests, accounts and publishes.
use serde_json::{Map, Value, json};
use std::{
    fs::File,
    io::{self, Write},
    path::{Path, PathBuf},
    process::{Child, Command, ExitStatus, Stdio},
};

const MAX_SHARDS: usize = 4;
const SHARD_ENV: &str = "NARWHAL_DOCUMENT_SHARD";
const PROGRESS_FILE: &str = "validation-progress";
const REPORT_PREFIX: &str = "NARWHAL-DOCUMENT-WORKER ";

/// Shards for `records` pending masters: one per four cores, or none when serial.
pub(crate) fn plan(cores: usize, records: usize, command: &[String]) -> usize {
    let count = MAX_SHARDS.min(cores / 4).min(records);
    let python = command.first().is_some_and(|executable| {
        let name = Path::new(executable).file_name().unwrap_or_default();
        name.to_string_lossy().starts_with("python")
    });
    if count >= 2 && cfg!(unix) && python {
        count
    } else {
        0
    }
}

/// Exactly one shard wins each record (exclusive create).
pub(crate) fn claim(root: &Path, record: usize, shard: usize) -> io::Result<bool> {
    let mut options = File::options();
    options.write(true).create_new(true);
    match options.open(root.join(format!("claim-{record}"))) {
        Ok(mut file) => write!(file, "{shard}").map(|()| true),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(false),
        Err(e) => Err(e),
    }
}

pub(crate) struct Shards {
    root: PathBuf,
    count: usize,
    processes: Vec<Child>,
    reports: Vec<Value>,
}
impl Shards {
    pub(crate) fn start(
        root: PathBuf,
        count: usize,
        command: &[String],
        environment: &[(String, String)],
    ) -> io::Result<Self> {
        // Constructed first, so a failed spawn still stops and cleans the earlier shards.
        let mut shards = Self {
            root,
            count,
            processes: Vec::new(),
            reports: Vec::new(),
        };
        for index in 0..count {
            let output = File::create(shards.root.join(format!("shard-{index}.out")))?;
            let child = Command::new(&command[0])
                .args(&command[1..])
                .envs(environment.iter().map(|(name, value)| (name, value)))
                .env(SHARD_ENV, format!("{index}/{count}"))
                .stdin(Stdio::null())
                .stdout(output)
                .spawn()?;
            shards.processes.push(child);
        }
        Ok(shards)
    }

    /// The claiming shard's result for this record and its canonical master's path, or
    /// `{"error"}`. The first call waits for every shard.
    pub(crate) fn outcome(&mut self, record: usize, object_id: &str) -> Value {
        while self.reports.len() < self.count {
            match self.collect(self.reports.len()) {
                Ok(report) => self.reports.push(report),
                Err(status) => self.crash(self.reports.len(), status),
            }
        }
        let claimed = std::fs::read_to_string(self.root.join(format!("claim-{record}"))).ok();
        let shard = claimed.and_then(|text| text.parse::<usize>().ok());
        let Some((shard, report)) = shard.and_then(|i| Some((i, self.reports.get(i)?))) else {
            let error = self
                .reports
                .iter()
                .find_map(|report| report["error"].as_str());
            let missing = format!("no validation shard checked master {object_id}");
            return json!({"error": error.unwrap_or(&missing)});
        };
        match report["records"].get(object_id) {
            Some(result) => {
                let folder = self.root.join(format!("validated-shard-{shard}"));
                json!({"result": result, "path": folder.join(format!("{object_id}.brep"))})
            }
            None => {
                let missing = format!("validation shard did not check master {object_id}");
                json!({"error": report["error"].as_str().unwrap_or(&missing)})
            }
        }
    }

    /// A shard's report, its printed refusal as `{"error"}`, or (Err) a crash: a shard that
    /// died without either is a validator failure, never a geometry refusal.
    fn collect(&mut self, shard: usize) -> Result<Value, Option<ExitStatus>> {
        let status = self.processes[shard].wait().map_err(|_| None)?;
        let report = std::fs::read(self.root.join(format!("shard-{shard}.json")))
            .ok()
            .and_then(|data| serde_json::from_slice::<Map<String, Value>>(&data).ok());
        if let (true, Some(report)) = (status.success(), report) {
            return Ok(report.into());
        }
        let output =
            std::fs::read(self.root.join(format!("shard-{shard}.out"))).unwrap_or_default();
        String::from_utf8_lossy(&output)
            .lines()
            .rev()
            .find_map(|line| line.strip_prefix(REPORT_PREFIX))
            .and_then(|text| serde_json::from_str::<Value>(text).ok())
            .and_then(|report| Some(json!({"error": report["error"].as_str()?})))
            .ok_or(Some(status))
    }

    /// End this worker the way the shard ended, with the shard's object as its own
    /// progress, so the parent sees the same signal (a resource failure) and retries.
    fn crash(&mut self, shard: usize, status: Option<ExitStatus>) -> ! {
        let progress = self.root.join(PROGRESS_FILE);
        let _ = std::fs::copy(self.root.join(format!("{PROGRESS_FILE}-{shard}")), progress);
        let described = status.map_or("unknown status".into(), |status| status.to_string());
        eprintln!("validation shard ended without a report: {described}");
        self.stop();
        #[cfg(unix)]
        if let Some(number) = status.and_then(|s| std::os::unix::process::ExitStatusExt::signal(&s))
        {
            unsafe extern "C" {
                fn signal(number: i32, handler: usize) -> usize;
                fn raise(number: i32) -> i32;
            }
            // SAFETY: plain C calls; 0 is SIG_DFL. This process is ending deliberately.
            unsafe {
                signal(number, 0);
                raise(number);
            }
        }
        // SAFETY: `_exit` ends the process without running host finalizers, as a crash would.
        unsafe extern "C" {
            fn _exit(code: i32) -> !;
        }
        unsafe { _exit(70) }
    }

    fn stop(&mut self) {
        for process in &mut self.processes {
            let _ = process.kill();
            let _ = process.wait();
        }
    }
}
impl Drop for Shards {
    /// Stop every shard and remove its scratch: Save packs this root afterwards.
    fn drop(&mut self) {
        self.stop();
        for index in 0..self.count {
            let _ = std::fs::remove_dir_all(self.root.join(format!("validated-shard-{index}")));
            for name in [
                format!("shard-{index}.json"),
                format!("shard-{index}.out"),
                format!("{PROGRESS_FILE}-{index}"),
            ] {
                let _ = std::fs::remove_file(self.root.join(name));
            }
        }
        for entry in std::fs::read_dir(&self.root)
            .into_iter()
            .flatten()
            .flatten()
        {
            if entry.file_name().to_string_lossy().starts_with("claim-") {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn folder(name: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!("nw-shards-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        path
    }
    fn shell(script: &str) -> Vec<String> {
        ["/bin/sh", "-c", script].map(str::to_owned).to_vec()
    }

    #[test]
    fn the_plan_is_one_shard_per_four_cores_up_to_four() {
        let python = ["/rt/python3.13".to_owned()];
        for (cores, records, expected) in [
            (1, 9, 0),
            (7, 9, 0),
            (8, 9, 2),
            (16, 3, 3),
            (64, 99, 4),
            (64, 1, 0),
        ] {
            assert_eq!(plan(cores, records, &python), expected, "{cores} {records}");
        }
        assert_eq!(plan(64, 99, &["/rt/host-app".to_owned()]), 0);
    }

    #[test]
    fn outcomes_follow_the_claim_and_scratch_is_removed() {
        let root = folder("outcomes");
        let script = format!(
            "cd '{}'; case $NARWHAL_DOCUMENT_SHARD in \
             0/2) printf '{{\"records\":{{\"a\":{{\"identity\":true}}}}}}' > shard-0.json;; \
             1/2) test \"$WITNESS\" = w && echo 'NARWHAL-DOCUMENT-WORKER {{\"error\":\"bad b\"}}'; exit 1;; esac",
            root.display()
        );
        assert!(claim(&root, 0, 0).unwrap() && !claim(&root, 0, 1).unwrap());
        assert!(claim(&root, 1, 1).unwrap());
        let environment = [("WITNESS".to_owned(), "w".to_owned())];
        let mut shards = Shards::start(root.clone(), 2, &shell(&script), &environment).unwrap();
        let a = shards.outcome(0, "a");
        assert_eq!(a["result"], json!({"identity": true}));
        assert_eq!(a["path"], json!(root.join("validated-shard-0/a.brep")));
        assert_eq!(shards.outcome(1, "b"), json!({"error": "bad b"}));
        assert_eq!(
            shards.outcome(0, "z"),
            json!({"error": "validation shard did not check master z"})
        );
        // No shard claimed record 7: the refusal any shard printed explains it.
        assert_eq!(shards.outcome(7, "c"), json!({"error": "bad b"}));
        std::fs::create_dir(root.join("validated-shard-1")).unwrap();
        drop(shards);
        assert_eq!(std::fs::read_dir(&root).unwrap().count(), 0);
    }

    #[test]
    fn a_zero_exit_without_a_report_or_a_signal_is_a_crash_not_a_refusal() {
        use std::os::unix::process::ExitStatusExt;
        let root = folder("crash");
        let script = format!(
            "case $NARWHAL_DOCUMENT_SHARD in 0/3) ;; 1/3) kill -SEGV $$;; \
             2/3) echo '{{\"records\":{{}}}}' > '{}/shard-2.json'; exit 3;; esac",
            root.display()
        );
        let mut shards = Shards::start(root, 3, &shell(&script), &[]).unwrap();
        let status = |shards: &mut Shards, i| shards.collect(i).unwrap_err().unwrap();
        assert_eq!(status(&mut shards, 0).code(), Some(0));
        assert_eq!(status(&mut shards, 1).signal(), Some(11));
        assert_eq!(
            status(&mut shards, 2).code(),
            Some(3),
            "a report from a failed shard"
        );
    }

    #[test]
    fn closing_stops_running_shards() {
        let root = folder("close");
        let shards = Shards::start(root, 2, &shell("exec sleep 600"), &[]).unwrap();
        let ids: Vec<_> = shards.processes.iter().map(Child::id).collect();
        drop(shards);
        for id in ids {
            assert!(!Path::new(&format!("/proc/{id}")).exists());
        }
    }
}
