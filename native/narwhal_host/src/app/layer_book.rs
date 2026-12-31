//! SPDX-License-Identifier: GPL-3.0-or-later
//! LayerBook (#1546): page through the layers, showing one layer's objects at a time.
//!
//! A viewing aid: only the display shows one layer (`authority::display_cache_on_layer`);
//! the document's layer visibility, locks and current layer are never changed, so a save
//! made meanwhile writes them as they were, there is no Undo step and the document is not
//! marked modified. Enter, Esc or the end of the command shows the whole display again.
//!
//! OURS: the pages are the layers holding at least one drawable object, in layer-list
//! order with each layer's sublayers after it; Next / Previous wrap; First / Last. Locked
//! layers page like the others and stay locked.
use super::*;

/// The pages and the one shown.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Session {
    pub pages: Vec<hd::Id>,
    pub at: usize,
}

pub(super) const OPTIONS: [&str; 4] = ["Next", "Previous", "First", "Last"];

/// The layers of `doc` in layer-list order, each followed by its sublayers.
fn tree_order(doc: &hd::Document) -> Vec<hd::Id> {
    fn visit(doc: &hd::Document, parent: hd::Id, out: &mut Vec<hd::Id>) {
        for l in doc.layers().iter().filter(|l| l.parent == parent) {
            if !out.contains(&l.id) {
                out.push(l.id);
                visit(doc, l.id, out);
            }
        }
    }
    let mut out = Vec::new();
    visit(doc, hd::Id::NIL, &mut out);
    // A layer whose parent is missing still pages, last.
    for l in doc.layers() {
        if !out.contains(&l.id) {
            out.push(l.id);
        }
    }
    out
}

/// The layers holding a drawable object (not hidden, not a block member), in page order.
pub(super) fn pages(doc: &hd::Document) -> Vec<hd::Id> {
    let used: std::collections::HashSet<hd::Id> = doc
        .objects()
        .filter(|o| {
            let a = &o.attributes;
            a.visible && a.mode != hd::MODE_HIDDEN && a.mode != hd::MODE_BLOCK_MEMBER
        })
        .map(|o| o.attributes.layer)
        .collect();
    tree_order(doc)
        .into_iter()
        .filter(|l| used.contains(l))
        .collect()
}

impl App {
    /// The command started: the first page shows.
    pub(super) fn layer_book_start(&mut self) -> Changed {
        let Some(a) = self.history.authority.as_ref() else {
            return self.curve_tool_end("LayerBook: no document".into(), false);
        };
        let pages = pages(&a.doc);
        if pages.is_empty() {
            return self.curve_tool_end("LayerBook: the document has no objects".into(), false);
        }
        let r = self.crv_tool.as_mut().expect("running");
        r.layer_book = Session { pages, at: 0 };
        self.layer_book_show()
    }

    /// Shows the current page's layer only and names it.
    fn layer_book_show(&mut self) -> Changed {
        let r = self.crv_tool.as_ref().expect("running");
        let (pages, at) = (r.layer_book.pages.clone(), r.layer_book.at);
        let a = self.history.authority.as_ref().expect("authority");
        let layer = pages[at];
        let name = a
            .doc
            .layer_full_path(layer)
            .unwrap_or_else(|| "(unnamed)".into());
        match crate::authority::display_cache_on_layer(&a.doc, layer) {
            Ok(shown) => self.scene.doc = shown,
            Err(e) => {
                self.layer_book_restore();
                return self.curve_tool_end(format!("LayerBook: {e}"), false);
            }
        }
        self.scene.rebuild();
        self.hud.cmd.message(format!(
            "LayerBook: layer {name} ({} of {})",
            at + 1,
            pages.len()
        ));
        self.ask_curve_tool();
        Changed {
            redraw: true,
            upload: true,
            ..Default::default()
        }
    }

    /// Next / Previous / First / Last.
    pub(super) fn layer_book_option(&mut self, opt: &str) -> Changed {
        let r = self.crv_tool.as_mut().expect("running");
        let s = &mut r.layer_book;
        let n = s.pages.len();
        s.at = match opt {
            "Next" => (s.at + 1) % n,
            "Previous" => (s.at + n - 1) % n,
            "First" => 0,
            "Last" => n - 1,
            _ => return self.curve_tool_say(format!("Unknown option \"{opt}\""), false),
        };
        self.layer_book_show()
    }

    /// A typed answer: an option, or Enter to finish.
    pub(super) fn layer_book_input(&mut self, text: &str) -> Changed {
        if text.is_empty() {
            self.layer_book_restore();
            return self.curve_tool_end(String::new(), false);
        }
        let options: Vec<String> = OPTIONS.iter().map(|o| o.to_string()).collect();
        match match_option(text, &options) {
            Some((opt, _)) => self.layer_book_option(&opt),
            None => self.curve_tool_say(format!("Unknown answer \"{text}\""), false),
        }
    }

    /// The whole display again, from the unchanged document.
    pub(super) fn layer_book_restore(&mut self) {
        if let Err(e) = self.history.refresh_all(&mut self.scene.doc) {
            self.hud.cmd.message(format!("LayerBook: {e}"));
        }
        self.scene.rebuild();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::{app, typed};

    /// Lines on A, C and C::D; B empty; B off before the command.
    fn book() -> App {
        let mut a = app();
        for x in 0..3 {
            typed(&mut a, &format!("Line\nw{x},0,0\nw{x},4,0\n"));
        }
        let h = a.history.authority.as_mut().unwrap();
        let base = hd::Layer {
            visible: true,
            locked: false,
            ..h.doc.layers()[0].clone()
        };
        let objects: Vec<hd::Id> = h.doc.object_ids().to_vec();
        h.step("Layers", |t| {
            let la = t.add_layer_path("A", &base)?;
            t.add_layer_path(
                "B",
                &hd::Layer {
                    visible: false,
                    ..base.clone()
                },
            )?;
            let lc = t.add_layer_path("C", &base)?;
            let ld = t.add_layer_path("C::D", &base)?;
            for (o, l) in objects.iter().zip([la, lc, ld]) {
                t.set_object_layer(*o, l)?;
            }
            Ok(())
        })
        .unwrap();
        a.history.refresh_all(&mut a.scene.doc).unwrap();
        a.scene.rebuild();
        a
    }

    fn shown_layer(a: &App) -> Vec<String> {
        let d = &a.history.authority.as_ref().unwrap().doc;
        a.scene
            .doc
            .objects
            .iter()
            .map(|o| {
                let l = d.object(hd::Id(o.id)).unwrap().attributes.layer;
                d.layer_full_path(l).unwrap()
            })
            .collect()
    }

    fn last(a: &App) -> String {
        a.hud.cmd.transcript().last().cloned().unwrap_or_default()
    }

    #[test]
    fn layer_book_pages_populated_layers_and_wraps() {
        if !narwhal_host_document::opennurbs_available() {
            return;
        }
        let mut a = book();
        let undo = a.history.authority.as_ref().unwrap().doc.undo_count();
        typed(&mut a, "LayerBook\n");
        assert_eq!(shown_layer(&a), ["A"], "{:?}", a.hud.cmd.transcript());
        assert!(last(&a).ends_with("layer A (1 of 3)"), "{}", last(&a));
        typed(&mut a, "Next\n");
        assert_eq!(shown_layer(&a), ["C"]);
        typed(&mut a, "Next\n");
        assert_eq!(shown_layer(&a), ["C::D"]);
        typed(&mut a, "Next\n");
        assert_eq!(shown_layer(&a), ["A"], "wraps to the first");
        typed(&mut a, "Previous\n");
        assert_eq!(shown_layer(&a), ["C::D"], "wraps to the last");
        typed(&mut a, "First\n");
        assert_eq!(shown_layer(&a), ["A"]);
        typed(&mut a, "Last\n");
        assert_eq!(shown_layer(&a), ["C::D"]);
        // The document is untouched while paging: a save writes the original state.
        let d = &a.history.authority.as_ref().unwrap().doc;
        let b = d.layer(d.layer_by_path("B").unwrap()).unwrap();
        assert!(!b.visible);
        let a_on = d.layer(d.layer_by_path("A").unwrap()).unwrap();
        assert!(a_on.visible);
        typed(&mut a, "\n");
        assert!(a.crv_tool.is_none());
        assert_eq!(shown_layer(&a), ["A", "C", "C::D"], "all shown again");
        let d = &a.history.authority.as_ref().unwrap().doc;
        assert_eq!(d.undo_count(), undo, "no Undo step");
    }

    #[test]
    fn layer_book_escape_restores_and_empty_document_refuses() {
        if !narwhal_host_document::opennurbs_available() {
            return;
        }
        let mut a = book();
        typed(&mut a, "LayerBook\nNext\n");
        assert_eq!(shown_layer(&a), ["C"]);
        a.curve_tool_escape();
        assert!(a.crv_tool.is_none());
        assert_eq!(shown_layer(&a), ["A", "C", "C::D"]);
        let mut e = app();
        let _ = e.ensure_authority();
        typed(&mut e, "LayerBook\n");
        assert!(e.crv_tool.is_none());
        assert!(
            last(&e).contains("the document has no objects"),
            "{}",
            last(&e)
        );
    }
}
