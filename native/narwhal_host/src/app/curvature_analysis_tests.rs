// SPDX-License-Identifier: GPL-3.0-or-later
//! CurvatureAnalysis and CurvatureAnalysisOff (#94). Expected curvatures are derived by hand
//! from the radii of the solids.

use super::super::tests::{app, typed};
use super::*;

fn last(a: &App) -> String {
    a.hud.cmd.transcript().last().cloned().unwrap_or_default()
}

fn said(a: &App, text: &str) -> bool {
    a.hud.cmd.transcript().iter().any(|l| l.contains(text))
}

/// Number sizes: four digits, no exponent, and a word for a flat direction.
#[test]
fn numbers_keep_four_digits() {
    assert_eq!(number(0.25), "0.25");
    assert_eq!(number(0.000_012_345_6), "0.00001235");
    assert_eq!(number(1234.56), "1235");
    assert_eq!(number(-0.0), "0");
    assert_eq!(number(f64::INFINITY), "infinite");
}

/// The options at the prompt: typed, cycled by their bare name, refused by name.
#[test]
fn options_are_typed_at_the_prompt() {
    let mut a = app();
    typed(&mut a, "CurvatureAnalysis\n");
    assert_eq!(
        a.prompt(),
        "Select surfaces or polysurfaces for curvature analysis \
         ( Style=Gaussian AutoRange=Yes Min=0 Max=1 ). Press Enter when done"
    );
    typed(&mut a, "Style=maxradius\nMax=0.5\n");
    assert!(
        a.prompt()
            .contains("( Style=MaxRadius AutoRange=No Min=0 Max=0.5 )"),
        "{}",
        a.prompt()
    );
    typed(&mut a, "Style\nAutoRange\n");
    assert!(
        a.prompt().contains("( Style=Gaussian AutoRange=Yes "),
        "{}",
        a.prompt()
    );
    for (word, why) in [
        (
            "Style=Zebra",
            "Style is Gaussian, Mean, MinRadius or MaxRadius",
        ),
        ("AutoRange=7", "AutoRange is Yes or No"),
        ("Min=inf", "type a number, as Min=0.5"),
        ("Max", "type a number, as Max=0.5"),
        ("Zebra", "unknown option \"Zebra\""),
    ] {
        typed(&mut a, &format!("{word}\n"));
        assert!(said(&a, why), "{word}: {:?}", a.hud.cmd.transcript());
    }
    assert!(
        a.prompt()
            .contains("( Style=Gaussian AutoRange=Yes Min=0 Max=0.5 )"),
        "a refused word changes nothing: {}",
        a.prompt()
    );
}

/// Other kinds of object are refused by name, and nothing is shown.
#[test]
fn a_curve_is_refused_by_name() {
    let mut a = app();
    typed(&mut a, "Line\n0,0,0\n5,0,0\n");
    a.scene.selected = vec![0];
    typed(&mut a, "CurvatureAnalysis\n");
    assert!(
        last(&a).starts_with("CurvatureAnalysis: '")
            && last(&a).ends_with("is not a surface or polysurface"),
        "{}",
        last(&a)
    );
    assert!(a.scene.curvature.is_none());
    typed(&mut a, "CurvatureAnalysisOff\n");
    assert_eq!(
        last(&a),
        "CurvatureAnalysisOff: no curvature analysis is on"
    );
}

#[cfg(feature = "exact")]
mod exact {
    use super::*;
    use crate::tess::P3;

    const GREEN: [f32; 4] = [0.0, 1.0, 0.0, 1.0];

    fn select_all(a: &mut App) {
        a.scene.selected = (0..a.scene.doc.objects.len() as u32).collect();
    }

    /// `text` makes the solid, `options` are typed at the prompt of CurvatureAnalysis.
    fn shown(text: &str, options: &str) -> App {
        let mut a = app();
        typed(&mut a, text);
        a.scene.selected.clear();
        typed(&mut a, &format!("CurvatureAnalysis\n{options}\n"));
        assert_eq!(last(&a), "CurvatureAnalysis: nothing selected");
        select_all(&mut a);
        typed(&mut a, "CurvatureAnalysis\n");
        a
    }

    /// Every display vertex with its value.
    fn values(a: &App) -> Vec<(P3, Option<f64>)> {
        let c = a.scene.curvature.as_ref().expect("an analysis");
        let v = c.values(&a.scene.doc.objects, &a.scene.shaded);
        a.scene.shaded.positions.iter().copied().zip(v).collect()
    }

    fn colors(a: &App) -> Vec<Option<[f32; 4]>> {
        a.scene
            .upload_input(crate::render::Mode::Shaded)
            .analysis
            .to_vec()
    }

    fn near(v: Option<f64>, want: f64) -> bool {
        v.is_some_and(|v| v == want || (v - want).abs() < 1e-5)
    }

    /// A sphere of radius 2: 1/4, 1/2, 2 and 2 at every vertex, the poles included.
    #[test]
    fn a_sphere_has_one_value_all_over() {
        for (style, want) in [
            ("Gaussian", 0.25),
            ("Mean", 0.5),
            ("MinRadius", 2.0),
            ("MaxRadius", 2.0),
        ] {
            let a = shown("Sphere\n0,0,0\n2\n", &format!("Style={style}\n"));
            let v = values(&a);
            assert!(v.len() > 100);
            for (p, k) in v {
                assert!(near(k, want), "{style} at {p:?}: {k:?}");
            }
            assert!(colors(&a).iter().all(|c| *c == Some(GREEN)), "{style}");
        }
    }

    /// A cylinder of radius 2, 4 high. Side: flat along the axis. Caps: flat.
    #[test]
    fn a_cylinder_is_flat_one_way_and_its_caps_both_ways() {
        for (style, side, cap, text) in [
            ("Gaussian", 0.0, 0.0, "Gaussian curvature 0 to 0"),
            ("Mean", 0.25, 0.0, "mean curvature 0 to 0.25"),
            (
                "MinRadius",
                2.0,
                f64::INFINITY,
                "smallest radius 2 to infinite",
            ),
            (
                "MaxRadius",
                f64::INFINITY,
                f64::INFINITY,
                "largest radius infinite to infinite",
            ),
        ] {
            let a = shown("Cylinder\n0,0,0\n2\n4\n", &format!("Style={style}\n"));
            assert!(last(&a).contains(text), "{style}: {}", last(&a));
            let all = values(&a);
            let spans = &a.scene.shaded.face_spans;
            assert_eq!(spans.len(), 3);
            for s in spans.iter() {
                let face = &all[s.start as usize..(s.start + s.len) as usize];
                let z = face[0].0[2];
                let want = if face.iter().all(|(p, _)| p[2] == z) {
                    cap
                } else {
                    side
                };
                for (p, k) in face {
                    assert!(near(*k, want), "{style} at {p:?}: {k:?} not {want}");
                }
            }
        }
    }

    /// A torus 5 / 1.5: at distance d from the axis the curvature is (d - 5) / (1.5^2 d),
    /// positive outside and negative inside; the colours run from red to blue.
    #[test]
    fn a_torus_goes_from_a_saddle_to_a_bowl() {
        let a = shown("Torus\n0,0,0\n5\n1.5\n", "");
        let v = values(&a);
        assert!(!v.is_empty());
        for (p, k) in &v {
            let d = p[0].hypot(p[1]);
            let want = (d - 5.0) / (2.25 * d);
            assert!(near(*k, want), "{p:?}: {k:?} not {want}");
        }
        assert!(
            last(&a).starts_with("CurvatureAnalysis: 1 object shown; Gaussian curvature -0.19"),
            "{}",
            last(&a)
        );
        let c = colors(&a);
        assert!(c.contains(&Some([1.0, 0.0, 0.0, 1.0])), "red");
        assert!(c.contains(&Some([0.0, 0.0, 1.0, 1.0])), "blue");
    }

    /// A cone of radius 2 and height 4: at radius r the side bends with cos / r, half of it
    /// is the mean. The tip has no curvature and keeps the object's own colour.
    #[test]
    fn the_tip_of_a_cone_has_no_curvature() {
        let a = shown("Cone\n0,0,0\n2\n4\n", "Style=Mean\n");
        let cos = 4.0 / 20.0_f64.sqrt();
        let (all, colors) = (values(&a), colors(&a));
        let mut tips = 0;
        for s in a.scene.shaded.face_spans.iter() {
            let range = s.start as usize..(s.start + s.len) as usize;
            if all[range.clone()].iter().all(|(p, _)| p[2] == 0.0) {
                continue;
            }
            for i in range {
                let (p, k) = all[i];
                let r = p[0].hypot(p[1]);
                if r < 1e-9 {
                    assert_eq!((k, colors[i]), (None, None), "the tip");
                    tips += 1;
                } else {
                    assert!(near(k, cos / r / 2.0), "{p:?}: {k:?}");
                }
            }
        }
        assert!(tips > 0);
    }

    /// The wall of a hole bends the other way than the outside of a cylinder.
    #[test]
    fn a_hole_counts_as_negative() {
        let a = shown(
            "Box\n-5,-5,0\n5,5,0\n4\nCylinder\n0,0,-1\n2\n6\n\
             BooleanDifference\n00000001-0000-0000-6e77-686f73744080\n\n\
             00000002-0000-0000-6e77-686f73744080\n\n\
             Delete\n00000002-0000-0000-6e77-686f73744080\n\n",
            "Style=Mean\n",
        );
        assert_eq!(a.scene.doc.objects.len(), 1, "{}", last(&a));
        assert!(
            last(&a).contains("mean curvature -0.25 to 0 "),
            "{}",
            last(&a)
        );
    }

    /// Display only, with new options on Enter, and the colours go with Off.
    #[test]
    fn nothing_in_the_document_changes() {
        let mut a = app();
        typed(&mut a, "Torus\n0,0,0\n5\n1.5\n");
        let objects = a.scene.doc.objects.clone();
        let undos = |a: &App| a.history.authority.as_ref().unwrap().doc.undo_count();
        let before = undos(&a);
        select_all(&mut a);
        typed(&mut a, "CurvatureAnalysis\n");
        assert_eq!(colors(&a).len(), a.scene.shaded.positions.len());
        a.scene.selected.clear();
        typed(&mut a, "CurvatureAnalysis\nMin=5\nMax=5\n\n");
        assert_eq!(last(&a), "CurvatureAnalysis: Min must be below Max");
        let auto = colors(&a);
        typed(&mut a, "CurvatureAnalysis\nMin=-90\nMax=90\n\n");
        assert!(
            last(&a)
                .ends_with("(Style=Gaussian AutoRange=No Min=-90 Max=90; colours in shaded views)"),
            "{}",
            last(&a)
        );
        let typed_range = colors(&a);
        assert_ne!(typed_range, auto);
        assert!(
            typed_range.iter().flatten().all(|c| c[1] > 0.99),
            "near the middle"
        );
        typed(&mut a, "CurvatureAnalysisOff\n");
        assert_eq!(last(&a), "CurvatureAnalysisOff: curvature colours off");
        assert!(colors(&a).is_empty());
        assert_eq!(a.scene.doc.objects, objects);
        assert_eq!(undos(&a), before);
    }

    /// The colours follow an edit: the sphere at twice the size has a quarter the curvature.
    #[test]
    fn the_analysis_follows_an_edit() {
        let mut a = shown("Sphere\n0,0,0\n2\n", "");
        select_all(&mut a);
        typed(&mut a, "Scale\n0,0,0\n2\n");
        let v = values(&a);
        assert!(v.iter().any(|(p, _)| (p[2] - 4.0).abs() < 1e-6), "scaled");
        assert!(v.iter().all(|(_, k)| near(*k, 1.0 / 16.0)));
    }

    /// One analysis per object: each command takes the object over from the other, and two
    /// objects can show one each.
    #[test]
    fn the_later_analysis_takes_over() {
        let mut a = app();
        typed(&mut a, "Sphere\n0,0,0\n2\nSphere\n9,0,0\n2\n");
        select_all(&mut a);
        typed(&mut a, "DraftAngleAnalysis\n");
        a.scene.selected = vec![0];
        typed(&mut a, "CurvatureAnalysis\n");
        assert!(last(&a).starts_with("CurvatureAnalysis: 1 object shown"));
        let colors_of = |a: &App, owner: u32| -> Vec<Option<[f32; 4]>> {
            let all = colors(a);
            let spans = a.scene.shaded.face_spans.iter();
            spans
                .filter(|s| s.owner == owner)
                .flat_map(|s| all[s.start as usize..(s.start + s.len) as usize].to_vec())
                .collect()
        };
        assert!(colors_of(&a, 0).iter().all(|c| *c == Some(GREEN)));
        let second = colors_of(&a, 1);
        assert!(second.iter().all(Option::is_some) && second.contains(&Some([1.0, 0.0, 0.0, 1.0])));
        // The draft angle has let go of it: without the curvature it has no colours at all.
        typed(&mut a, "CurvatureAnalysisOff\n");
        assert!(colors_of(&a, 0).iter().all(Option::is_none));
        assert!(colors_of(&a, 1) == second);
        a.scene.selected = vec![0];
        typed(&mut a, "CurvatureAnalysis\n");
        assert!(colors_of(&a, 0).iter().all(|c| *c == Some(GREEN)));
        typed(&mut a, "DraftAngleAnalysis\n");
        assert!(
            last(&a).starts_with("DraftAngleAnalysis: 2 objects shown"),
            "{}",
            last(&a)
        );
        assert!(a.scene.curvature.is_none());
        assert!(colors_of(&a, 0).contains(&Some([1.0, 0.0, 0.0, 1.0])));
        // EMap in the same way: it takes both spheres, and gives one back.
        select_all(&mut a);
        typed(&mut a, "CurvatureAnalysis\n");
        select_all(&mut a);
        typed(&mut a, "EMap\n");
        assert!(last(&a).starts_with("EMap: 2 objects shown"));
        assert!(a.scene.curvature.is_none());
        let bright = Some([1.0; 4]);
        assert!(colors_of(&a, 0).contains(&bright) && colors_of(&a, 1).contains(&bright));
        a.scene.selected = vec![0];
        typed(&mut a, "CurvatureAnalysis\n");
        assert!(colors_of(&a, 0).iter().all(|c| *c == Some(GREEN)));
        assert!(colors_of(&a, 1).contains(&bright));
        // And ThicknessAnalysis: the spheres are 4 thick, which is not green.
        select_all(&mut a);
        typed(&mut a, "CurvatureAnalysis\n");
        select_all(&mut a);
        typed(&mut a, "ThicknessAnalysis\n");
        assert!(last(&a).starts_with("ThicknessAnalysis: 2 objects shown"));
        assert!(a.scene.curvature.is_none());
        let thick = colors_of(&a, 1);
        assert!(thick.iter().all(|c| c.is_some() && *c != Some(GREEN)));
        a.scene.selected = vec![0];
        typed(&mut a, "CurvatureAnalysis\n");
        assert!(colors_of(&a, 0).iter().all(|c| *c == Some(GREEN)));
        assert!(colors_of(&a, 1) == thick);
        typed(&mut a, "CurvatureAnalysisOff\n");
        assert!(colors_of(&a, 0).iter().all(Option::is_none));
    }
}
