//! The Layers panel's colour picker and context menu: pure layout and hit testing.
//! No document access here; the host turns a hit into a document transaction.
//!
//! The menu labels and their order are the Python app's `LAYER_MENU` (MEASURED from
//! the reference documentation "Layer context menu options"), limited to the entries
//! the native host implements. The colour palette, swatch sizes and popup geometry
//! are OURS.

/// Swatch edge, gap and padding in pixels (OURS).
pub const SWATCH: f64 = 22.0;
pub const GAP: f64 = 4.0;
pub const PAD: f64 = 8.0;
/// Swatches per row (OURS).
pub const COLUMNS: usize = 8;

/// The picker's colours (OURS): black, greys, white, then the primaries and
/// secondaries at full and half strength.
pub const PALETTE: [[u8; 3]; 16] = [
    [0, 0, 0],
    [105, 105, 105],
    [160, 160, 160],
    [255, 255, 255],
    [255, 0, 0],
    [255, 127, 0],
    [255, 255, 0],
    [0, 255, 0],
    [0, 255, 255],
    [0, 0, 255],
    [255, 0, 255],
    [127, 0, 0],
    [127, 63, 0],
    [0, 127, 0],
    [0, 0, 127],
    [127, 0, 127],
];

/// Menu row height and width in pixels (OURS).
pub const MENU_ROW_H: f64 = 22.0;
pub const MENU_W: f64 = 150.0;

/// One context-menu entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuItem {
    SelectObjects,
    ChangeObjectLayer,
    NewLayer,
    NewSublayer,
    OneLayerOn,
    Delete,
    Rename,
    /// Host Layers-panel rows (not in this picker's [`MENU`]).
    SelectSublayerObjects,
    CopyObjectsToLayer,
    DuplicateLayer,
    DuplicateLayerAndObjects,
}

/// The implemented entries, in the reference application's order.
pub const MENU: [(MenuItem, &str); 7] = [
    (MenuItem::SelectObjects, "Select Objects"),
    (MenuItem::ChangeObjectLayer, "Change Object Layer"),
    (MenuItem::NewLayer, "New Layer"),
    (MenuItem::NewSublayer, "New Sublayer"),
    (MenuItem::OneLayerOn, "One Layer On"),
    (MenuItem::Delete, "Delete"),
    (MenuItem::Rename, "Rename"),
];

fn inside(r: [f64; 4], x: f64, y: f64) -> bool {
    x >= r[0] && x < r[0] + r[2] && y >= r[1] && y < r[1] + r[3]
}

/// The picker's background rect `[x, y, w, h]` with its top-left at `at`.
pub fn color_frame(at: [f64; 2]) -> [f64; 4] {
    let rows = PALETTE.len().div_ceil(COLUMNS) as f64;
    let w = 2.0 * PAD + COLUMNS as f64 * SWATCH + (COLUMNS - 1) as f64 * GAP;
    let h = 2.0 * PAD + rows * SWATCH + (rows - 1.0) * GAP;
    [at[0], at[1], w, h]
}

/// Swatch `k`'s rect.
pub fn swatch_rect(at: [f64; 2], k: usize) -> [f64; 4] {
    let (c, r) = ((k % COLUMNS) as f64, (k / COLUMNS) as f64);
    [
        at[0] + PAD + c * (SWATCH + GAP),
        at[1] + PAD + r * (SWATCH + GAP),
        SWATCH,
        SWATCH,
    ]
}

/// The palette index under `(x, y)`, if a swatch is there.
pub fn color_hit(at: [f64; 2], x: f64, y: f64) -> Option<usize> {
    (0..PALETTE.len()).find(|&k| inside(swatch_rect(at, k), x, y))
}

/// The menu's background rect.
pub fn menu_frame(at: [f64; 2]) -> [f64; 4] {
    [at[0], at[1], MENU_W, MENU.len() as f64 * MENU_ROW_H]
}

/// Menu row `k`'s rect.
pub fn menu_row(at: [f64; 2], k: usize) -> [f64; 4] {
    [at[0], at[1] + k as f64 * MENU_ROW_H, MENU_W, MENU_ROW_H]
}

/// The menu entry under `(x, y)`.
pub fn menu_hit(at: [f64; 2], x: f64, y: f64) -> Option<MenuItem> {
    (0..MENU.len())
        .find(|&k| inside(menu_row(at, k), x, y))
        .map(|k| MENU[k].0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_swatch_hits_itself_and_gaps_hit_nothing() {
        let at = [100.0, 50.0];
        for k in 0..PALETTE.len() {
            let r = swatch_rect(at, k);
            assert_eq!(color_hit(at, r[0] + 1.0, r[1] + 1.0), Some(k));
            assert_eq!(color_hit(at, r[0] + r[2] - 0.5, r[1] + r[3] - 0.5), Some(k));
            let f = color_frame(at);
            assert!(r[0] + r[2] <= f[0] + f[2] && r[1] + r[3] <= f[1] + f[3]);
        }
        let r = swatch_rect(at, 0);
        assert_eq!(color_hit(at, r[0] + SWATCH + GAP / 2.0, r[1] + 1.0), None);
        assert_eq!(color_hit(at, at[0] + 1.0, at[1] + 1.0), None);
    }

    #[test]
    fn menu_rows_follow_the_reference_order() {
        let at = [10.0, 10.0];
        let labels: Vec<_> = MENU.iter().map(|m| m.1).collect();
        // The Python app's LAYER_MENU entries it implements, in its order.
        assert_eq!(
            labels,
            [
                "Select Objects",
                "Change Object Layer",
                "New Layer",
                "New Sublayer",
                "One Layer On",
                "Delete",
                "Rename"
            ]
        );
        let items: Vec<_> = MENU.iter().map(|m| m.0).collect();
        use MenuItem::*;
        assert_eq!(
            items,
            [
                SelectObjects,
                ChangeObjectLayer,
                NewLayer,
                NewSublayer,
                OneLayerOn,
                Delete,
                Rename
            ]
        );
        for (k, (item, _)) in MENU.iter().enumerate() {
            let r = menu_row(at, k);
            assert_eq!(menu_hit(at, r[0] + 5.0, r[1] + 5.0), Some(*item));
        }
        assert_eq!(menu_hit(at, at[0] + MENU_W + 1.0, at[1] + 5.0), None);
        assert_eq!(
            menu_hit(
                at,
                at[0] + 5.0,
                at[1] + MENU.len() as f64 * MENU_ROW_H + 1.0
            ),
            None
        );
    }
}
