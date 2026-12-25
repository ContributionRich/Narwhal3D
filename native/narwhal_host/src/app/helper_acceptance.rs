//! Native draw-layer witnesses. These do not require a Blender process or a window.
use super::*;
use crate::{document, preview, tess};

fn triangle() -> tess::Shaded {
    tess::Shaded {
        positions: vec![[-100., -100., 0.], [100., -100., 0.], [0., 100., 0.]],
        normals: vec![[0., 0., 1.]; 3],
        triangles: vec![[0, 1, 2]],
        owner: vec![0],
        tint: vec![None],
        ..Default::default()
    }
}

#[test]
fn active_helpers_are_not_saved_but_persistent_curve_and_point_are() {
    let mut a = tests::app();
    tests::typed(&mut a, "Line\n0,0,0\n4,0,0\n");
    assert_eq!(a.scene.doc.objects.len(), 1);
    // A real document point, not a point-shaped helper. Both must survive saving.
    a.scene.doc.objects.push(document::Object {
        id: [87; 16],
        color: [20, 40, 60, 255],
        geometry: Geometry::Point([2., 3., 0.]),
    });
    // Build authority after both persistent objects exist.
    a.history.authority = None;
    a.ensure_authority().unwrap();
    tests::typed(&mut a, "Text\n2,3,0\nPersistent annotation\n");
    assert_eq!(a.scene.doc.objects.len(), 3);
    let before: Vec<_> = a
        .scene
        .doc
        .objects
        .iter()
        .map(|o| {
            (
                o.id,
                a.history
                    .authority
                    .as_ref()
                    .unwrap()
                    .doc
                    .geometry_archive(narwhal_host_document::Id(o.id))
                    .unwrap(),
            )
        })
        .collect();
    let history_before = a.history.authority.as_ref().unwrap().doc.undo_count();
    a.scene.set_preview(triangle());
    a.hud.marks.preview.push([(20., 20.), (80., 80.)]);
    a.hud.marks.snap = Some(((40., 40.), "End"));
    a.hud.marks.hover.push([(30., 30.), (50., 50.)]);
    a.hud
        .marks
        .gumball
        .push(([1., 0., 0., 1.], [(60., 60.), (90., 60.)]));
    assert!(!a.scene.preview.triangles.is_empty());
    let dir = std::env::temp_dir().join(format!("nw-helpers-save-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("active.3dm");
    a.save_file(Some(path.clone()), true).unwrap();
    let reopened = narwhal_host_document::Document::open_3dm(&path).unwrap();
    assert_eq!(reopened.object_ids().len(), before.len());
    for (id, archive) in before {
        assert_eq!(
            reopened
                .geometry_archive(narwhal_host_document::Id(id))
                .unwrap(),
            archive
        );
    }
    assert_eq!(
        a.history.authority.as_ref().unwrap().doc.undo_count(),
        history_before
    );
    assert!(
        !a.scene.preview.triangles.is_empty(),
        "save must not quietly cancel preview to pass"
    );
    a.scene.set_preview(Default::default());
    assert!(a.scene.preview.triangles.is_empty());
    assert!(a.scene.preview_dirty);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn helpers_do_not_become_document_picks_and_gumball_has_its_own_picker() {
    let mut a = tests::app();
    a.scene.camera_mut().set_named("Top");
    let cam = *a.scene.camera();
    let pos = crate::snap::project(&cam, [0., 0., 0.]).unwrap();
    assert!(
        crate::pick::pick_face(&cam, &triangle(), pos.0, pos.1).is_some(),
        "fixture must cover click"
    );
    a.scene.set_preview(triangle());
    assert_eq!(a.scene.pick(pos.0, pos.1), None);
    let widget = crate::gumball::widget(&cam, [0., 0., 0.]).unwrap();
    let strokes = crate::gumball::strokes(&cam, &widget);
    assert!(strokes
        .iter()
        .any(|(_, lines, solids)| !lines.is_empty() || !solids.is_empty()));
    // Search the actual handle geometry, rather than assuming a special center hit.
    let hit = widget
        .handles
        .iter()
        .flat_map(|h| &h.polylines)
        .flat_map(|l| l.windows(2))
        .find_map(|p| {
            let q = [0, 1, 2].map(|k| (p[0][k] + p[1][k]) * 0.5);
            let (x, y) = crate::snap::project(&cam, q)?;
            crate::gumball::pick(&cam, &widget, [x, y]).map(|_| (x, y))
        })
        .expect("at least one real handle hit");
    assert_eq!(a.scene.pick(hit.0, hit.1), None);
}

#[test]
fn measured_overlay_kinds_each_reach_native_draw_encoding() {
    use crate::ui::Marks;
    let mut a = tests::app();
    a.hud.marks = Marks::default();
    let encode = |a: &mut App| {
        a.hud
            .encode(640, 400, &mut |s: &str, _| s.len() as f64 * 7.)
            .unwrap()
    };
    let baseline = encode(&mut a);
    let source_callbacks: std::collections::BTreeSet<_> =
        narwhal_ui_core::draw_handlers::DRAW_HANDLERS
            .iter()
            .filter(|d| matches!(d.group, "preview" | "snap" | "point" | "gumball"))
            .map(|d| d.callback)
            .collect();
    assert_eq!(
        source_callbacks,
        [
            "draw_cplane_grid",
            "draw_rendered_pictures",
            "draw_command_preview",
            "draw_curves",
            "draw_ground_shadow",
            "draw_snap_marker",
            "draw_point_markers",
            "draw_picture_ghost",
            "draw_gumball"
        ]
        .into_iter()
        .collect(),
        "source draw inventory changed: qualify a native path for each new kind"
    );
    // Measured from HostUi::Marks and the Blender draw-handler/preview sources.
    // Grid and shaded previews use Renderer, not these pixel-space marks.
    for kind in [
        "rubber_band",
        "gumball",
        "snap",
        "grips",
        "control_polygon",
        "subobject",
        "hover",
        "annotation_label",
        "viewport_title",
    ] {
        a.hud.marks = Marks::default();
        match kind {
            "rubber_band" => a.hud.marks.preview.push([(20., 20.), (80., 80.)]),
            "gumball" => a
                .hud
                .marks
                .gumball
                .push(([1., 0., 0., 1.], [(20., 20.), (80., 80.)])),
            "snap" => a.hud.marks.snap = Some(((40., 40.), "End")),
            "grips" => a.hud.marks.points.push(((40., 40.), [1.; 4], 0)),
            "control_polygon" => a.hud.marks.polygon.push((
                [0., 0., 640., 300.],
                vec![Some((20., 20.)), Some((80., 80.))],
            )),
            "subobject" => a.hud.marks.parts.push([(20., 20.), (80., 80.)]),
            "hover" => a.hud.marks.hover.push([(20., 20.), (80., 80.)]),
            "annotation_label" => {
                a.hud
                    .marks
                    .labels
                    .push(((40., 40.), [1.; 4], "annotation".into()))
            }
            "viewport_title" => {
                a.hud.marks.views.push(([0., 0., 640., 300.], "Top".into()));
                a.hud.marks.active_view = Some(0);
            }
            _ => unreachable!(),
        }
        assert_ne!(encode(&mut a), baseline, "missing native draw path: {kind}");
    }
    // The production wrapper replaces an active preview and reports its removal.
    let mut layer = preview::TransientPreview::default();
    assert!(layer.replace(triangle()));
    assert!(!layer.triangles.is_empty());
    assert!(layer.replace(Default::default()));
    assert!(!layer.replace(Default::default()));
}

#[test]
fn shaded_transient_preview_reaches_gpu_and_clears_without_document_edits() {
    use crate::render::Gpu;
    let mut a = tests::app();
    a.scene.active = 0;
    a.scene.views[0].camera.set_named("Top");
    a.scene.views[0].mode = Mode::Shaded;
    a.scene.views[0]
        .camera
        .zoom_extents([-10., -10., 0.], [10., 10., 0.]);
    let gpu = Gpu::new(None, Gpu::instance()).expect("offscreen GPU adapter");
    let (_, _, before) = a.scene.capture(&gpu, 0).unwrap();
    a.scene.set_preview(triangle());
    let (_, _, during) = a.scene.capture(&gpu, 0).unwrap();
    assert!(
        before
            .chunks_exact(4)
            .zip(during.chunks_exact(4))
            .filter(|(a, b)| a != b)
            .count()
            > 100,
        "active shaded preview must actually draw"
    );
    assert!(a.scene.doc.objects.is_empty());
    a.scene.set_preview(Default::default());
    let (_, _, after) = a.scene.capture(&gpu, 0).unwrap();
    assert_eq!(before, after, "removing helper restores the same viewport");
}

#[test]
fn live_picture_ghost_is_textured_on_top_disposable_and_uses_the_commit_rectangle() {
    use crate::render::{Gpu, Offscreen, Renderer};
    let mut a = tests::app();
    a.scene.active = 0;
    a.scene.maximize(true);
    a.scene.camera_mut().set_named("Top");
    a.scene
        .camera_mut()
        .zoom_extents([-8., -8., 0.], [8., 8., 0.]);
    // A real exact box occludes the Picture plane. Ordinary depth-tested image
    // drawing cannot satisfy the legacy always-on-top ghost contract.
    tests::typed(&mut a, "Box\n-10,-10,2\n10,10,2\n1\n");
    assert_eq!(a.scene.doc.objects.len(), 1);
    let dir = std::env::temp_dir().join(format!("nw-picture-ghost-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let image_path = dir.join("source.png");
    std::fs::write(
        &image_path,
        document::encode_png(2, 1, &[255, 0, 255, 255, 255, 0, 255, 255]).unwrap(),
    )
    .unwrap();
    let gpu = Gpu::new(None, Gpu::instance()).expect("offscreen adapter");
    let mut renderer = Renderer::new(&gpu, crate::render::viewport_format(&gpu));
    let target = Offscreen::new(&gpu, tests::W, tests::H);
    renderer.mode = Mode::Shaded;
    a.scene.upload(&gpu, &mut renderer);
    let shot = |a: &App, r: &mut Renderer| {
        a.scene.upload_previews(&gpu, r);
        r.draw(
            &gpu,
            a.scene.camera(),
            &target.color_view,
            &target.depth_view,
        );
        target.read(&gpu)
    };
    let before = shot(&a, &mut renderer);
    a.begin_picture(image_path).unwrap();
    a.picture_point([0., 0., 0.]);
    let move_to = |a: &mut App, p| {
        let (x, y) = crate::snap::project(a.scene.camera(), p).unwrap();
        a.cursor(x, y);
    };
    move_to(&mut a, [4., 2., 0.]);
    let first = a.scene.picture_preview.clone().expect("live image ghost");
    for (got, expected) in first.corners.iter().flatten().zip(
        [[0., 0., 0.], [4., 0., 0.], [4., 2., 0.], [0., 2., 0.]]
            .iter()
            .flatten(),
    ) {
        assert!((got - expected).abs() < 1e-12);
    }
    assert_eq!(a.scene.doc.objects.len(), 1);
    let during = shot(&a, &mut renderer);
    let pixel = |p, bytes: &[u8]| {
        let (x, y) = crate::snap::project(a.scene.camera(), p).unwrap();
        let k = (y as usize * tests::W as usize + x as usize) * 4;
        bytes[k..k + 3].to_vec()
    };
    assert_ne!(pixel([2., 1., 0.], &before), pixel([2., 1., 0.], &during));
    let magenta = pixel([2., 1., 0.], &during);
    assert!(
        magenta[0] > 240 && magenta[1] < 15 && magenta[2] > 240,
        "actual texture above occluder: {magenta:?}"
    );
    assert!(
        !a.hud.marks.preview.is_empty(),
        "outline uses native overlay encoding"
    );
    let pick_at = crate::snap::project(a.scene.camera(), [2., 1., 0.]).unwrap();
    assert_eq!(
        a.scene.pick(pick_at.0, pick_at.1).unwrap().object,
        0,
        "only real mesh is picked"
    );
    let undo_before = a.history.authority.as_ref().unwrap().doc.undo_count();
    let saved = dir.join("while-active.3dm");
    a.save_file(Some(saved.clone()), true).unwrap();
    assert_eq!(
        narwhal_host_document::Document::open_3dm(&saved)
            .unwrap()
            .object_ids()
            .len(),
        1
    );
    assert_eq!(
        a.history.authority.as_ref().unwrap().doc.undo_count(),
        undo_before
    );
    assert!(a.scene.picture_preview.is_some());
    move_to(&mut a, [6., 3., 0.]);
    let second = a.scene.picture_preview.as_ref().unwrap();
    assert!(
        std::sync::Arc::ptr_eq(&first.image, &second.image),
        "pointer moves reuse decoded image"
    );
    let expected = second.corners;
    let moved = shot(&a, &mut renderer); // same Renderer: exercise cached texture/buffer update
    assert_ne!(during, moved);
    a.picture_point([6., 3., 0.]);
    assert!(a.scene.picture_preview.is_none());
    assert_eq!(a.scene.doc.objects.len(), 2, "one committed picture only");
    for (got, want) in a
        .scene
        .doc
        .pictures
        .values()
        .next()
        .unwrap()
        .corners
        .iter()
        .flatten()
        .zip(expected.iter().flatten())
    {
        assert!((got - want).abs() < 1e-12);
    }
    assert_eq!(
        a.history.authority.as_ref().unwrap().doc.undo_count(),
        undo_before + 1
    );
    // A separate placement's cancellation removes the helper without changing history.
    a.begin_picture(dir.join("source.png")).unwrap();
    a.picture_point([0., 0., 0.]);
    move_to(&mut a, [4., 2., 0.]);
    assert!(a.scene.picture_preview.is_some());
    a.picture_cancel();
    assert!(a.scene.picture_preview.is_none());
    assert_eq!(
        a.history.authority.as_ref().unwrap().doc.undo_count(),
        undo_before + 1
    );
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn rendered_ground_shadow_uses_native_algorithm_only_above_ground_and_never_saves() {
    use crate::render::Gpu;
    let mut a = tests::app();
    a.scene.active = 0;
    a.scene.maximize(true);
    a.scene.camera_mut().set_named("Top");
    a.scene
        .camera_mut()
        .zoom_extents([-5., -5., 0.], [9., 9., 0.]);
    tests::typed(&mut a, "Box\n0,0,2\n4,4,2\n2\n");
    assert_eq!(a.scene.doc.objects.len(), 1);
    a.scene.views[0].mode = Mode::Rendered;
    let batch = crate::shadow::batch(&a.scene.shaded);
    assert!(!batch.positions.is_empty());
    assert_eq!(batch.positions.len(), batch.alphas.len());
    assert!(batch.positions.iter().all(|p| p[2] < 2.));
    assert!(batch.alphas.iter().any(|a| *a > 0.));
    let gpu = Gpu::new(None, Gpu::instance()).expect("offscreen adapter");
    let (width, _, top) = a.scene.capture(&gpu, 0).unwrap();
    let pixel = |cam: &crate::camera::Camera, p, bytes: &[u8]| {
        let (x, y) = crate::snap::project(cam, p).unwrap();
        let k = (y as usize * width as usize + x as usize) * 4;
        bytes[k..k + 3].to_vec()
    };
    let ground = batch.positions[0][2];
    let ring = pixel(a.scene.camera(), [4.7, 2., ground], &top);
    let outside = pixel(a.scene.camera(), [8., 2., ground], &top);
    assert!(
        ring.iter().all(|c| *c < 250),
        "soft shadow outside exact footprint: {ring:?}"
    );
    assert!(
        outside.iter().all(|c| *c > 250),
        "outside finite shadow: {outside:?}"
    );
    // Non-Rendered panes and views from below do not get the ground helper.
    // Half-turn about X, in the documented (w,x,y,z) camera quaternion.
    a.scene.camera_mut().rotation = [0., 1., 0., 0.];
    let (_, _, bottom) = a.scene.capture(&gpu, 0).unwrap();
    let under = pixel(a.scene.camera(), [4.7, 2., ground], &bottom);
    assert!(
        under.iter().all(|c| *c > 250),
        "no shadow viewed from below: {under:?}"
    );
    let dir = std::env::temp_dir().join(format!("nw-shadow-save-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("shadow.3dm");
    let undo = a.history.authority.as_ref().unwrap().doc.undo_count();
    a.save_file(Some(path.clone()), true).unwrap();
    assert_eq!(
        narwhal_host_document::Document::open_3dm(&path)
            .unwrap()
            .object_ids()
            .len(),
        1
    );
    assert_eq!(a.history.authority.as_ref().unwrap().doc.undo_count(), undo);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn retired_app_drawn_patch_is_absent_from_all_runtime_build_paths() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    for path in [
        "blender_patches/app_drawn.patch",
        "blender_patches/apply_app_drawn.py",
    ] {
        assert!(!root.join(path).exists(), "retired patch restored: {path}");
    }
    for path in [
        "scripts/build_blender_linux.sh",
        "scripts/build_windows_blender_engineering.ps1",
        "scripts/build_ui_bundle.py",
        "native/source_tools/src/linux_release.rs",
        "native/source_tools/src/source_sets.rs",
        "native/source_tools/src/publication.json",
        "blender_patches/README.md",
        "packaging/README.md",
    ] {
        let source = std::fs::read_to_string(root.join(path)).unwrap();
        for retired in ["app_drawn.patch", "apply_app_drawn.py", "APP_DRAWN_PATCH"] {
            assert!(
                !source.contains(retired),
                "{path} still references {retired}"
            );
        }
    }
    let bridge =
        std::fs::read_to_string(root.join("native/host_core/host/wm_narwhal_scene.cc")).unwrap();
    assert!(!bridge.contains("collection->flag & COLLECTION_APP_DRAWN"));
    assert!(bridge.contains("RNA_struct_find_property(&ptr, \"narwhal_app_drawn\") != nullptr"));
    let windows =
        std::fs::read_to_string(root.join("scripts/build_windows_blender_engineering.ps1"))
            .unwrap();
    assert!(!windows.contains("missing Collection app-drawn API"));
    assert!(!windows.contains("b'narwhal_app_drawn'"));
}

#[test]
fn legacy_collection_compatibility_compiles_without_patch_dna_and_refuses_real_setter_errors() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let source =
        std::fs::read_to_string(root.join("native/host_core/host/wm_narwhal_scene.cc")).unwrap();
    let start = source
        .find("  if ((request->flags & NH_SCENE_COLLECTION_APP_DRAWN) != 0)")
        .unwrap();
    let end = start + source[start..].find("  return NH_OK;").unwrap();
    let branch = &source[start..end];
    // Compile the actual compatibility branch with no Collection::flag member or
    // patched DNA enum. This is an SDK-boundary model, not a Blender build.
    let harness = format!(
        r#"
#include <cassert>
struct Request {{ unsigned flags; }};
struct Collection {{ int id; }};
struct PointerRNA {{}};
constexpr unsigned NH_SCENE_COLLECTION_APP_DRAWN=1;
constexpr int NH_OK=0, NH_FAILED=-1;
static bool present=false, setter_ok=true;
static int calls=0;
PointerRNA RNA_id_pointer_create(int*) {{ return {{}}; }}
void* RNA_struct_find_property(PointerRNA*,const char*) {{ return present?&present:nullptr; }}
int set_boolean(void*,PointerRNA,const char*,bool value) {{ assert(value); ++calls; return setter_ok?NH_OK:NH_FAILED; }}
int apply(Request* request,Collection* collection) {{ void* C=nullptr;
{branch}
return NH_OK;
}}
int main() {{
 Collection c{{0}}; Request r{{1}};
 assert(apply(&r,&c)==NH_OK && calls==0);
 present=true; assert(apply(&r,&c)==NH_OK && calls==1);
 setter_ok=false; assert(apply(&r,&c)==NH_FAILED && calls==2);
 r.flags=0; assert(apply(&r,&c)==NH_OK && calls==2);
}}
"#
    );
    let dir = std::env::temp_dir().join(format!("nw-collection-compat-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let src = dir.join("compat.cc");
    let exe = dir.join("compat");
    std::fs::write(&src, harness).unwrap();
    let result = std::process::Command::new("c++")
        .args(["-std=c++17", "-Wall", "-Wextra", "-Werror"])
        .arg(&src)
        .arg("-o")
        .arg(&exe)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let result = std::process::Command::new(exe)
        .current_dir(&dir)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    std::fs::remove_dir_all(dir).unwrap();
}
