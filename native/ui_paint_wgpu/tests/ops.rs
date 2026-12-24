//! Op coverage: ABI 4 decoding of every op, the v5 ops (rounded rects, shaped runs,
//! atlas icons, DPI scale), PROJECTED, and the named refusals.

use narwhal_ui_core::draw_list::{
    DrawList, IMAGE_DARK, IMAGE_SCENE_LINEAR, IMAGE_TONE, IMAGE_UNAVAILABLE,
};
use narwhal_ui_paint_wgpu::{
    decode_v4, FontSet, OffscreenGpu, PaintError, PaintList, PaintOp, Painter, RgbaImage,
};

const RED: [f32; 4] = [1.0, 0.0, 0.0, 1.0];
const BLACK: [f64; 4] = [0.0, 0.0, 0.0, 1.0];

fn setup() -> (OffscreenGpu, Painter) {
    let gpu = OffscreenGpu::new().expect("offscreen adapter");
    let painter = gpu.painter(FontSet::bundled().expect("fonts"));
    (gpu, painter)
}

fn list(width: u32, height: u32, scale: f32, ops: Vec<PaintOp>) -> PaintList {
    PaintList {
        width,
        height,
        scale,
        ops,
    }
}

fn render(gpu: &OffscreenGpu, painter: &mut Painter, l: &PaintList) -> RgbaImage {
    gpu.render(painter, l, BLACK).expect("paint").0
}

/// Pixel at bottom-up coordinates (the list convention).
fn at(img: &RgbaImage, x: u32, y: u32) -> [u8; 4] {
    img.at(x, img.height - 1 - y)
}

#[test]
fn every_abi4_op_decodes() {
    let mut l = DrawList::new(64, 32, 0).unwrap();
    l.clip_push(1, 2, 30, 20).unwrap();
    l.rect([1.0, 2.0, 3.0, 4.0], [0.1, 0.2, 0.3, 0.4]).unwrap();
    l.clip_pop().unwrap();
    l.tris(&[0.0, 0.0, 1.0, 0.0, 0.0, 1.0], [1.0, 0.0, 0.0, 1.0])
        .unwrap();
    l.lines(&[0.0, 0.0, 5.0, 5.0], [0.0, 1.0, 0.0, 1.0])
        .unwrap();
    l.text(3.0, 4.0, 12.0, 0, [1.0; 4], b"Ab").unwrap();
    l.text_raw(3.5, 4.25, 11.0, 0, [1.0; 4], b"c").unwrap();
    l.text_clip(0, true, [0.0, 0.0, 10.0, 10.0]).unwrap();
    l.image([0.0, 0.0, 8.0, 8.0], [0.0, 0.0, 1.0, 1.0], 7, 0)
        .unwrap();
    l.blend(false).unwrap();
    l.line_width(2.0).unwrap();
    let persmat: [f32; 16] = std::array::from_fn(|i| if i % 5 == 0 { 1.0 } else { 0.0 });
    l.projected(true, &persmat, &[0.0; 12], [0.0, 0.0, 1.0, 1.0], 4.0, 2.0)
        .unwrap();
    let decoded = decode_v4(&l.finish().unwrap()).unwrap();
    assert_eq!(
        (decoded.width, decoded.height, decoded.scale),
        (64, 32, 1.0)
    );
    assert_eq!(
        decoded.ops,
        vec![
            PaintOp::ClipPush([1.0, 2.0, 30.0, 20.0]),
            PaintOp::Rect {
                rect: [1.0, 2.0, 3.0, 4.0],
                color: [0.1, 0.2, 0.3, 0.4]
            },
            PaintOp::ClipPop,
            PaintOp::Tris {
                xy: vec![0.0, 0.0, 1.0, 0.0, 0.0, 1.0],
                color: RED
            },
            PaintOp::Lines {
                xy: vec![0.0, 0.0, 5.0, 5.0],
                color: [0.0, 1.0, 0.0, 1.0]
            },
            PaintOp::Text {
                font: 0,
                x: 3.0,
                y: 4.0,
                size: 12.0,
                color: [1.0; 4],
                text: "Ab".into(),
                rounded: true
            },
            PaintOp::Text {
                font: 0,
                x: 3.5,
                y: 4.25,
                size: 11.0,
                color: [1.0; 4],
                text: "c".into(),
                rounded: false
            },
            PaintOp::TextClip {
                font: 0,
                rect: Some([0.0, 0.0, 10.0, 10.0])
            },
            PaintOp::Image {
                image: 7,
                flags: 0,
                rect: [0.0, 0.0, 8.0, 8.0],
                uv: [0.0, 0.0, 1.0, 1.0]
            },
            PaintOp::Blend(false),
            PaintOp::LineWidth(2.0),
            PaintOp::Projected {
                persmat,
                vertices: vec![0.0; 12],
                lines: true,
                color: [0.0, 0.0, 1.0, 1.0],
                dash: 4.0,
                gap: 2.0
            },
        ]
    );
    assert!(decode_v4(b"NWDL").is_err(), "a malformed list is refused");
}

#[test]
fn rounded_rect_has_round_antialiased_corners_and_a_border() {
    let (gpu, mut painter) = setup();
    let img = render(
        &gpu,
        &mut painter,
        &list(
            40,
            40,
            1.0,
            vec![PaintOp::RoundedRect {
                rect: [0.0, 0.0, 40.0, 40.0],
                radius: 10.0,
                fill: RED,
                border_width: 2.0,
                border: [0.0, 1.0, 0.0, 1.0],
            }],
        ),
    );
    assert_eq!(
        at(&img, 0, 0)[..3],
        [0, 0, 0],
        "corner is outside the radius"
    );
    assert_eq!(at(&img, 20, 20)[..3], [255, 0, 0], "centre is the fill");
    assert_eq!(at(&img, 20, 0)[..3], [0, 255, 0], "edge is the border");
    assert_eq!(
        at(&img, 20, 3)[..3],
        [255, 0, 0],
        "inside the border is the fill"
    );
    // Pixel (0, 7) is 9.82 px from the corner centre (10, 10): the arc crosses it.
    let arc = at(&img, 0, 7);
    assert!(
        arc[1] > 0 && arc[1] < 255,
        "arc pixel is anti-aliased: {arc:?}"
    );
}

#[test]
fn scale_maps_list_units_to_physical_pixels() {
    let (gpu, mut painter) = setup();
    let ops = vec![PaintOp::Rect {
        rect: [1.0, 1.0, 5.0, 5.0],
        color: RED,
    }];
    let img = render(&gpu, &mut painter, &list(20, 20, 2.0, ops));
    assert_eq!(at(&img, 1, 1)[0], 0, "physical 1 is outside 2..10");
    assert_eq!(at(&img, 2, 2)[0], 255);
    assert_eq!(at(&img, 9, 9)[0], 255);
    assert_eq!(at(&img, 10, 10)[0], 0, "physical 10 is outside");
}

#[test]
fn icons_sample_the_atlas_with_v_up_and_tint() {
    let (gpu, mut painter) = setup();
    // 2x2 atlas, top row first: red green / blue white.
    let atlas = [
        255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255,
    ];
    painter
        .register_image(&gpu.device, &gpu.queue, 3, 2, 2, &atlas)
        .unwrap();
    let ops = vec![
        PaintOp::Icon {
            atlas: 3,
            rect: [0.0, 0.0, 9.0, 9.0],
            uv: [0.0, 0.0, 0.5, 0.5],
            tint: [1.0; 4],
        },
        PaintOp::Icon {
            atlas: 3,
            rect: [9.0, 0.0, 18.0, 9.0],
            uv: [0.5, 0.5, 1.0, 1.0],
            tint: [1.0, 0.0, 1.0, 1.0],
        },
    ];
    // 9 px over half the atlas: pixel 4 samples the texel centre exactly.
    let img = render(&gpu, &mut painter, &list(18, 9, 1.0, ops));
    assert_eq!(at(&img, 4, 4)[..3], [0, 0, 255], "v = 0 is the bottom row");
    assert_eq!(
        at(&img, 13, 4)[..3],
        [0, 0, 0],
        "green times magenta tint is black"
    );
}

#[test]
fn a_shaped_run_draws_like_the_same_text_op() {
    let (gpu, mut painter) = setup();
    let run = painter.shape_run(0, 12.0, "Layers").unwrap();
    let width = painter.run_width(run).unwrap();
    assert!((25.0..60.0).contains(&width), "run width {width}");
    let colour = [1.0, 1.0, 1.0, 1.0];
    let by_run = render(
        &gpu,
        &mut painter,
        &list(
            80,
            24,
            1.0,
            vec![PaintOp::TextRun {
                run,
                x: 4.0,
                y: 7.0,
                color: colour,
            }],
        ),
    );
    let by_text = render(
        &gpu,
        &mut painter,
        &list(
            80,
            24,
            1.0,
            vec![PaintOp::Text {
                font: 0,
                x: 4.0,
                y: 7.0,
                size: 12.0,
                color: colour,
                text: "Layers".into(),
                rounded: true,
            }],
        ),
    );
    assert!(by_run.pixels.iter().any(|v| *v > 128), "the run drew ink");
    assert_eq!(by_run, by_text);
}

#[test]
fn projected_geometry_lands_where_the_matrix_puts_it() {
    let (gpu, mut painter) = setup();
    let identity: [f32; 16] = std::array::from_fn(|i| if i % 5 == 0 { 1.0 } else { 0.0 });
    // Triangle covering the left half in NDC (x -1..0), full height.
    let v = |x: f32, y: f32| [x, y, 0.0, 0.0, 0.0, 0.0];
    let tri: Vec<f32> = [
        v(-1.0, -1.0),
        v(0.0, -1.0),
        v(0.0, 1.0),
        v(-1.0, -1.0),
        v(0.0, 1.0),
        v(-1.0, 1.0),
    ]
    .concat();
    let ops = vec![PaintOp::Projected {
        persmat: identity,
        vertices: tri,
        lines: false,
        color: RED,
        dash: 0.0,
        gap: 0.0,
    }];
    let img = render(&gpu, &mut painter, &list(40, 20, 1.0, ops));
    assert_eq!(at(&img, 5, 10)[0], 255);
    assert_eq!(at(&img, 30, 10)[0], 0);
    // A dashed line: 4 px on, 4 px off along a horizontal row.
    let line = [v(-1.0, 0.05), v(1.0, 0.05)].concat();
    let mut dashed = line.clone();
    dashed[5] = 0.0;
    dashed[11] = 40.0;
    let ops = vec![PaintOp::Projected {
        persmat: identity,
        vertices: dashed,
        lines: true,
        color: RED,
        dash: 4.0,
        gap: 4.0,
    }];
    let img = render(&gpu, &mut painter, &list(40, 20, 1.0, ops));
    let row: Vec<bool> = (0..40)
        .map(|x| (0..20).any(|y| at(&img, x, y)[0] > 128))
        .collect();
    let lit = row.iter().filter(|b| **b).count();
    assert!((16..=24).contains(&lit), "half the row is dashed on: {lit}");
    assert!(row[1] && !row[6], "dash phase starts on: {row:?}");
}

#[test]
fn unimplemented_and_unknown_references_are_refused_by_name() {
    let (gpu, mut painter) = setup();
    painter
        .register_image(&gpu.device, &gpu.queue, 1, 1, 1, &[255; 4])
        .unwrap();
    let image = |flags| PaintOp::Image {
        image: 1,
        flags,
        rect: [0.0, 0.0, 4.0, 4.0],
        uv: [0.0, 0.0, 1.0, 1.0],
    };
    let fails = |painter: &mut Painter, op: PaintOp| {
        gpu.render(painter, &list(8, 8, 1.0, vec![op]), BLACK).err()
    };
    assert!(fails(&mut painter, image(0)).is_none());
    assert!(fails(&mut painter, image(IMAGE_TONE)).is_none());
    assert!(matches!(
        fails(&mut painter, image(IMAGE_SCENE_LINEAR)),
        Some(PaintError::Unsupported(_))
    ));
    assert!(matches!(
        fails(
            &mut painter,
            PaintOp::Image {
                image: 9,
                flags: 0,
                rect: [0.0; 4],
                uv: [0.0; 4]
            }
        ),
        Some(PaintError::UnknownImage(9))
    ));
    assert!(matches!(
        fails(
            &mut painter,
            PaintOp::Text {
                font: 5,
                x: 0.0,
                y: 0.0,
                size: 10.0,
                color: [1.0; 4],
                text: "x".into(),
                rounded: true
            }
        ),
        Some(PaintError::UnknownFont(5))
    ));
    assert!(matches!(
        fails(
            &mut painter,
            PaintOp::TextRun {
                run: 42,
                x: 0.0,
                y: 0.0,
                color: [1.0; 4]
            }
        ),
        Some(PaintError::UnknownRun(42))
    ));
}

/// MEASURED narwhal3d icon_tone.frag.glsl: an unavailable icon is greyscale (Rec.709
/// luma) at 35% alpha in Light, contrast-lifted at 35% alpha in Dark; TONE alone is
/// the icon unchanged.
#[test]
fn unavailable_icons_draw_grey_and_faint() {
    let (gpu, mut painter) = setup();
    painter
        .register_image(&gpu.device, &gpu.queue, 1, 1, 1, &[255, 0, 0, 255])
        .unwrap();
    let draw = |painter: &mut Painter, flags| {
        let op = PaintOp::Image {
            image: 1,
            flags,
            rect: [0.0, 0.0, 4.0, 4.0],
            uv: [0.0, 0.0, 1.0, 1.0],
        };
        let l = list(4, 4, 1.0, vec![PaintOp::Blend(true), op]);
        at(&render(&gpu, painter, &l), 2, 2)
    };
    let near = |a: [u8; 4], b: [u8; 3]| (0..3).all(|k| (a[k] as i32 - b[k] as i32).abs() <= 3);
    let plain = draw(&mut painter, IMAGE_TONE);
    assert!(near(plain, [255, 0, 0]), "TONE alone: {plain:?}");
    let light = draw(&mut painter, IMAGE_TONE | IMAGE_UNAVAILABLE);
    assert!(near(light, [19, 19, 19]), "light unavailable: {light:?}");
    let dark = draw(&mut painter, IMAGE_TONE | IMAGE_DARK | IMAGE_UNAVAILABLE);
    assert!(near(dark, [89, 0, 0]), "dark unavailable: {dark:?}");
}

/// RMS (px) of each column's ink centre from the fitted straight line: an aliased line
/// is a staircase (whole-pixel jumps), today's anti-aliased line moves sub-pixel.
fn staircase(img: &RgbaImage) -> f64 {
    let (w, h) = (img.width, img.height);
    let (mut xs, mut cs) = (Vec::new(), Vec::new());
    for x in w / 4..3 * w / 4 {
        let (mut sw, mut sy) = (0.0, 0.0);
        for y in 0..h {
            let ink = img.at(x, y)[0] as f64 / 255.0;
            sw += ink;
            sy += ink * y as f64;
        }
        if sw > 0.0 {
            xs.push(x as f64);
            cs.push(sy / sw);
        }
    }
    let n = xs.len() as f64;
    let (mx, my) = (xs.iter().sum::<f64>() / n, cs.iter().sum::<f64>() / n);
    let k = xs
        .iter()
        .zip(&cs)
        .map(|(x, y)| (x - mx) * (y - my))
        .sum::<f64>()
        / xs.iter().map(|x| (x - mx).powi(2)).sum::<f64>();
    (xs.iter()
        .zip(&cs)
        .map(|(x, y)| (y - my - k * (x - mx)).powi(2))
        .sum::<f64>()
        / n)
        .sqrt()
}

#[test]
fn smooth_lines_and_filled_edges_are_anti_aliased_like_todays_overlays() {
    let (gpu, mut painter) = setup();
    let white = [1.0, 1.0, 1.0, 1.0];
    let shallow = vec![10.0, 20.0, 190.0, 33.0];
    for (width, label) in [(1.0, "1 px"), (2.0, "2 px (Gumball)")] {
        let ops = |smooth: bool| {
            vec![
                PaintOp::LineSmooth(smooth),
                PaintOp::LineWidth(width),
                PaintOp::Lines {
                    xy: shallow.clone(),
                    color: white,
                },
            ]
        };
        let hard = staircase(&render(&gpu, &mut painter, &list(200, 60, 1.0, ops(false))));
        let soft = staircase(&render(&gpu, &mut painter, &list(200, 60, 1.0, ops(true))));
        eprintln!("{label}: raster {hard:.3} px, smooth {soft:.3} px");
        assert!(
            hard > 0.1,
            "{label}: the raster line is a staircase ({hard:.3})"
        );
        assert!(soft < 0.03, "{label}: smooth line strays {soft:.3} px");
    }
    // A filled sliver's long edge gets the same soft fringe (Gumball heads).
    let tri = |smooth: bool| {
        list(
            200,
            60,
            1.0,
            vec![
                PaintOp::LineSmooth(smooth),
                PaintOp::Tris {
                    xy: vec![10.0, 10.0, 190.0, 23.0, 10.0, 0.0],
                    color: white,
                },
            ],
        )
    };
    let img = render(&gpu, &mut painter, &tri(true));
    let partial = img
        .pixels
        .chunks(4)
        .filter(|p| p[0] > 20 && p[0] < 235)
        .count();
    let hard = render(&gpu, &mut painter, &tri(false));
    let hard_partial = hard
        .pixels
        .chunks(4)
        .filter(|p| p[0] > 20 && p[0] < 235)
        .count();
    eprintln!("filled edge partial pixels: smooth {partial}, raster {hard_partial}");
    assert!(
        partial > 150 && hard_partial == 0,
        "filled edges are smoothed"
    );
}
