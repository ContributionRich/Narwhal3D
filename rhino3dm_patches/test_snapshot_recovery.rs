//! Standalone bounded actual-host qualification. Run with rustc --test; no crates.
//! Required env: SNAPSHOT_ROOT, SNAPSHOT_SDK (disposable kept build), SNAPSHOT_OUTPUT.
//! Mutates ONLY the disposable SDK source; restores/rebuilds even on assertion panic.
use std::{
    env, fs,
    path::PathBuf,
    process::{Command, Output},
};
struct Harness {
    root: PathBuf,
    sdk: PathBuf,
    out: PathBuf,
    python: PathBuf,
    source: PathBuf,
    original: String,
}
impl Harness {
    fn command(&self, program: &str, args: &[&str], seconds: u32) -> Output {
        Command::new("timeout")
            .args(["-k", "5s", &format!("{seconds}s"), program])
            .args(args)
            .env(
                "PYTHONPATH",
                format!("{}:{}", self.out.display(), self.sdk.join("site").display()),
            )
            .env("RHINO3DM_JOBS", "2")
            .output()
            .unwrap()
    }
    fn record(&self, label: &str, o: &Output) {
        let mut bytes = o.stdout.clone();
        bytes.extend(&o.stderr);
        fs::write(self.out.join(format!("{label}.log")), bytes).unwrap();
    }
    fn rebuild(&self, label: &str) {
        let o = self.command(
            self.root
                .join("rhino3dm_patches/build_rhino3dm.sh")
                .to_str()
                .unwrap(),
            &[
                "--rebuild",
                "--jobs",
                "2",
                "--out",
                self.sdk.to_str().unwrap(),
            ],
            180,
        );
        self.record(label, &o);
        assert!(o.status.success(), "build failure is not a kill: {label}");
    }
    fn abi(&self, label: &str, red: bool) {
        let o=self.command(self.python.to_str().unwrap(),&["-B","-c","import gc,rhino3dm as r,rhino3dm._rhino3dm as n,_snapshot_abi_tests as t; d=r.File3dm(); d.Strings['unicode']='Ω snapshot'; t.run(d,n.__file__); del d; gc.collect(); t.after_destroy(); print('PASS actual ABI')"],30);
        self.result(label, o, red);
    }
    fn result(&self, label: &str, o: Output, red: bool) {
        self.record(label, &o);
        let text = String::from_utf8_lossy(&o.stderr);
        if red {
            assert!(
                o.status.code() == Some(1) && text.contains("AssertionError:"),
                "not assertion RED: {label}: {text}"
            );
        } else {
            assert!(o.status.success(), "not GREEN: {label}: {text}");
        }
        println!("{label}: {}", if red { "assertion RED" } else { "GREEN" });
    }
    fn compile(&self, bounds: bool) {
        let mut args = vec![
            "-std=c++17".to_string(),
            "-O2".into(),
            "-shared".into(),
            "-fPIC".into(),
            "-fvisibility=hidden".into(),
            format!(
                "-I{}",
                self.root
                    .join("tools/cpython-3.13-include/python3.13")
                    .display()
            ),
        ];
        let name = if bounds { "bounds" } else { "abi" };
        if bounds {
            args.extend([
                format!("-I{}", self.sdk.join("tree/src/bindings").display()),
                format!(
                    "-I{}",
                    self.sdk.join("tree/src/lib/pybind11/include").display()
                ),
            ]);
        }
        args.push(
            self.root
                .join(format!("rhino3dm_patches/test_snapshot_{name}.cpp"))
                .display()
                .to_string(),
        );
        if bounds {
            args.extend(["-Wl,--exclude-libs,ALL".into(), "-Wl,--start-group".into()]);
            for file in [
                "libopennurbsStatic.a",
                "android_uuid/libandroid_uuid.a",
                "freetype263/libopennurbs_public_freetype.a",
                "zlib/libzlib.a",
            ] {
                args.push(format!(
                    "/var/tmp/nw-document-observer/on-observe-pic/{file}"
                ));
            }
            args.extend(["-Wl,--end-group".into(), "-lpthread".into()]);
        } else {
            args.push("-ldl".into());
        }
        args.extend([
            "-o".into(),
            self.out
                .join(format!("_snapshot_{name}_tests.so"))
                .display()
                .to_string(),
        ]);
        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
        let o = self.command("g++", &refs, 120);
        self.record(&format!("compile-{name}"), &o);
        assert!(o.status.success(), "C++ compile failed");
    }
    fn bounds(&self, label: &str, red: bool) {
        self.compile(true);
        let o=self.command(self.python.to_str().unwrap(),&["-B","-c","import resource; resource.setrlimit(resource.RLIMIT_AS,(1536*1024*1024,1536*1024*1024)); import _snapshot_bounds_tests as t; t.run(); print('PASS bounds and exact archive')"],30);
        self.result(label, o, red);
    }
    fn mutate(&self, old: &str, new: &str) {
        assert_eq!(self.original.matches(old).count(), 1, "mutation anchor");
        fs::write(&self.source, self.original.replacen(old, new, 1)).unwrap();
    }
}
#[test]
fn actual_snapshot_recovery() {
    let root = PathBuf::from(env::var("SNAPSHOT_ROOT").expect("SNAPSHOT_ROOT"));
    let sdk = PathBuf::from(env::var("SNAPSHOT_SDK").expect("SNAPSHOT_SDK"));
    let out = PathBuf::from(env::var("SNAPSHOT_OUTPUT").expect("SNAPSHOT_OUTPUT"));
    assert!(
        !sdk.starts_with(&root) && !out.starts_with(&root),
        "scratch must be outside project"
    );
    fs::create_dir_all(&out).unwrap();
    let source = sdk.join("tree/src/bindings/bnd_narwhal_snapshot.cpp");
    let h = Harness {
        python: root.join("tools/blender-5.2.2-linux-x64/5.2/python/bin/python3.13"),
        original: fs::read_to_string(&source).unwrap(),
        source,
        root,
        sdk,
        out,
    };
    let result = std::panic::catch_unwind(|| {
        h.compile(false);
        h.abi("abi-control", false);
        h.bounds("bounds-control", false);
        for (label, old, new) in [
            (
                "null-arguments",
                "if (!file3dm || !sink) return E_ARGUMENT;",
                "if (!file3dm || !sink) return E_NOT_FILE3DM;",
            ),
            (
                "no-gil",
                "if (!PyGILState_Check()) return E_GIL;",
                "if (!PyGILState_Check()) return 0;",
            ),
            (
                "wrong-type",
                "if (!pybind11::isinstance<BND_ONXModel>(handle)) return E_NOT_FILE3DM;",
                "if (!pybind11::isinstance<BND_ONXModel>(handle)) return 0;",
            ),
            (
                "null-holder",
                "if (!value.value_ptr() || !value.holder_constructed()) return E_NOT_FILE3DM;",
                "if (!value.value_ptr() || !value.holder_constructed()) return 0;",
            ),
            ("sink-interruption", "== 0 ? 0 : E_SINK;", "== 0 ? 0 : 0;"),
        ] {
            h.mutate(old, new);
            h.rebuild(&format!("build-{label}"));
            h.abi(label, true);
            fs::write(&h.source, &h.original).unwrap();
        }
        for (label, old, new) in [
            (
                "aggregate-before-production",
                "Archive archive(budget < max_section ? budget : max_section);",
                "Archive archive(max_section);",
            ),
            (
                "zero-budget",
                "if (!budget) return E_LIMIT;",
                "if (!budget) { Archive one(1); value.Write(one); return E_LIMIT; }",
            ),
            (
                "overflow",
                "if (position > limit || size > limit - static_cast<size_t>(position)) {",
                "if (position > limit || size > limit - static_cast<size_t>(position)) { if (size == static_cast<size_t>(-1)) return 1;",
            ),
        ] {
            h.mutate(old, new);
            h.bounds(label, true);
            fs::write(&h.source, &h.original).unwrap();
        }
    });
    fs::write(&h.source, &h.original).unwrap();
    h.rebuild("restored-build");
    h.abi("abi-restored", false);
    h.bounds("bounds-restored", false);
    if let Err(panic) = result {
        std::panic::resume_unwind(panic);
    }
}
