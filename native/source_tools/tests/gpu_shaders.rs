//! Backend-portable GPU shader sources.
//!
//! Every application shader is declared through Blender's create-info API (typed
//! push constants, vertex inputs, stage interfaces and fragment outputs) and its GLSL
//! bodies live as data files in `narwhal3d/shaders/`. Blender cross-compiles those bodies
//! for other GPU backends, which only works when the bodies use none of the legacy GLSL
//! declarations or builtins that the create-info replaces. This suite holds that:
//!
//! * no legacy qualifier, builtin, version or layout directive in any body;
//! * every data file is loaded by the application and every loaded name exists;
//! * the native painter's two copies are byte-for-byte the data files, and every name
//!   its create-info declares is used by the body it compiles.

use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn shaders() -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = fs::read_dir(root().join("narwhal3d/shaders"))
        .expect("narwhal3d/shaders")
        .map(|e| e.unwrap().path())
        .map(|p| {
            let name = p.file_name().unwrap().to_string_lossy().into_owned();
            (name, fs::read_to_string(&p).unwrap())
        })
        .collect();
    out.sort();
    out
}

fn words(text: &str) -> BTreeSet<&str> {
    text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .filter(|w| !w.is_empty())
        .collect()
}

/// GLSL with `/* */` and `//` comments removed, so prose cannot hide or fake a token.
fn code(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while !rest.is_empty() {
        if let Some(r) = rest.strip_prefix("/*") {
            rest = r.find("*/").map_or("", |i| &r[i + 2..]);
        } else if let Some(r) = rest.strip_prefix("//") {
            rest = r.find('\n').map_or("", |i| &r[i..]);
        } else {
            let c = rest.chars().next().unwrap();
            out.push(c);
            rest = &rest[c.len_utf8()..];
        }
    }
    out
}

/// Words a create-info body must not contain: these are declared by the create-info
/// (or are legacy builtins) and do not survive translation to other GPU backends.
const LEGACY: &[&str] = &[
    "attribute",
    "varying",
    "uniform",
    "in",
    "out",
    "inout",
    "layout",
    "precision",
    "version",
    "extension",
    "gl_FragColor",
    "gl_FragData",
    "gl_ModelViewProjectionMatrix",
    "gl_ModelViewMatrix",
    "gl_ProjectionMatrix",
    "gl_Vertex",
    "gl_MultiTexCoord0",
    "gl_TexCoord",
    "texture2D",
    "texture2DLod",
    "textureCube",
    "shadow2D",
];

/// Legacy-construct problems in one body (empty = portable).
fn legacy_problems(name: &str, text: &str) -> Vec<String> {
    let body = code(text);
    let w = words(&body);
    let mut out: Vec<String> = LEGACY
        .iter()
        .filter(|t| w.contains(**t))
        .map(|t| format!("{name}: legacy GLSL `{t}`"))
        .collect();
    if body.contains('#') {
        out.push(format!("{name}: preprocessor directive"));
    }
    out
}

#[test]
fn bodies_use_no_legacy_glsl() {
    let all = shaders();
    assert!(all.len() >= 11, "shader data files missing: {all:?}");
    let problems: Vec<String> = all
        .iter()
        .flat_map(|(n, t)| legacy_problems(n, t))
        .collect();
    assert!(problems.is_empty(), "{problems:#?}");
}

#[test]
fn legacy_check_rejects_each_legacy_form() {
    // A check that cannot fail is not a check: every form must be caught in code and
    // ignored only inside comments.
    for t in LEGACY {
        assert!(
            !legacy_problems("x", &format!("void main(){{ {t} ; }}")).is_empty(),
            "{t}"
        );
        assert!(legacy_problems("x", &format!("/* {t} */ void main(){{}}\n// {t}")).is_empty());
    }
    assert!(!legacy_problems("x", "#version 330\nvoid main(){}").is_empty());
}

/// Names passed to `glsl(...)` / `_glsl(...)` in the application package.
fn loaded_names() -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for file in ["ui.py", "grid_render.py", "extrude_preview.py"] {
        let text = fs::read_to_string(root().join("narwhal3d").join(file)).unwrap();
        for part in text.split("glsl('").skip(1) {
            out.insert(part[..part.find('\'').unwrap()].to_string());
        }
    }
    out
}

#[test]
fn every_data_file_is_loaded_and_every_load_exists() {
    let files: BTreeSet<String> = shaders().into_iter().map(|(n, _)| n).collect();
    assert_eq!(loaded_names(), files);
}

/// The raw-string body of `const char *... NAME = R"GLSL(...)GLSL";` or the plain
/// one-line literal `NAME =\n    "...";` in the native painter.
fn painter_string(painter: &str, name: &str) -> String {
    let at = painter
        .find(&format!("{name} ="))
        .unwrap_or_else(|| panic!("{name}"));
    let rest = &painter[at..];
    if let Some(i) = rest.find("R\"GLSL(").filter(|i| *i < 40) {
        let body = &rest[i + 7..];
        return body[..body.find(")GLSL\"").unwrap()].to_string();
    }
    let body = &rest[rest.find('"').unwrap() + 1..];
    body[..body.find("\";").unwrap()].to_string()
}

/// Every name the painter's create-info declares for `shader_fn`.
fn painter_declared(painter: &str, shader_fn: &str) -> Vec<String> {
    let at = painter.find(&format!("{shader_fn}()\n{{")).unwrap();
    let block = &painter[at..at + painter[at..].find("return shader;").unwrap()];
    let mut out = Vec::new();
    for line in block.lines() {
        let line = line.trim();
        let declares = [
            "push_constant(",
            "sampler(",
            "vertex_in(",
            "fragment_out(",
            ".smooth(",
            ".no_perspective(",
            ".flat(",
        ]
        .iter()
        .any(|k| line.contains(k));
        if declares {
            let q = line.rfind('"').unwrap();
            let p = line[..q].rfind('"').unwrap();
            out.push(line[p + 1..q].to_string());
        }
    }
    out
}

fn painter() -> String {
    fs::read_to_string(root().join("blender_patches/native_painter/wm_narwhal_painter.cc")).unwrap()
}

fn data(name: &str) -> String {
    fs::read_to_string(root().join("narwhal3d/shaders").join(name)).unwrap()
}

#[test]
fn native_painter_compiles_the_same_bodies() {
    let p = painter();
    for (constant, file) in [
        ("TONE_VERTEX", "icon_tone.vert.glsl"),
        ("TONE_FRAGMENT", "icon_tone.frag.glsl"),
        ("PROJECTED_VERTEX", "control_points.vert.glsl"),
        ("PROJECTED_FRAGMENT", "control_points.frag.glsl"),
    ] {
        assert_eq!(
            painter_string(&p, constant),
            data(file),
            "{constant} vs {file}"
        );
    }
}

/// Declared names no body of the shader uses (a renamed or dropped interface).
fn unused(declared: &[String], bodies: &[String]) -> Vec<String> {
    let all: String = bodies
        .iter()
        .map(|b| code(b))
        .collect::<Vec<_>>()
        .join("\n");
    let w = words(&all);
    declared
        .iter()
        .filter(|d| !w.contains(d.as_str()))
        .cloned()
        .collect()
}

#[test]
fn native_painter_interfaces_match_bodies() {
    let p = painter();
    for (shader_fn, files, count) in [
        (
            "tone_shader",
            ["icon_tone.vert.glsl", "icon_tone.frag.glsl"],
            9,
        ),
        (
            "projected_shader",
            ["control_points.vert.glsl", "control_points.frag.glsl"],
            11,
        ),
    ] {
        let declared = painter_declared(&p, shader_fn);
        assert_eq!(declared.len(), count, "{shader_fn}: {declared:?}");
        let bodies: Vec<String> = files.iter().map(|f| data(f)).collect();
        assert_eq!(
            unused(&declared, &bodies),
            Vec::<String>::new(),
            "{shader_fn}"
        );
    }
}

#[test]
fn interface_check_catches_a_renamed_varying() {
    let declared = painter_declared(&painter(), "projected_shader");
    let bodies = vec![
        data("control_points.vert.glsl").replace("v_arc", "v_arc2"),
        data("control_points.frag.glsl").replace("v_arc", "v_arc2"),
    ];
    assert_eq!(unused(&declared, &bodies), vec!["v_arc".to_string()]);
}

/// Last quoted string on a line (the declared name in a create-info call).
fn last_quoted(line: &str) -> Option<String> {
    let q = line.rfind(['"', '\''])?;
    let p = line[..q].rfind(['"', '\''])?;
    Some(line[p + 1..q].to_string())
}

/// (shader, declared names, bodies) for each create-info the application builds from
/// literal declarations: four in `ui.py`, and the grid (its uniforms come from `UNIFORMS`).
fn application_interfaces() -> Vec<(String, Vec<String>, Vec<String>)> {
    let mut out = Vec::new();
    for file in ["ui.py", "grid_render.py"] {
        let text = fs::read_to_string(root().join("narwhal3d").join(file)).unwrap();
        for part in text.split("GPUStageInterfaceInfo(").skip(1) {
            let end = ["create_from_info(", "return info"]
                .iter()
                .filter_map(|e| part.find(e))
                .min()
                .unwrap();
            let block = &part[..end];
            let mut declared: Vec<String> = block
                .lines()
                .filter(|l| {
                    [
                        "push_constant(",
                        "sampler(",
                        "vertex_in(",
                        "fragment_out(",
                        ".smooth(",
                        ".no_perspective(",
                        ".flat(",
                    ]
                    .iter()
                    .any(|k| l.contains(k))
                })
                .filter_map(last_quoted)
                .collect();
            let mut files: Vec<String> = block
                .split("glsl('")
                .skip(1)
                .map(|p| p[..p.find('\'').unwrap()].to_string())
                .collect();
            for (constant, stem) in [
                ("_AA_LINE_VERT_SRC", "aa_line"),
                ("_CP_VERT_SRC", "control_points"),
                ("VERTEX_SOURCE", "grid"),
            ] {
                if block.contains(&format!("vertex_source({constant})")) {
                    files.push(format!("{stem}.vert.glsl"));
                    files.push(format!("{stem}.frag.glsl"));
                }
            }
            if block.contains("for kind, name in UNIFORMS") {
                let table = &text[text.find("UNIFORMS = (").unwrap()..];
                let table = &table[..table.find("\n)").unwrap()];
                for pair in table.split("('").skip(1) {
                    let name = pair.split('\'').nth(2).unwrap();
                    declared.push(name.to_string());
                }
            }
            let bodies = files.iter().map(|f| data(f)).collect();
            out.push((files.join("+"), declared, bodies));
        }
    }
    out
}

#[test]
fn application_interfaces_match_bodies() {
    let found = application_interfaces();
    let mut seen: Vec<(String, usize)> =
        found.iter().map(|(n, d, _)| (n.clone(), d.len())).collect();
    seen.sort();
    assert_eq!(
        seen,
        [
            ("aa_line.vert.glsl+aa_line.frag.glsl", 10),
            ("control_points.vert.glsl+control_points.frag.glsl", 11),
            ("grid.vert.glsl+grid.frag.glsl", 15),
            ("icon_tone.vert.glsl+icon_tone.frag.glsl", 9),
            ("picture.vert.glsl+picture.frag.glsl", 6),
        ]
        .map(|(n, c)| (n.to_string(), c))
    );
    for (name, declared, bodies) in found {
        assert_eq!(unused(&declared, &bodies), Vec::<String>::new(), "{name}");
    }
}
