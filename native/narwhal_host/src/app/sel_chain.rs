// SPDX-License-Identifier: GPL-3.0-or-later
//! SelChain (#1393): the curves connected end to end with a picked one. The walk is
//! `narwhal_pure_core::curve_chain`; the prompt runs with the curve tools (`curves1`).
//!
//! OURS: a locked curve cannot be selected, so a chain ends at it; the chain is added to
//! the selection; tangency allows the document's angle tolerance.
use super::{App, Changed};
use crate::document::Geometry;
use narwhal_host_document as hd;
use narwhal_pure_core::curve_chain::{chain, Ends};
use narwhal_pure_core::merge_curves::Curve;

const CONTINUITY: [&str; 2] = ["Position", "Tangency"];
const DIRECTION: [&str; 3] = ["Both", "Forward", "Backward"];

/// `ChainContinuity` and `Direction`, as places in the lists above.
#[derive(Clone, Copy, Default)]
pub(super) struct Options {
    continuity: usize,
    direction: usize,
}

/// The answer `value` among `all`: a name or the start of only one; no value takes the next.
fn choice(all: &[&str], now: usize, value: Option<&str>) -> Option<usize> {
    let Some(v) = value else {
        return Some((now + 1) % all.len());
    };
    let v = v.to_ascii_lowercase();
    let mut hits = (0..all.len()).filter(|k| all[*k].to_ascii_lowercase().starts_with(&v));
    hits.next()
        .filter(|_| !v.is_empty() && hits.next().is_none())
}

impl Options {
    pub(super) fn shown(&self) -> Vec<String> {
        vec![
            format!("ChainContinuity={}", CONTINUITY[self.continuity]),
            format!("Direction={}", DIRECTION[self.direction]),
        ]
    }

    /// Sets the option `name`; the message says why not.
    pub(super) fn set(&mut self, name: &str, value: Option<&str>) -> Result<(), String> {
        let (all, now): (&[&str], _) = match name {
            "ChainContinuity" => (&CONTINUITY, &mut self.continuity),
            _ => (&DIRECTION, &mut self.direction),
        };
        *now = choice(all, *now, value)
            .ok_or_else(|| format!("{name} must be one of {}", all.join(", ")))?;
        Ok(())
    }
}

impl App {
    /// The chain through the one curve of `ids` is added to the selection, which is no Undo
    /// step, and the command ends. What is no chain is refused by name and asked for again.
    pub(super) fn sel_chain(&mut self, ids: &[hd::Id], options: Options) -> Changed {
        let found = match self.chain_through(ids, options) {
            Ok(f) => f,
            Err(e) => return self.curve_tool_say(format!("SelChain: {e}"), false),
        };
        let before = self.scene.selected.len();
        self.scene.selected.extend(found);
        self.scene.selected.sort_unstable();
        self.scene.selected.dedup();
        let line = match self.scene.selected.len() - before {
            0 => "No objects added to selection.".to_string(),
            1 => "1 curve added to selection.".to_string(),
            n => format!("{n} curves added to selection."),
        };
        Changed {
            upload: true,
            ..self.curve_tool_end(line, false)
        }
    }

    pub(super) fn chain_through(
        &self,
        ids: &[hd::Id],
        options: Options,
    ) -> Result<Vec<u32>, String> {
        let [id] = ids else {
            return Err("select one curve".into());
        };
        let doc = &self.scene.doc;
        let name = self.label_of(*id);
        let seed = doc
            .objects
            .iter()
            .position(|o| o.id == id.0)
            .ok_or_else(|| format!("'{name}' is not in the document"))?;
        if !matches!(doc.objects[seed].geometry, Geometry::Curve(_)) {
            return Err(format!("'{name}' is not a curve"));
        }
        if doc.locked.contains(&id.0) {
            return Err(format!("'{name}' is locked"));
        }
        let ends: Vec<Option<Ends>> = doc
            .objects
            .iter()
            .map(|o| match &o.geometry {
                Geometry::Curve(c) if !doc.locked.contains(&o.id) => Ends::of(&Curve {
                    order: c.order,
                    knots: c.knots.clone(),
                    cvs: c.cvs.clone(),
                    rational: c.rational,
                }),
                _ => None,
            })
            .collect();
        let authority = self.history.authority.as_ref().ok_or("no document")?;
        let turn = authority.doc.angle_tolerance_degrees().to_radians();
        let turn = (CONTINUITY[options.continuity] == "Tangency").then_some(turn);
        // From the start of the curve, and from its end.
        let leave = match DIRECTION[options.direction] {
            "Forward" => [false, true],
            "Backward" => [true, false],
            _ => [true, true],
        };
        let found = chain(&ends, seed, self.model_tolerance(), turn, leave);
        Ok(found.into_iter().map(|k| k as u32).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{app, typed};
    use super::*;

    fn last(a: &App) -> String {
        a.hud.cmd.transcript().last().cloned().unwrap_or_default()
    }

    fn steps(a: &App) -> usize {
        a.history.authority.as_ref().unwrap().doc.undo_count()
    }

    /// Three segments end to end with a corner after the second, one 0.5 further on, one
    /// that starts on the first's middle, and a point.
    fn segments() -> (App, Vec<String>) {
        let mut a = app();
        for l in [
            "0,0,0\n4,0,0",
            "8,0,0\n4,0,0",
            "8,0,0\n8,4,0",
            "8,4.5,0\n8,8,0",
            "2,0,0\n2,4,0",
        ] {
            typed(&mut a, &format!("Line\n{l}\n"));
        }
        typed(&mut a, "Point\n0,9,0\n");
        assert_eq!(a.scene.doc.objects.len(), 6, "{}", last(&a));
        a.scene.selected.clear();
        let ids = a.scene.doc.objects.iter().map(|o| o.id_string()).collect();
        (a, ids)
    }

    /// The connected ones only, whichever is picked, and no Undo step.
    #[test]
    fn sel_chain_selects_the_connected_curves_only() {
        let (mut a, ids) = segments();
        let before = steps(&a);
        for id in &ids[..3] {
            a.scene.selected.clear();
            typed(&mut a, &format!("SelChain\n{id}\n"));
            assert_eq!(a.scene.selected, [0, 1, 2], "{}", last(&a));
            assert_eq!(last(&a), "3 curves added to selection.");
            assert!(a.crv_tool.is_none(), "one pick, then done");
        }
        // Added to what is selected.
        a.scene.selected = vec![0, 5];
        typed(&mut a, &format!("SelChain\n{}\n", ids[1]));
        assert_eq!(a.scene.selected, [0, 1, 2, 5]);
        assert_eq!(last(&a), "2 curves added to selection.");
        // A single curve selected first is taken with Enter.
        a.scene.selected = vec![3];
        typed(&mut a, "SelChain\n\n");
        assert_eq!(a.scene.selected, [3]);
        assert_eq!(last(&a), "No objects added to selection.");
        assert_eq!(steps(&a), before, "a selection is no Undo step");
    }

    #[test]
    fn sel_chain_tangency_stops_at_a_corner() {
        let (mut a, ids) = segments();
        typed(
            &mut a,
            &format!("SelChain\nChainContinuity=Tangency\n{}\n", ids[0]),
        );
        assert_eq!(a.scene.selected, [0, 1], "{}", last(&a));
        a.scene.selected.clear();
        typed(
            &mut a,
            &format!("SelChain\nChainContinuity=T\n{}\n", ids[2]),
        );
        assert_eq!(a.scene.selected, [2]);
    }

    /// The second segment runs back to the first: forward from it is the first.
    #[test]
    fn sel_chain_goes_one_way_when_asked() {
        let (mut a, ids) = segments();
        for (way, found) in [("Forward", [0, 1]), ("Backward", [1, 2])] {
            a.scene.selected.clear();
            typed(&mut a, &format!("SelChain\nDirection={way}\n{}\n", ids[1]));
            assert_eq!(a.scene.selected, found, "{way}");
        }
        typed(&mut a, "SelChain\nDirection\n");
        assert_eq!(
            a.curve_tool_prompt().unwrap(),
            "Select a curve of the chain ( ChainContinuity=Position  Direction=Forward ):"
        );
        typed(&mut a, "Direction=Up\n");
        assert_eq!(last(&a), "Direction must be one of Both, Forward, Backward");
    }

    /// Refused by name, and asked again; a locked curve ends the chain. The toolbar button
    /// and a click run it.
    #[test]
    fn sel_chain_refuses_by_name_and_takes_a_click() {
        let (mut a, ids) = segments();
        typed(&mut a, &format!("SelChain\n{}\n", ids[5]));
        assert!(last(&a).ends_with("is not a curve"), "{}", last(&a));
        assert!(a.crv_tool.is_some(), "asks again");
        typed(&mut a, &format!("{} {}\n", ids[0], ids[1]));
        assert_eq!(last(&a), "SelChain: select one curve");
        assert!(a.scene.selected.is_empty());
        let locked = a.scene.doc.objects[1].id;
        a.scene.doc.locked.insert(locked);
        typed(&mut a, &format!("{}\n", ids[1]));
        assert!(last(&a).ends_with("is locked"), "{}", last(&a));
        typed(&mut a, &format!("{}\n", ids[0]));
        assert_eq!(a.scene.selected, [0], "{}", last(&a));
        a.scene.doc.locked.clear();
        a.scene.selected.clear();
        a.run_chrome_command("selchain");
        let (x, y) = crate::snap::project(a.scene.camera(), [1.0, 0.0, 0.0]).unwrap();
        a.click(x, y);
        assert_eq!(a.scene.selected, [0, 1, 2], "{}", last(&a));
    }
}
