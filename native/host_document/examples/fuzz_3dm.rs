// SPDX-License-Identifier: GPL-3.0-or-later
//! Mutation fuzzer for the native .3dm read path (#1267): seeded byte mutations of the
//! repository's fixture files, each opened in its own child process with a memory and time
//! limit, so a crash, a hang or an unbounded allocation is classified instead of taking the
//! fuzzer down.
//!
//! ```text
//! cargo run --release --example fuzz_3dm -- run   <seed> <seconds> <out-dir>
//! cargo run --release --example fuzz_3dm -- counts <seed-index> <out-dir>
//! cargo run --release --example fuzz_3dm -- check <file.3dm>        (the child; exit 0 = opened or refused)
//! ```
//! `counts` is exhaustive, not random: at every offset of one seed the 4 bytes are replaced by
//! 0x10000000, so every element count in the file is once far too large.
//!
//! NARWHAL_FUZZ_MEMORY_KIB replaces the 4 GiB address-space limit of a child (`unlimited`
//! for an AddressSanitizer build, which reserves terabytes of address space).
//!
//! Needs the openNURBS glue (NARWHAL_OPENNURBS_TREE/BUILD). Findings are written to
//! `<out-dir>/<class>-<n>.3dm` (class: signal, timeout, oom). A refusal is NOT a finding.

use narwhal_host_document::{testing, Document};
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const MEMORY_LIMIT_KIB: &str = "4194304";
const TIME_LIMIT: Duration = Duration::from_secs(10);

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
}

/// One mutation of `seed`: bit flips, byte smashes, 32-bit length-field smashes (the
/// openNURBS chunk lengths), truncation, a duplicated or deleted span, or a splice.
fn mutate(seed: &[u8], rng: &mut Rng) -> Vec<u8> {
    let mut b = seed.to_vec();
    for _ in 0..1 + rng.below(4) {
        if b.is_empty() {
            break;
        }
        let at = rng.below(b.len());
        match rng.below(8) {
            0 => b[at] ^= 1 << rng.below(8),
            1 => b[at] = rng.next() as u8,
            2 | 3 => {
                let v: u32 = match rng.below(5) {
                    0 => 0,
                    1 => u32::MAX,
                    2 => 0x7fff_ffff,
                    3 => 0x8000_0000,
                    _ => rng.next() as u32,
                };
                for (i, x) in v.to_le_bytes().iter().enumerate() {
                    if at + i < b.len() {
                        b[at + i] = *x;
                    }
                }
            }
            4 => b.truncate(at),
            5 => {
                let len = 1 + rng.below(64).min(b.len() - at - 1);
                let span = b[at..at + len].to_vec();
                b.splice(at..at, span);
            }
            6 => {
                let len = 1 + rng.below(64).min(b.len() - at - 1);
                b.drain(at..at + len);
            }
            _ => {
                let from = rng.below(b.len());
                let len = 1 + rng.below(32).min(b.len() - from - 1);
                let span = b[from..from + len].to_vec();
                for (i, x) in span.iter().enumerate() {
                    if at + i < b.len() {
                        b[at + i] = *x;
                    }
                }
            }
        }
    }
    b
}

/// The child: open, then touch every object's exact data so lazy paths run too.
fn check(path: &Path) {
    match Document::open_3dm(path) {
        Ok(doc) => {
            for o in doc.objects() {
                let _ = doc.geometry_archive(o.id);
            }
            println!("opened: {} objects", doc.objects().count());
        }
        Err(e) => println!("refused: {e}"),
    }
}

enum Outcome {
    Fine,
    Signal(i32),
    Timeout,
    Oom,
    Other(i32),
}

/// The fixture files under version control, in a fixed order, after the written fixtures.
/// The working directory is `out`, so no folder name gets into a written file.
fn seeds() -> Vec<Vec<u8>> {
    let base = Path::new("seed.3dm");
    let mut seeds = Vec::new();
    for write in [
        testing::write_fixture,
        testing::write_audit_fixture,
        testing::write_structures_fixture,
    ] {
        write(base).unwrap();
        seeds.push(std::fs::read(base).unwrap());
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut files = Vec::new();
    for dir in [
        root.join("tests/fixtures"),
        root.join("../narwhal_host/tests/fixtures"),
    ] {
        for sub in std::fs::read_dir(dir).unwrap() {
            let sub = sub.unwrap().path();
            if sub.is_dir() {
                files.extend(std::fs::read_dir(sub).unwrap().map(|f| f.unwrap().path()));
            }
        }
    }
    files.retain(|f| f.extension().is_some_and(|e| e == "3dm"));
    files.sort();
    seeds.extend(files.iter().map(|f| std::fs::read(f).unwrap()));
    seeds
}

fn run_child(exe: &Path, file: &Path, memory: &str) -> Outcome {
    let mut child = Command::new("sh")
        .arg("-c")
        .arg(format!(
            "ulimit -c 0; ulimit -v {memory}; exec \"$0\" check \"$1\""
        ))
        .arg(exe)
        .arg(file)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn");
    let start = Instant::now();
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            let mut err = String::new();
            if let Some(mut e) = child.stderr.take() {
                use std::io::Read;
                let _ = e.read_to_string(&mut err);
            }
            return match (status.code(), status.signal()) {
                (Some(0), _) => Outcome::Fine,
                (_, Some(sig)) => Outcome::Signal(sig),
                (Some(_), _) if err.contains("memory allocation") || err.contains("bad_alloc") => {
                    Outcome::Oom
                }
                (Some(c), _) => Outcome::Other(c),
                _ => Outcome::Other(-1),
            };
        }
        if start.elapsed() > TIME_LIMIT {
            let _ = child.kill();
            let _ = child.wait();
            return Outcome::Timeout;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let counts = match args.first().map(String::as_str) {
        Some("check") => return check(Path::new(&args[1])),
        Some("run") => false,
        Some("counts") => true,
        _ => panic!(
            "usage: fuzz_3dm run <seed> <seconds> <out-dir> | counts <seed-index> <out-dir> \
             | check <file>"
        ),
    };
    assert!(
        narwhal_host_document::opennurbs_available(),
        "openNURBS glue required"
    );
    let seed: u64 = args[1].parse().unwrap();
    let budget = if counts {
        Duration::MAX
    } else {
        Duration::from_secs(args[2].parse().unwrap())
    };
    let out = PathBuf::from(args.last().unwrap());
    std::fs::create_dir_all(&out).unwrap();
    let exe = std::env::current_exe().unwrap();
    std::env::set_current_dir(&out).unwrap();
    let memory =
        std::env::var("NARWHAL_FUZZ_MEMORY_KIB").unwrap_or_else(|_| MEMORY_LIMIT_KIB.into());
    let seeds = seeds();
    let probe = PathBuf::from("probe.3dm");
    let mut rng = Rng(seed | 1);
    let (mut runs, mut found) = (0u64, 0u32);
    let start = Instant::now();
    while start.elapsed() < budget {
        let bytes = if counts {
            let mut bytes = seeds[seed as usize].clone();
            let at = runs as usize;
            let Some(field) = bytes.get_mut(at..at + 4) else {
                break;
            };
            field.copy_from_slice(&0x1000_0000u32.to_le_bytes());
            bytes
        } else {
            mutate(&seeds[rng.below(seeds.len())], &mut rng)
        };
        std::fs::write(&probe, &bytes).unwrap();
        runs += 1;
        let class = match run_child(&exe, &probe, &memory) {
            Outcome::Fine => continue,
            Outcome::Signal(s) => format!("signal{s}"),
            Outcome::Timeout => "timeout".into(),
            Outcome::Oom => "oom".into(),
            Outcome::Other(c) => format!("exit{c}"),
        };
        found += 1;
        let name = PathBuf::from(format!("{class}-{runs}.3dm"));
        std::fs::write(&name, &bytes).unwrap();
        println!("FINDING {class} run {runs}: {}", name.display());
    }
    println!(
        "done: {runs} inputs of {} seeds in {:?}, {found} findings",
        seeds.len(),
        start.elapsed()
    );
}
