//! The retired Python loft-alignment and corner-surface decisions, frozen.
//!
//! `bridge._should_reverse_python`, the inline nearest-knot `min` in `align_loft_sections` and
//! `bridge._corner_problem_python` were the twins of `narwhal_pure_core_loft_should_reverse`,
//! `narwhal_pure_core_nearest_index` and `narwhal_pure_core_corner_problem`. Each row of
//! `fixtures/loft_alignment_frozen_linux.txt` is the retired route's answer on rhino3dm 8.35.0
//! Linux x86_64 for an input regenerated here from splitmix64: 400 section pairs (open and
//! closed; uniform, integer-grid with exact ties, mixed magnitude 1e-8..1e8, a reversed copy
//! nudged by 1e-12, an identical copy), 400 nearest-knot searches (with exact ties and repeated
//! candidates) and 400 corner sets (0 to 20 corners; exactly collinear, coincident within the
//! tolerance; tolerances 0, 1e-9, 1e-3, 1). Captured twice, byte-identical.
use narwhal_pure_core::detmath::DetMath;

use narwhal_pure_core::surface::{
    narwhal_pure_core_corner_problem, narwhal_pure_core_loft_should_reverse,
    narwhal_pure_core_nearest_index,
};

struct Gen(u64);

impl Gen {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 * (2.0f64).dpowi(-53)
    }
    fn uniform(&mut self, lo: f64, hi: f64) -> f64 {
        lo + (hi - lo) * self.unit()
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
    fn coord(&mut self, mode: u64) -> f64 {
        match mode {
            0 => self.uniform(-10.0, 10.0),
            1 => self.below(7) as f64 - 3.0,
            _ => {
                let k = self.below(17);
                let mut s = 1.0;
                for _ in 0..k {
                    s *= 10.0;
                }
                self.uniform(-1.0, 1.0) * s * 1e-8
            }
        }
    }
    fn point(&mut self, mode: u64) -> [f64; 3] {
        let x = self.coord(mode);
        let y = self.coord(mode);
        let z = self.coord(mode);
        [x, y, z]
    }
}

fn flat(points: &[[f64; 3]]) -> Vec<f64> {
    points.iter().flatten().copied().collect()
}

fn rows(kind: &str) -> Vec<Vec<i64>> {
    include_str!("fixtures/loft_alignment_frozen_linux.txt")
        .lines()
        .filter(|l| l.starts_with(kind))
        .map(|l| l.split(' ').skip(1).map(|v| v.parse().unwrap()).collect())
        .collect()
}

#[test]
fn retired_reversal_decisions_match() {
    let want = rows("R ");
    assert_eq!(want.len(), 400);
    let mut g = Gen(20261210);
    for i in 0..400u64 {
        let closed = i % 2 == 1;
        let count = 2 + g.below(79) as usize;
        let mode = i % 5;
        let pm = g.below(3);
        let prev: Vec<[f64; 3]> = (0..count).map(|_| g.point(pm)).collect();
        let cur: Vec<[f64; 3]> = match mode {
            0..=2 => (0..count).map(|_| g.point(mode)).collect(),
            3 => prev
                .iter()
                .rev()
                .map(|p| p.map(|c| c + g.uniform(-1e-12, 1e-12)))
                .collect(),
            _ => prev.clone(),
        };
        let (a, b) = (flat(&prev), flat(&cur));
        let got = unsafe {
            narwhal_pure_core_loft_should_reverse(a.as_ptr(), b.as_ptr(), count, u8::from(closed))
        };
        assert_eq!(
            vec![i as i64, i64::from(got)],
            want[i as usize],
            "row R {i}"
        );
    }
}

#[test]
fn retired_nearest_knot_choices_match() {
    let want = rows("N ");
    assert_eq!(want.len(), 400);
    let mut g = Gen(20261211);
    for i in 0..400u64 {
        let mode = i % 3;
        let count = 1 + g.below(40) as usize;
        let target = g.point(mode);
        let mut cands: Vec<[f64; 3]> = (0..count).map(|_| g.point(mode)).collect();
        if i % 4 == 3 && count > 1 {
            cands[count - 1] = cands[g.below(count as u64 - 1) as usize];
        }
        let c = flat(&cands);
        let got = unsafe { narwhal_pure_core_nearest_index(target.as_ptr(), c.as_ptr(), count) };
        assert_eq!(vec![i as i64, got], want[i as usize], "row N {i}");
    }
}

#[test]
fn retired_corner_verdicts_match() {
    let want = rows("C ");
    assert_eq!(want.len(), 400);
    const TOLS: [f64; 4] = [0.0, 1e-9, 1e-3, 1.0];
    let mut g = Gen(20261212);
    for i in 0..400u64 {
        let count = if i % 4 < 3 {
            3 + (i % 2) as usize
        } else {
            g.below(21) as usize
        };
        let mode = g.below(4);
        let tol = TOLS[g.below(4) as usize];
        let mut pts: Vec<[f64; 3]> = (0..count).map(|_| g.point(mode.min(2))).collect();
        if mode == 3 && count >= 3 {
            let (a, c) = (pts[0], pts[1]);
            let t = g.below(5) as f64 - 2.0;
            pts[2] = [0, 1, 2].map(|k| a[k] + t * (c[k] - a[k]));
            if count == 4 && g.below(2) == 1 {
                let src = pts[g.below(3) as usize];
                pts[3] = src.map(|x| x + tol * 0.5);
            }
        }
        let empty = [0.0f64; 3];
        let data = flat(&pts);
        // A real pointer even for no corners: the export never reads past `count`.
        let base = if data.is_empty() {
            empty.as_ptr()
        } else {
            data.as_ptr()
        };
        let mut pair = [u64::MAX; 2];
        let code = unsafe { narwhal_pure_core_corner_problem(base, count, tol, pair.as_mut_ptr()) };
        assert_eq!(
            vec![i as i64, i64::from(code), pair[0] as i64, pair[1] as i64],
            want[i as usize],
            "row C {i} ({count} corners)"
        );
    }
}
