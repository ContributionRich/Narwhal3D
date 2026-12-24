// SPDX-License-Identifier: GPL-3.0-or-later
//! Which objects show in a window of the view, for `SelVisible` (#1020).
//!
//! The host answers one question, which object is in front at the centre of a pixel; this
//! decides which pixels to ask about and counts them.
//!
//! 1. A grid of at most [`RAY_GRID_MAX_SAMPLES`] pixels along each side of the window finds
//!    nearly every object that shows. One cell is 1/64 of the window's width by 1/64 of its
//!    height, so an object smaller than a cell can lie between the samples.
//! 2. Every object the grid did not find is looked for at each pixel of its own screen box
//!    until one shows it. An object of any size is therefore found when it is in front at
//!    the centre of at least one pixel. Each pixel is asked about once, whatever the number
//!    of objects behind it.

/// Most samples per side of the first pass.
pub const RAY_GRID_MAX_SAMPLES: u32 = 64;

/// Pixels `[x0, y0, x1, y1]`, the far sides excluded.
pub type PixelRect = [u32; 4];

fn overlap(a: PixelRect, b: PixelRect) -> PixelRect {
    [
        a[0].max(b[0]),
        a[1].max(b[1]),
        a[2].min(b[2]),
        a[3].min(b[3]),
    ]
}

fn pixels(r: PixelRect, step: [u32; 2]) -> impl Iterator<Item = (u32, u32)> {
    (r[1]..r[3])
        .step_by(step[1].max(1) as usize)
        .flat_map(move |y| {
            (r[0]..r[2])
                .step_by(step[0].max(1) as usize)
                .map(move |x| (x, y))
        })
}

/// For each object, how many of the pixels looked at show it: 0 exactly when it shows at no
/// pixel of `window`. `boxes` holds each object's screen box, `None` for an object that is
/// not looked for (it still hides others). `front` gives the object in front at a pixel.
pub fn visible_pixels(
    window: PixelRect,
    boxes: &[Option<PixelRect>],
    mut front: impl FnMut(u32, u32) -> Option<usize>,
) -> Vec<u32> {
    let mut counts = vec![0u32; boxes.len()];
    let width = window[2].saturating_sub(window[0]);
    let height = window[3].saturating_sub(window[1]);
    let mut asked = vec![false; width as usize * height as usize];
    let mut look = |x: u32, y: u32, counts: &mut [u32]| {
        let at = (y - window[1]) as usize * width as usize + (x - window[0]) as usize;
        if asked
            .get_mut(at)
            .is_some_and(|a| !std::mem::replace(a, true))
        {
            if let Some(n) = front(x, y).and_then(|k| counts.get_mut(k)) {
                *n = n.saturating_add(1);
            }
        }
    };
    let step = [width, height].map(|n| n.div_ceil(RAY_GRID_MAX_SAMPLES));
    for (x, y) in pixels(window, step) {
        look(x, y, &mut counts);
    }
    for (k, own) in boxes.iter().enumerate() {
        let Some(own) = own else { continue };
        for (x, y) in pixels(overlap(window, *own), [1, 1]) {
            if counts.get(k).is_none_or(|&n| n > 0) {
                break;
            }
            look(x, y, &mut counts);
        }
    }
    counts
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Rectangles front to back; `None` stands for the background.
    fn seen(window: PixelRect, objects: &[PixelRect]) -> (Vec<u32>, usize) {
        let boxes: Vec<_> = objects.iter().map(|r| Some(*r)).collect();
        let mut asked = 0;
        let counts = visible_pixels(window, &boxes, |x, y| {
            asked += 1;
            objects
                .iter()
                .position(|r| r[0] <= x && x < r[2] && r[1] <= y && y < r[3])
        });
        (counts, asked)
    }

    /// A 640 x 640 window has cells of 10 x 10 pixels, sampled at 0, 10, 20, ...
    const WINDOW: PixelRect = [0, 0, 640, 640];

    #[test]
    fn the_grid_counts_what_is_in_front() {
        let (counts, _) = seen(WINDOW, &[[200, 200, 400, 400], [300, 300, 500, 500]]);
        // 20 x 20 samples; the same less the 10 x 10 that the first one hides.
        assert_eq!(counts, [400, 300]);
    }

    #[test]
    fn an_object_between_the_samples_is_found() {
        let (counts, _) = seen(WINDOW, &[[1, 1, 9, 9], [635, 231, 636, 232]]);
        assert_eq!(counts, [1, 1]);
    }

    #[test]
    fn a_hidden_object_is_not_found_and_no_pixel_is_asked_twice() {
        let front = [200, 200, 400, 400];
        let (counts, asked) = seen(
            WINDOW,
            &[front, [250, 250, 350, 350], front, [300, 300, 401, 301]],
        );
        // The last one shows only in the column x = 400, which the grid samples. The search for the
        // third looks at all 200 x 200 pixels it covers, and each of them shows the first.
        assert_eq!(counts, [200 * 200, 0, 0, 1]);
        // The grid, then the 200 x 200 pixels it had not already asked about.
        assert_eq!(asked, 64 * 64 + 200 * 200 - 20 * 20);
    }

    #[test]
    fn only_the_window_counts() {
        let (counts, _) = seen([10, 20, 13, 22], &[[0, 0, 10, 100], [12, 21, 50, 50]]);
        assert_eq!(counts, [0, 1]);
        assert_eq!(seen([5, 5, 5, 9], &[[0, 0, 10, 10]]), (vec![0], 0));
        // An object that is not looked for still hides the one behind it.
        let counts = visible_pixels([0, 0, 2, 2], &[None, Some([0, 0, 2, 2])], |_, _| Some(0));
        assert_eq!(counts, [4, 0]);
    }
}
