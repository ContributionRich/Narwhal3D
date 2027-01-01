// SPDX-License-Identifier: GPL-3.0-or-later
//! LinetypeDisplay (#1787) and PrintDisplay (#1788): the viewports draw dashed
//! linetypes and print widths ([`crate::linetype`]). Display only: the toggles are saved
//! with the document (`Document::bind_display_toggles`) and record no Undo step; curve
//! geometry, linetype and print-width assignments are unchanged.
//!
//! The wire styles are resolved here from the document (ByLayer, ByParent, by object;
//! `SetLinetype` and the print width properties change them) and handed to the renderer
//! with each upload.
use super::{App, Changed};
use crate::linetype::{self as lt, OwnerStyle, WireStyles};
use narwhal_host_document as hd;
use narwhal_pure_core::print2d as p2;

pub(super) const LINETYPE: &str = "LinetypeDisplay";
pub(super) const PRINT: &str = "PrintDisplay";

/// The styles of `scene` objects (owners) from the document and its toggles.
pub fn wire_styles(doc: &hd::Document, ids: &[[u8; 16]]) -> WireStyles {
    let t = doc.display_toggles();
    let mut out = WireStyles::default();
    for id in ids {
        let id = hd::Id(*id);
        let mut st = OwnerStyle::default();
        let Some(o) = doc.object(id) else {
            out.per_owner.push(st);
            continue;
        };
        let at = &o.attributes;
        if t.linetypes {
            if let Ok(Some(l)) = doc.object_linetype(id, None) {
                if let Some(px) = lt::pattern_px(&l.segments, at.linetype_scale) {
                    // OURS: past the shader's table a pattern draws continuous.
                    st.pattern = out.intern(px).unwrap_or(0);
                }
            }
        }
        if t.print_widths {
            let layer_w = doc.layer(at.layer).map_or(0.0, |l| l.plot_weight);
            let w = p2::resolve_width(
                i32::from(at.print_width_source),
                at.print_width,
                layer_w,
                0.0,
            );
            st.half_width_px = lt::print_half_width_px(w.unwrap_or(0.0), t.print_thickness);
        }
        out.per_owner.push(st);
    }
    out
}

/// The toggle state a word gives (On, Off, Toggle; Yes/No as On/Off).
fn state(value: &str, now: bool) -> Result<bool, String> {
    match value.to_ascii_lowercase().as_str() {
        "on" | "yes" | "true" => Ok(true),
        "off" | "no" | "false" => Ok(false),
        "toggle" | "" => Ok(!now),
        _ => Err(format!("State must be On, Off or Toggle, not \"{value}\"")),
    }
}

impl App {
    /// Re-resolves the wire styles when the document or its toggles changed.
    pub(super) fn sync_wire_styles(&mut self) {
        let Some(doc) = self.history.authority.as_ref().map(|a| &a.doc) else {
            return;
        };
        let objects = &self.scene.doc.objects;
        let ids_key = objects.iter().fold(objects.len() as u64, |h, o| {
            h.rotate_left(5) ^ u64::from_le_bytes(o.id[..8].try_into().unwrap())
        });
        let t = doc.display_toggles();
        let key = (
            doc.revision(),
            ids_key,
            t.linetypes,
            t.print_widths,
            t.print_thickness.to_bits(),
        );
        if self.wire_styles_key == Some(key) {
            return;
        }
        self.wire_styles_key = Some(key);
        let ids: Vec<[u8; 16]> = objects.iter().map(|o| o.id).collect();
        let styles = wire_styles(doc, &ids);
        if *self.scene.wire_styles != styles {
            self.scene.wire_styles = std::sync::Arc::new(styles);
            self.scene.upload_dirty = true;
        }
    }

    /// LinetypeDisplay / PrintDisplay typed (with options on the line).
    pub(super) fn display_toggle_command(&mut self, line: &str) -> Option<Changed> {
        let mut words = line.split_whitespace();
        let word = words.next()?.trim_start_matches(['_', '-', '!']);
        let name = [LINETYPE, PRINT]
            .into_iter()
            .find(|n| n.eq_ignore_ascii_case(word))?;
        self.hud.cmd.set_last(name);
        let rest: Vec<&str> = words.collect();
        let message = match self.run_display_toggle(name, &rest) {
            Ok(m) => m,
            Err(e) => format!("{name}: {e}; nothing changed"),
        };
        self.hud.cmd.message(message);
        self.sync();
        Some(Changed {
            redraw: true,
            upload: true,
            geometry: false,
        })
    }

    fn run_display_toggle(&mut self, name: &str, words: &[&str]) -> Result<String, String> {
        self.ensure_authority()?;
        let doc = &mut self.history.authority.as_mut().ok_or("no document")?.doc;
        let mut t = doc.display_toggles();
        if name == LINETYPE {
            let mut on = !t.linetypes;
            for w in words {
                let (k, v) = w.split_once('=').unwrap_or(("State", w));
                if !k.eq_ignore_ascii_case("State") {
                    return Err(format!("unknown option '{w}' (State=On|Off|Toggle)"));
                }
                on = state(v, t.linetypes)?;
            }
            t.linetypes = on;
        } else {
            let mut on = !t.print_widths;
            for w in words {
                let (k, v) = w.split_once('=').unwrap_or(("State", w));
                if k.eq_ignore_ascii_case("State") {
                    on = state(v, t.print_widths)?;
                } else if k.eq_ignore_ascii_case("Scale") || k.eq_ignore_ascii_case("Thickness") {
                    // MEASURED help: "Scale (Model viewports only) ... increases or
                    // decreases the thickness with a factor". `Thickness` (this app's
                    // earlier name) is still accepted.
                    let x: f64 = v
                        .parse()
                        .map_err(|_| format!("Scale must be a number, not \"{v}\""))?;
                    if !(x.is_finite() && x > 0.0) {
                        return Err("Scale must be above 0".into());
                    }
                    t.print_thickness = x;
                } else if k.eq_ignore_ascii_case("Color") {
                    // MEASURED Color=Print|Display: Display is how objects draw now.
                    match v.to_ascii_lowercase().as_str() {
                        "display" => {}
                        "print" => return Err("Color=Print is not implemented yet".into()),
                        _ => return Err(format!("Color must be Print or Display, not \"{v}\"")),
                    }
                } else if k.eq_ignore_ascii_case("Viewport") {
                    // MEASURED Viewport=Model|Layout: this app has model viewports only.
                    match v.to_ascii_lowercase().as_str() {
                        "model" => {}
                        "layout" => {
                            return Err("Viewport=Layout is not implemented yet (no layouts)".into())
                        }
                        _ => return Err(format!("Viewport must be Model or Layout, not \"{v}\"")),
                    }
                } else if k.eq_ignore_ascii_case("Scope") {
                    // MEASURED Scope=Document|Global: the setting is the document's.
                    match v.to_ascii_lowercase().as_str() {
                        "document" => {}
                        "global" => return Err("Scope=Global is not implemented yet".into()),
                        _ => return Err(format!("Scope must be Document or Global, not \"{v}\"")),
                    }
                } else if k.eq_ignore_ascii_case("DetailBorder") {
                    return Err(
                        "the DetailBorder option is not implemented yet (no layouts)".into(),
                    );
                } else {
                    return Err(format!(
                        "unknown option '{w}' (State=On|Off|Toggle, Color=Display, Scale=<number>, Viewport=Model, Scope=Document)"
                    ));
                }
            }
            t.print_widths = on;
        }
        doc.bind_display_toggles(t).map_err(|e| e.to_string())?;
        Ok(if name == LINETYPE {
            format!(
                "Linetype display {}",
                if t.linetypes { "on" } else { "off" }
            )
        } else {
            format!(
                "Print display {} (Scale={})",
                if t.print_widths { "on" } else { "off" },
                t.print_thickness
            )
        })
    }
}

#[cfg(test)]
#[path = "display_toggles_tests.rs"]
mod tests;
