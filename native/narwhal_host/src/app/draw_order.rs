// SPDX-License-Identifier: GPL-3.0-or-later
//! BringToFront, SendToBack, BringForward, SendBackward and ClearDrawOrder
//! (#1660-#1664). Each object's draw order is openNURBS' own `m_display_order`, saved in
//! the file; no geometry changes, and each run that changes something is one Undo step.
//!
//! OURS: the draw sequence is by value, creation order among equals; the view lets it
//! settle what lies at the same depth (it does not draw a far object over a near one).
use super::{App, Changed};
use narwhal_host_document as hd;

const NAMES: [&str; 5] = [
    "BringToFront",
    "SendToBack",
    "BringForward",
    "SendBackward",
    "ClearDrawOrder",
];

/// Curves, hatches, text dots, text, leaders, dimensions, centre marks and points
/// (MEASURED, help BringToFront: curves, hatches, annotations, details and points).
pub(super) fn ordered_class(class: &str) -> bool {
    matches!(
        class,
        "ON_Point"
            | "ON_LineCurve"
            | "ON_ArcCurve"
            | "ON_PolylineCurve"
            | "ON_NurbsCurve"
            | "ON_PolyCurve"
            | "ON_CurveOnSurface"
            | "ON_CurveProxy"
            | "ON_Hatch"
            | "ON_TextDot"
            | "ON_Text"
            | "ON_Leader"
            | "ON_DimLinear"
            | "ON_DimAngular"
            | "ON_DimRadial"
            | "ON_DimOrdinate"
            | "ON_Centermark"
    )
}

/// `of`'s distinct values, ascending.
fn distinct(of: impl Iterator<Item = i32>) -> Vec<i32> {
    let mut v: Vec<i32> = of.collect();
    v.sort_unstable();
    v.dedup();
    v
}

/// The new values that put the selected objects above (`front`) or below every other.
/// `items` are (value, selected) in creation order. Selected objects keep their order
/// among themselves; one already strictly there is left alone.
fn to_end(items: &[(i32, bool)], front: bool) -> Option<Vec<i32>> {
    let others = items.iter().filter(|x| !x.1).map(|x| x.0).chain([0]);
    let chosen = distinct(items.iter().filter(|x| x.1).map(|x| x.0));
    let (&low, &high) = (chosen.first()?, chosen.last()?);
    let base = if front {
        let m = others.max()?;
        if low > m {
            return Some(items.iter().map(|x| x.0).collect());
        }
        m.checked_add(1)?
    } else {
        let m = others.min()?;
        if high < m {
            return Some(items.iter().map(|x| x.0).collect());
        }
        m.checked_sub(i32::try_from(chosen.len()).ok()?)?
    };
    base.checked_add(i32::try_from(chosen.len() - 1).ok()?)?;
    Some(
        items
            .iter()
            .map(|&(v, on)| match chosen.binary_search(&v) {
                Ok(k) if on => base + k as i32,
                _ => v,
            })
            .collect(),
    )
}

/// The values after every selected object moved one step up (`up`) or down the draw
/// sequence, changing as few values as a single pass can.
fn one_step(items: &[(i32, bool)], up: bool) -> Option<Vec<i32>> {
    let mut seq: Vec<usize> = (0..items.len()).collect();
    seq.sort_by_key(|&i| items[i].0);
    let before = seq.clone();
    let swap = |seq: &mut Vec<usize>, a: usize, b: usize, moving: usize| {
        let other = a + b - moving;
        if items[seq[moving]].1 && !items[seq[other]].1 {
            seq.swap(a, b);
        }
    };
    let n = seq.len();
    if up {
        for i in (0..n.saturating_sub(1)).rev() {
            swap(&mut seq, i, i + 1, i);
        }
    } else {
        for i in 1..n {
            swap(&mut seq, i - 1, i, i);
        }
    }
    let old: Vec<i32> = items.iter().map(|x| x.0).collect();
    if seq == before {
        return Some(old);
    }
    // `later` must draw after `earlier`: a strictly higher value unless creation order
    // already says so.
    let gap = |earlier: usize, later: usize| i32::from(later < earlier);
    let mut raised = old.clone();
    let mut raise = Some(());
    for w in seq.windows(2) {
        match raised[w[0]].checked_add(gap(w[0], w[1])) {
            Some(least) => raised[w[1]] = raised[w[1]].max(least),
            None => raise = None,
        }
    }
    let mut lowered = old.clone();
    let mut lower = Some(());
    for w in seq.windows(2).rev() {
        match lowered[w[1]].checked_sub(gap(w[0], w[1])) {
            Some(most) => lowered[w[0]] = lowered[w[0]].min(most),
            None => lower = None,
        }
    }
    let changes = |v: &[i32]| v.iter().zip(&old).filter(|(a, b)| a != b).count();
    match (raise, lower) {
        (Some(()), Some(())) => Some(if changes(&raised) < changes(&lowered) {
            raised
        } else {
            lowered
        }),
        (Some(()), None) => Some(raised),
        (None, Some(())) => Some(lowered),
        (None, None) => None,
    }
}

impl App {
    /// True when the selection prompt for `cmd` must not pick shown object `k`: the
    /// draw-order commands select only objects that take a draw order (MEASURED, help
    /// BringToFront).
    pub(super) fn draw_order_pick_filtered(&self, cmd: &str, k: u32) -> bool {
        let word = cmd.split_whitespace().next().unwrap_or("");
        if !NAMES.iter().any(|n| n.eq_ignore_ascii_case(word)) {
            return false;
        }
        let Some(o) = self.scene.doc.objects.get(k as usize) else {
            return true;
        };
        !self
            .history
            .authority
            .as_ref()
            .and_then(|a| a.doc.object(hd::Id(o.id)))
            .is_some_and(|o| ordered_class(&o.geometry.class))
    }

    /// The draw-order commands; None: `line` is another command.
    pub(super) fn draw_order_command(&mut self, line: &str) -> Option<Changed> {
        let mut words = line.split_whitespace();
        let word = words.next()?.trim_start_matches(['_', '-', '!']);
        let name = NAMES.into_iter().find(|n| n.eq_ignore_ascii_case(word))?;
        let done = if words.next().is_some() {
            Err(format!("{name} takes no options"))
        } else {
            self.run_draw_order(name)
        };
        match done {
            Ok(m) | Err(m) => self.hud.cmd.message(m),
        }
        self.sync();
        Some(Changed {
            redraw: true,
            upload: true,
            geometry: true,
        })
    }

    fn run_draw_order(&mut self, name: &str) -> Result<String, String> {
        self.ensure_authority()?;
        let picked = self.scene.selected_ids();
        if picked.is_empty() {
            return Err(format!("{name}: select objects first"));
        }
        let shown: std::collections::HashSet<[u8; 16]> =
            self.scene.doc.objects.iter().map(|o| o.id).collect();
        let a = self.history.authority.as_mut().ok_or("no document")?;
        let order_of = |o: &hd::Object| o.attributes.draw_order;
        let edits: Vec<(hd::Id, i32)>;
        // MEASURED (help BringToFront): other objects cannot be selected for these
        // commands, so a mixed selection orders the ones that can and ignores the rest.
        let chosen: Vec<[u8; 16]> = picked
            .iter()
            .copied()
            .filter(|&id| {
                a.doc
                    .object(hd::Id(id))
                    .is_some_and(|o| ordered_class(&o.geometry.class))
            })
            .collect();
        if chosen.is_empty() {
            return Err(format!(
                "{name}: select curves, hatches, annotations or points"
            ));
        }
        let ignored = picked.len() - chosen.len();
        let mut skipped = 0;
        if name == "ClearDrawOrder" {
            edits = chosen
                .iter()
                .filter_map(|&id| a.doc.object(hd::Id(id)))
                .filter(|o| order_of(o) != 0)
                .map(|o| (o.id, 0))
                .collect();
            skipped = chosen.len() - edits.len();
        } else {
            // The step commands count what is shown; the end commands pass hidden
            // objects too, so that none turns up beyond the moved ones later.
            let stepping = name == "BringForward" || name == "SendBackward";
            let stack: Vec<&hd::Object> = a
                .doc
                .objects()
                .filter(|o| ordered_class(&o.geometry.class))
                .filter(|o| !stepping || shown.contains(&o.id.0))
                .collect();
            let items: Vec<(i32, bool)> = stack
                .iter()
                .map(|o| (order_of(o), chosen.contains(&o.id.0)))
                .collect();
            let new = match name {
                "BringToFront" => to_end(&items, true),
                "SendToBack" => to_end(&items, false),
                "BringForward" => one_step(&items, true),
                _ => one_step(&items, false),
            }
            .ok_or_else(|| format!("{name}: the draw order values are used up"))?;
            edits = stack
                .iter()
                .zip(new)
                .filter(|(o, v)| order_of(o) != *v)
                .map(|(o, v)| (o.id, v))
                .collect();
        }
        let mut skipped = match skipped {
            0 => String::new(),
            n => format!("; {n} without a draw order skipped"),
        };
        if ignored > 0 {
            skipped += &format!("; {ignored} object(s) that take no draw order ignored");
        }
        if edits.is_empty() {
            return Ok(format!("{name}: nothing to change{skipped}"));
        }
        let mut t = a.doc.begin(name);
        for &(id, order) in &edits {
            if let Err(e) = t.set_object_draw_order(id, order) {
                t.cancel();
                return Err(format!("{name}: {}", e.message()));
            }
        }
        t.commit();
        self.history.refresh_all(&mut self.scene.doc)?;
        self.scene.keep_after_rebuild = picked;
        self.scene.rebuild();
        Ok(format!(
            "{name}: {} object(s) changed{skipped}",
            edits.len()
        ))
    }
}

#[cfg(test)]
#[path = "draw_order_tests.rs"]
mod tests;
