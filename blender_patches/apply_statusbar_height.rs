//! Apply the opt-in 37-logical-pixel statusbar patch to Blender 5.2.2.
//! Argument is Blender's `source/blender` directory (contains `editors/`).
//! Compile with `rustc +1.95.0 --edition 2024`; no external crates or Python required.
//!
//! Validates every anchor before writing any file, is idempotent on already-patched
//! source, and supports `--check` for read-only provenance verification.
use std::{
    env, fs,
    path::{Path, PathBuf},
};

const RELATIVE: &str = "editors/screen/screen_edit.cc";

const INCLUDE_OLD: &str = "#include <cmath>\n#include <cstring>\n";
const INCLUDE_NEW: &str = "#include <cmath>\n#include <cstdlib>\n#include <cstring>\n";

const HELPER_OLD: &str =
    "static void screen_global_statusbar_area_refresh(wmWindow *win, bScreen *screen)\n";
const HELPER_NEW: &str = concat!(
    "static short narwhal_statusbar_fixed_height()\n",
    "{\n",
    "  const char *defer = std::getenv(\"NARWHAL3D_DEFER_FIRST_PRESENT\");\n",
    "  const char *height = std::getenv(\"NARWHAL3D_STATUSBAR_HEIGHT\");\n",
    "  if (defer == nullptr || std::strcmp(defer, \"1\") != 0 || height == nullptr ||\n",
    "      std::strcmp(height, \"37\") != 0)\n",
    "  {\n",
    "    return short(0.85f * screen_global_header_size());\n",
    "  }\n",
    "\n",
    "  /* Global bottom-area geometry adds one boundary pixel unit to its content height.\n",
    "   * Convert the requested scaled content height back to Blender's logical short size. */\n",
    "  const int desired_physical = int(std::round(37.0f * UI_SCALE_FAC));\n",
    "  return short(std::round((desired_physical - U.pixelsize) / UI_SCALE_FAC));\n",
    "}\n",
    "\n",
    "static void screen_global_statusbar_area_refresh(wmWindow *win, bScreen *screen)\n",
);

const SIZE_OLD: &str = "  const short size_max = 0.85f * screen_global_header_size();\n";
const SIZE_NEW: &str = "  const short size_max = narwhal_statusbar_fixed_height();\n";

const BOUNDS_OLD: &str = "  if (area->global->cur_fixed_height != height_cur) {\n";
const BOUNDS_NEW: &str = concat!(
    "  /* Statusbar bounds may change after creation when its requested size or DPI changes. */\n",
    "  if (space_type == SPACE_STATUSBAR &&\n",
    "      (area->global->size_min != height_min || area->global->size_max != height_max))\n",
    "  {\n",
    "    area->global->size_min = height_min;\n",
    "    area->global->size_max = height_max;\n",
    "    screen->do_refresh = true;\n",
    "  }\n",
    "\n",
    "  if (area->global->cur_fixed_height != height_cur) {\n",
);

const EDITS: [(&str, &str, &str); 4] = [
    (RELATIVE, INCLUDE_OLD, INCLUDE_NEW),
    (RELATIVE, HELPER_OLD, HELPER_NEW),
    (RELATIVE, SIZE_OLD, SIZE_NEW),
    (RELATIVE, BOUNDS_OLD, BOUNDS_NEW),
];

fn regular(path: &Path) -> Result<(), String> {
    let meta = fs::symlink_metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if !meta.is_file() || meta.file_type().is_symlink() {
        return Err(format!("not a regular source: {}", path.display()));
    }
    Ok(())
}

/// Validate all anchors before writing; return changed paths relative to `root`.
fn apply(root: &Path, check: bool) -> Result<Vec<&'static str>, String> {
    let path = root.join(RELATIVE);
    regular(&path)?;
    let original = fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut text = original.clone();
    for (_, old, new) in EDITS {
        let count = text.matches(new).count();
        if count == 1 && text.matches(old).count() == new.matches(old).count() {
            continue;
        }
        if count != 0 || text.matches(old).count() != 1 {
            let first_line = old.lines().next().unwrap_or("");
            return Err(format!(
                "statusbar-height patch anchor mismatch: {RELATIVE}: {first_line}"
            ));
        }
        text = text.replacen(old, new, 1);
    }
    if text == original {
        return Ok(Vec::new());
    }
    if check {
        return Err(format!(
            "installed provenance requires the current statusbar patch in source: {RELATIVE}"
        ));
    }
    fs::write(&path, text).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(vec![RELATIVE])
}

fn parse_args(args: &[String]) -> Result<(PathBuf, bool), String> {
    let mut source: Option<PathBuf> = None;
    let mut check = false;
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--check" => check = true,
            "--source" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "missing value for --source".to_string())?;
                if source.is_some() {
                    return Err("duplicate source argument".to_string());
                }
                source = Some(PathBuf::from(value));
            }
            other if other.starts_with('-') => {
                return Err(format!("unknown argument: {other}"));
            }
            other => {
                if source.is_some() {
                    return Err(format!("unexpected argument: {other}"));
                }
                source = Some(PathBuf::from(other));
            }
        }
    }
    let root = source.ok_or_else(|| {
        "usage: apply_statusbar_height SOURCE/source/blender [--check]".to_string()
    })?;
    Ok((root, check))
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    let (root, check) = match parse_args(&args) {
        Ok(parsed) => parsed,
        Err(err) => {
            eprintln!("{err}");
            std::process::exit(2);
        }
    };
    match apply(&root, check) {
        Ok(changed) => {
            for path in changed {
                println!("patched: {path}");
            }
        }
        Err(err) => {
            eprintln!("statusbar-height: {err}");
            std::process::exit(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static NEXT_ID: AtomicUsize = AtomicUsize::new(0);

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(prefix: &str) -> Self {
            let path = env::temp_dir().join(format!(
                "{prefix}-{}-{}",
                std::process::id(),
                NEXT_ID.fetch_add(1, Ordering::Relaxed)
            ));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    // Independent Blender 5.2.2 sizing excerpts with minimal stand-ins for window geometry.
    // Keep the upstream anchors here, rather than assembling fixtures from EDITS.
    const FIXTURE: &str = r#"#include <cmath>
#include <cstring>
#include <iostream>
#include <vector>

float ui_scale = 1.0f;
#define UI_SCALE_FAC ui_scale
struct { int pixelsize = 1; } U;
enum eSpace_Type { SPACE_TOPBAR, SPACE_STATUSBAR };
enum GlobalAreaAlign { GLOBAL_AREA_ALIGN_TOP, GLOBAL_AREA_ALIGN_BOTTOM };
constexpr int SCREENFULL = 1, SCREEN_COLLAPSE_STATUSBAR = 2;
struct rcti { int xmin = 0, xmax = 1000, ymin = 0, ymax = 800; };
struct ScrGlobalAreaData {
  short size_max = 0, size_min = 0, cur_fixed_height = 0;
  GlobalAreaAlign align = GLOBAL_AREA_ALIGN_TOP;
};
struct ScrArea {
  eSpace_Type spacetype;
  ScrGlobalAreaData *global = nullptr;
  rcti rect;
};
struct ScrAreaMap { std::vector<ScrArea> areabase; };
struct wmWindow {
  ScrAreaMap global_areas;
  ~wmWindow() { for (auto &area : global_areas.areabase) delete area.global; }
};
struct bScreen { int state = 0, flag = 0; bool do_refresh = false; };
template<typename T> T *MEM_new(const char *) { return new T; }
void *WM_window_get_active_scene(wmWindow *) { return nullptr; }
void screen_area_spacelink_add(void *, ScrArea *, eSpace_Type) {}
void WM_window_rect_calc(wmWindow *, rcti *rect) { *rect = rcti{}; }
int ED_area_headersize() { return int(26.0f * UI_SCALE_FAC); }
void screen_area_set_geometry_rect(ScrArea *area, const rcti *rect) { area->rect = *rect; }
ScrArea *screen_area_create_with_geometry(ScrAreaMap *map, const rcti *rect, eSpace_Type type)
{
  map->areabase.push_back({type, nullptr, *rect});
  return &map->areabase.back();
}

static void screen_global_area_refresh(wmWindow *win,
                                       bScreen *screen,
                                       const eSpace_Type space_type,
                                       GlobalAreaAlign align,
                                       const rcti *rect,
                                       const short height_cur,
                                       const short height_min,
                                       const short height_max)
{
  /* Full-screens shouldn't have global areas. Don't touch them. */
  if (screen->state == SCREENFULL) {
    return;
  }

  ScrArea *area = nullptr;
  for (ScrArea &area_iter : win->global_areas.areabase) {
    if (area_iter.spacetype == space_type) {
      area = &area_iter;
      break;
    }
  }

  if (area) {
    screen_area_set_geometry_rect(area, rect);
  }
  else {
    area = screen_area_create_with_geometry(&win->global_areas, rect, space_type);
    screen_area_spacelink_add(WM_window_get_active_scene(win), area, space_type);

    /* Data specific to global areas. */
    area->global = MEM_new<ScrGlobalAreaData>(__func__);
    area->global->size_max = height_max;
    area->global->size_min = height_min;
    area->global->align = align;
  }

  if (area->global->cur_fixed_height != height_cur) {
    /* Refresh layout if size changes. */
    area->global->cur_fixed_height = height_cur;
    screen->do_refresh = true;
  }
}

static int screen_global_header_size()
{
  return int(ceilf(ED_area_headersize() / UI_SCALE_FAC));
}

static void screen_global_topbar_area_refresh(wmWindow *win, bScreen *screen)
{
  const short size = screen_global_header_size();
  rcti rect;

  /* Use content rect to account for CSD, converted to inclusive bounds for area geometry. */
  WM_window_rect_calc(win, &rect);
  rect.xmax -= 1;
  rect.ymin = (rect.ymax - 1) - size;
  rect.ymax -= 1;

  screen_global_area_refresh(
      win, screen, SPACE_TOPBAR, GLOBAL_AREA_ALIGN_TOP, &rect, size, size, size);
}

static void screen_global_statusbar_area_refresh(wmWindow *win, bScreen *screen)
{
  const short size_min = 1;
  const short size_max = 0.85f * screen_global_header_size();
  const short size = (screen->flag & SCREEN_COLLAPSE_STATUSBAR) ? size_min : size_max;
  rcti rect;

  /* Use content rect to account for CSD, converted to inclusive bounds for area geometry. */
  WM_window_rect_calc(win, &rect);
  rect.xmax -= 1;
  rect.ymax = rect.ymin + size_max;

  screen_global_area_refresh(
      win, screen, SPACE_STATUSBAR, GLOBAL_AREA_ALIGN_BOTTOM, &rect, size, size_min, size_max);
}
"#;

    const HARNESS: &str = r#"
int main(int argc, char **argv)
{
  if (argc != 4) return 2;
  ui_scale = std::strtof(argv[1], nullptr);
  U.pixelsize = std::atoi(argv[2]);
  const bool collapsed = std::atoi(argv[3]);
  wmWindow win;
  bScreen screen;
  screen.flag = collapsed ? SCREEN_COLLAPSE_STATUSBAR : 0;
  screen_global_statusbar_area_refresh(&win, &screen);
  auto &area = win.global_areas.areabase.front();
  auto &g = *area.global;
  std::cout << g.size_max << ' ' << g.size_min << ' ' << g.cur_fixed_height << ' '
            << screen.do_refresh << ' ' << area.rect.ymax << ' ' << g.align << ' ';
  screen.do_refresh = false;
  screen_global_statusbar_area_refresh(&win, &screen);
  std::cout << screen.do_refresh << ' ';

  // A pre-existing area must acquire new bounds, even while collapsed.
  g.size_max = 7;
  g.size_min = 2;
  screen_global_statusbar_area_refresh(&win, &screen);
  std::cout << g.size_max << ' ' << g.size_min << ' ' << screen.do_refresh << ' '
            << g.cur_fixed_height << ' ';
  screen.flag ^= SCREEN_COLLAPSE_STATUSBAR;
  screen_global_statusbar_area_refresh(&win, &screen);
  std::cout << g.cur_fixed_height << ' ';

  wmWindow top;
  bScreen top_screen;
  screen_global_topbar_area_refresh(&top, &top_screen);
  auto &top_global = *top.global_areas.areabase.front().global;
  std::cout << top_global.cur_fixed_height << ' ';
  top_global.size_max = 99;
  top_screen.do_refresh = false;
  screen_global_topbar_area_refresh(&top, &top_screen);
  std::cout << top_global.size_max << ' ' << top_screen.do_refresh << ' ';

  wmWindow full;
  bScreen full_screen;
  full_screen.state = SCREENFULL;
  screen_global_statusbar_area_refresh(&full, &full_screen);
  std::cout << full.global_areas.areabase.size() << ' '
            << screen_global_header_size() << '\n';
}
"#;

    fn write_fixture(root: &Path, text: &str) -> PathBuf {
        let path = root.join(RELATIVE);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, text).unwrap();
        path
    }

    fn has_cxx() -> bool {
        Command::new("c++")
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success())
    }

    fn require_cxx_or_skip() -> bool {
        if has_cxx() {
            return true;
        }
        #[cfg(unix)]
        panic!("c++ compiler is required on Unix for statusbar-height C++ fixture tests");
        #[cfg(not(unix))]
        {
            eprintln!("skipping C++ fixture test on non-Unix host without c++ compiler");
            false
        }
    }

    fn compile_fixture(root: &Path, text: &str, name: &str) -> PathBuf {
        let source = root.join(format!("{name}.cc"));
        let binary = root.join(name);
        fs::write(&source, format!("{text}{HARNESS}")).unwrap();
        let out = Command::new("c++")
            .args(["-std=c++17", "-Wall", "-Wextra", "-Werror"])
            .arg(&source)
            .arg("-o")
            .arg(&binary)
            .output()
            .expect("failed to execute c++");
        assert!(
            out.status.success(),
            "fixture compilation failed:\n{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        binary
    }

    #[derive(Clone, Copy)]
    struct RunOpts<'a> {
        defer: Option<&'a str>,
        height: Option<&'a str>,
        scale: f64,
        pixels: i32,
        collapsed: bool,
        ready: Option<&'a str>,
        watchdog: Option<&'a str>,
    }

    impl Default for RunOpts<'_> {
        fn default() -> Self {
            Self {
                defer: Some("1"),
                height: Some("37"),
                scale: 1.0,
                pixels: 1,
                collapsed: false,
                ready: None,
                watchdog: None,
            }
        }
    }

    fn run_native(binary: &Path, opts: RunOpts<'_>) -> Vec<i32> {
        let mut cmd = Command::new(binary);
        cmd.arg(format!("{}", opts.scale))
            .arg(format!("{}", opts.pixels))
            .arg(if opts.collapsed { "1" } else { "0" });
        for (key, value) in [
            ("NARWHAL3D_DEFER_FIRST_PRESENT", opts.defer),
            ("NARWHAL3D_STATUSBAR_HEIGHT", opts.height),
            ("NARWHAL3D_UI_READY", opts.ready),
            ("NARWHAL3D_PRESENT_WATCHDOG", opts.watchdog),
        ] {
            cmd.env_remove(key);
            if let Some(v) = value {
                cmd.env(key, v);
            }
        }
        let out = cmd.output().expect("failed to run compiled fixture");
        assert!(
            out.status.success(),
            "fixture failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let stdout = String::from_utf8_lossy(&out.stdout);
        let values: Vec<i32> = stdout
            .split_whitespace()
            .map(|tok| tok.parse::<i32>().expect("integer output"))
            .collect();
        assert_eq!(values.len(), 17, "unexpected output: {stdout}");
        values
    }

    fn check_behavior(
        binary: &Path,
        stock_binary: &Path,
        opts: RunOpts<'_>,
    ) -> Result<Vec<i32>, String> {
        let values = run_native(binary, opts);
        let active = opts.defer == Some("1") && opts.height == Some("37");
        let maximum = if active {
            let desired = (37.0 * opts.scale + 0.5).floor() as i32;
            let max = ((desired - opts.pixels) as f64 / opts.scale + 0.5).floor() as i32;
            let physical = (values[0] as f64 * opts.scale + 0.5).floor() as i32 + opts.pixels;
            if (physical - desired).abs() > 1 {
                return Err(format!(
                    "physical {physical} != desired {desired} (scale={} pixels={})",
                    opts.scale, opts.pixels
                ));
            }
            max
        } else {
            run_native(stock_binary, opts)[0]
        };
        let current = if opts.collapsed { 1 } else { maximum };
        let toggled = if opts.collapsed { maximum } else { 1 };
        let expected_head = vec![
            maximum, 1, current, 1, maximum, 1, 0, maximum, 1, 1, current, toggled,
        ];
        if values[..12] != expected_head[..] {
            return Err(format!(
                "head mismatch: actual={:?} expected={:?}",
                &values[..12],
                expected_head
            ));
        }
        let expected_tail = vec![values[16], 99, 0, 0, values[16]];
        if values[12..] != expected_tail[..] {
            return Err(format!(
                "tail mismatch: actual={:?} expected={:?}",
                &values[12..],
                expected_tail
            ));
        }
        Ok(values)
    }

    #[test]
    fn apply_idempotence_and_only_target_file() {
        let tmp = TempDir::new("narwhal-statusbar-idem");
        let path = write_fixture(&tmp.0, FIXTURE);
        let neighbor = path.with_file_name("area.cc");
        fs::write(&neighbor, "unchanged").unwrap();

        assert!(apply(&tmp.0, true).is_err());
        assert_eq!(apply(&tmp.0, false).unwrap(), vec![RELATIVE]);
        let once = fs::read(&path).unwrap();
        let stamp = fs::metadata(&path).unwrap().modified().unwrap();

        assert_eq!(apply(&tmp.0, true).unwrap(), Vec::<&str>::new());
        assert_eq!(apply(&tmp.0, false).unwrap(), Vec::<&str>::new());
        assert_eq!(fs::read(&path).unwrap(), once);
        assert_eq!(fs::metadata(&path).unwrap().modified().unwrap(), stamp);
        assert_eq!(fs::read_to_string(&neighbor).unwrap(), "unchanged");

        let begin = FIXTURE
            .find("static void screen_global_topbar_area_refresh")
            .unwrap();
        let end = FIXTURE
            .find("static void screen_global_statusbar_area_refresh")
            .unwrap();
        let once_str = String::from_utf8(once).unwrap();
        assert!(once_str.contains(&FIXTURE[begin..end]));
    }

    #[test]
    fn all_anchor_failures_leave_fixture_untouched() {
        let base_tmp = TempDir::new("narwhal-statusbar-patched");
        let base_path = write_fixture(&base_tmp.0, FIXTURE);
        apply(&base_tmp.0, false).unwrap();
        let patched = fs::read_to_string(&base_path).unwrap();

        for (_, old, new) in EDITS {
            let cases = [
                FIXTURE.replacen(old, "", 1),
                format!("{FIXTURE}{old}"),
                format!("{patched}{new}"),
            ];
            for text in cases {
                let tmp = TempDir::new("narwhal-statusbar-fail");
                let path = write_fixture(&tmp.0, &text);
                let err = apply(&tmp.0, false).unwrap_err();
                assert!(
                    err.contains("anchor mismatch"),
                    "expected anchor mismatch, got: {err}"
                );
                assert_eq!(fs::read_to_string(&path).unwrap(), text);
            }
        }
    }

    #[test]
    fn partial_application_resumes() {
        let base_tmp = TempDir::new("narwhal-statusbar-ref");
        let base_path = write_fixture(&base_tmp.0, FIXTURE);
        apply(&base_tmp.0, false).unwrap();
        let expected = fs::read_to_string(&base_path).unwrap();

        let tmp = TempDir::new("narwhal-statusbar-partial");
        let partial = FIXTURE.replacen(INCLUDE_OLD, INCLUDE_NEW, 1);
        let path = write_fixture(&tmp.0, &partial);
        assert_eq!(apply(&tmp.0, false).unwrap(), vec![RELATIVE]);
        assert_eq!(fs::read_to_string(&path).unwrap(), expected);
    }

    #[test]
    fn cli_arg_parsing_and_check_mode() {
        let tmp = TempDir::new("narwhal-statusbar-cli");
        write_fixture(&tmp.0, FIXTURE);
        let root_str = tmp.0.to_string_lossy().into_owned();

        // Missing args or unknown flags rejected.
        assert!(parse_args(&[]).is_err());
        assert!(parse_args(&["--unknown".into()]).is_err());
        assert!(parse_args(&["--source".into()]).is_err());

        // Both positional and --source forms parse cleanly.
        assert_eq!(
            parse_args(&[root_str.clone()]).unwrap(),
            (tmp.0.clone(), false)
        );
        assert_eq!(
            parse_args(&["--source".into(), root_str.clone()]).unwrap(),
            (tmp.0.clone(), false)
        );
        assert_eq!(
            parse_args(&[root_str.clone(), "--check".into()]).unwrap(),
            (tmp.0.clone(), true)
        );

        // --check refuses unpatched source without writing.
        assert!(apply(&tmp.0, true).is_err());
        assert_eq!(fs::read_to_string(tmp.0.join(RELATIVE)).unwrap(), FIXTURE);

        // Apply, then --check and second apply succeed with no changes.
        assert_eq!(apply(&tmp.0, false).unwrap(), vec![RELATIVE]);
        assert!(apply(&tmp.0, true).unwrap().is_empty());
        assert!(apply(&tmp.0, false).unwrap().is_empty());
    }

    #[test]
    fn exact_environment_gate() {
        if !require_cxx_or_skip() {
            return;
        }
        let tmp = TempDir::new("narwhal-statusbar-env");
        let path = write_fixture(&tmp.0, FIXTURE);
        apply(&tmp.0, false).unwrap();
        let patched = fs::read_to_string(&path).unwrap();
        let binary = compile_fixture(&tmp.0, &patched, "statusbar");
        let stock = compile_fixture(
            &tmp.0,
            &FIXTURE.replacen(
                "#include <cstring>",
                "#include <cstring>\n#include <cstdlib>",
                1,
            ),
            "stock",
        );

        for defer in [
            None,
            Some(""),
            Some("0"),
            Some("1"),
            Some("10"),
            Some("1extra"),
            Some("true"),
            Some(" 1"),
        ] {
            for height in [
                None,
                Some(""),
                Some("36"),
                Some("37"),
                Some("38"),
                Some("037"),
                Some("37px"),
                Some("37.0"),
                Some("37 "),
            ] {
                let opts = RunOpts {
                    defer,
                    height,
                    ..RunOpts::default()
                };
                check_behavior(&binary, &stock, opts).unwrap_or_else(|e| {
                    panic!("defer={defer:?} height={height:?}: {e}");
                });
            }
        }
    }

    #[test]
    fn scaled_height_and_collapsed_refresh() {
        if !require_cxx_or_skip() {
            return;
        }
        let tmp = TempDir::new("narwhal-statusbar-scale");
        let path = write_fixture(&tmp.0, FIXTURE);
        apply(&tmp.0, false).unwrap();
        let patched = fs::read_to_string(&path).unwrap();
        let binary = compile_fixture(&tmp.0, &patched, "statusbar");
        let stock = compile_fixture(
            &tmp.0,
            &FIXTURE.replacen(
                "#include <cstring>",
                "#include <cstring>\n#include <cstdlib>",
                1,
            ),
            "stock",
        );

        // Binary-exact scales make the independent rounding oracle unambiguous.
        for scale in [
            0.5, 0.625, 0.75, 0.875, 1.0, 1.125, 1.25, 1.5, 1.75, 2.0, 2.5, 3.0,
        ] {
            for pixels in [1, 2] {
                for collapsed in [false, true] {
                    check_behavior(
                        &binary,
                        &stock,
                        RunOpts {
                            scale,
                            pixels,
                            collapsed,
                            ..RunOpts::default()
                        },
                    )
                    .unwrap();
                    check_behavior(
                        &binary,
                        &stock,
                        RunOpts {
                            defer: None,
                            scale,
                            pixels,
                            collapsed,
                            ..RunOpts::default()
                        },
                    )
                    .unwrap();
                }
            }
        }
        assert_eq!(
            check_behavior(&binary, &stock, RunOpts::default()).unwrap()[0],
            36
        );
    }

    #[test]
    fn presentation_release_does_not_change_height() {
        if !require_cxx_or_skip() {
            return;
        }
        let tmp = TempDir::new("narwhal-statusbar-release");
        let path = write_fixture(&tmp.0, FIXTURE);
        apply(&tmp.0, false).unwrap();
        let patched = fs::read_to_string(&path).unwrap();
        let binary = compile_fixture(&tmp.0, &patched, "statusbar");
        let stock = compile_fixture(
            &tmp.0,
            &FIXTURE.replacen(
                "#include <cstring>",
                "#include <cstring>\n#include <cstdlib>",
                1,
            ),
            "stock",
        );

        for ready in [None, Some("0"), Some("1")] {
            for watchdog in [None, Some("0"), Some("1")] {
                check_behavior(
                    &binary,
                    &stock,
                    RunOpts {
                        ready,
                        watchdog,
                        ..RunOpts::default()
                    },
                )
                .unwrap();
            }
        }
    }

    #[test]
    fn mutations_are_rejected_by_behavior_checks() {
        if !require_cxx_or_skip() {
            return;
        }
        let tmp = TempDir::new("narwhal-statusbar-mut");
        let path = write_fixture(&tmp.0, FIXTURE);
        apply(&tmp.0, false).unwrap();
        let patched = fs::read_to_string(&path).unwrap();
        let binary = compile_fixture(&tmp.0, &patched, "statusbar");
        let stock = compile_fixture(
            &tmp.0,
            &FIXTURE.replacen(
                "#include <cstring>",
                "#include <cstring>\n#include <cstdlib>",
                1,
            ),
            "stock",
        );

        let mutations: [(&str, &str, &str, RunOpts<'_>); 8] = [
            (
                "missing app gate",
                "std::strcmp(defer, \"1\") != 0",
                "false",
                RunOpts {
                    defer: Some("0"),
                    ..RunOpts::default()
                },
            ),
            (
                "missing height gate",
                "std::strcmp(height, \"37\") != 0",
                "false",
                RunOpts {
                    height: Some("38"),
                    ..RunOpts::default()
                },
            ),
            (
                "missing boundary correction",
                "desired_physical - U.pixelsize",
                "desired_physical",
                RunOpts::default(),
            ),
            (
                "truncate normalized height",
                "std::round((desired_physical - U.pixelsize) / UI_SCALE_FAC)",
                "((desired_physical - U.pixelsize) / UI_SCALE_FAC)",
                RunOpts {
                    scale: 1.5,
                    ..RunOpts::default()
                },
            ),
            (
                "stale bounds",
                "area->global->size_max = height_max;",
                "area->global->size_max = 7;",
                RunOpts {
                    collapsed: true,
                    ..RunOpts::default()
                },
            ),
            (
                "topbar bounds changed",
                "space_type == SPACE_STATUSBAR &&",
                "true &&",
                RunOpts::default(),
            ),
            (
                "collapsed minimum changed",
                "const short size_min = 1;",
                "const short size_min = 2;",
                RunOpts {
                    collapsed: true,
                    ..RunOpts::default()
                },
            ),
            (
                "stock fallback changed",
                "return short(0.85f * screen_global_header_size());",
                "return 36;",
                RunOpts {
                    defer: None,
                    ..RunOpts::default()
                },
            ),
        ];

        for (index, (label, old, new, opts)) in mutations.into_iter().enumerate() {
            let text = if label == "stale bounds" {
                let pos = patched.rfind(old).expect("stale bounds anchor");
                let mut mutated = String::with_capacity(patched.len() + new.len());
                mutated.push_str(&patched[..pos]);
                mutated.push_str(new);
                mutated.push_str(&patched[pos + old.len()..]);
                mutated
            } else {
                assert_eq!(patched.matches(old).count(), 1, "mutation anchor: {label}");
                patched.replacen(old, new, 1)
            };
            let mutated_bin = compile_fixture(&tmp.0, &text, &format!("mutation_{index}"));
            assert!(
                check_behavior(&mutated_bin, &stock, opts).is_err(),
                "mutation escaped behavior check: {label}"
            );
            check_behavior(&binary, &stock, opts).unwrap();
        }
    }
}
