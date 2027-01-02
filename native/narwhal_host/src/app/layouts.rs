// SPDX-License-Identifier: GPL-3.0-or-later
//! Layout (#1779) adds a layout page; Layouts (#1780) lists, renames, moves, copies and
//! deletes them, one Undo step per change. The pages are the document's
//! (`narwhal_host_document::layouts`) and are saved in the .3dm file.
//!
//! OURS: a new page is A4 landscape. `Units` keeps the page and shows its size in the new
//! unit. A page is named by its name or its place in the list. `Show` shows a page in the
//! active viewport and `Hide` the model again (`crate::page_view`); neither is an Undo step.
//! `InitialDetailCount` is 0 or 1; the one detail (#1778) leaves a tenth of the page's shorter
//! side free around it and fits the model.
use super::docstate::DocPrompt;
use super::measure::fmt_g;
use super::units_typed::{code_name, parse_unit, unit_code};
use super::{App, Changed};
use narwhal_host_document as hd;

pub(super) const LAYOUT: &str = "Layout";
pub(super) const LAYOUTS: &str = "Layouts";
const MILLIMETERS: u32 = 2;

/// The options of `Layout`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Field {
    Width,
    Height,
    Units,
    Details,
}

impl Field {
    const ALL: [Field; 4] = [Field::Width, Field::Height, Field::Units, Field::Details];
    fn word(self) -> &'static str {
        match self {
            Field::Width => "Width",
            Field::Height => "Height",
            Field::Units => "Units",
            Field::Details => "InitialDetailCount",
        }
    }
}

/// `Layout` waiting for its name, or for the value of `field`.
#[derive(Clone, Debug)]
pub(super) struct NewPage {
    /// Width and height in `units`.
    size: [f64; 2],
    units: u32,
    details: u32,
    field: Option<Field>,
}

impl NewPage {
    fn a4() -> Self {
        NewPage {
            size: [297.0, 210.0],
            units: MILLIMETERS,
            details: 0,
            field: None,
        }
    }

    fn value(&self, field: Field) -> String {
        match field {
            Field::Width => fmt_g(self.size[0], 6),
            Field::Height => fmt_g(self.size[1], 6),
            Field::Units => code_name(self.units).to_string(),
            Field::Details => self.details.to_string(),
        }
    }

    fn set(&mut self, field: Field, text: &str) -> Result<(), String> {
        match field {
            Field::Width | Field::Height => {
                let v = text.parse::<f64>().ok();
                let v = v.filter(|v| *v > 0.0 && v.is_finite());
                let wrong = || format!("{} is a number above 0", field.word());
                self.size[usize::from(field == Field::Height)] = v.ok_or_else(wrong)?;
            }
            Field::Units => {
                let name = parse_unit(text)?;
                let units = unit_code(&name).ok_or("a page has no custom units")?;
                let k = hd::Document::unit_scale(self.units, units)
                    .map_err(|e| e.message().to_string())?;
                self.size = self.size.map(|s| s * k);
                self.units = units;
            }
            Field::Details => match text.parse::<u32>() {
                Ok(n @ 0..=1) => self.details = n,
                Ok(_) => return Err("more than one detail is not implemented yet".into()),
                Err(_) => return Err("InitialDetailCount is a whole number".into()),
            },
        }
        Ok(())
    }
}

/// What `Layouts` does.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Act {
    List,
    Rename,
    Move,
    Copy,
    Delete,
    Show,
    Hide,
}

impl Act {
    const ALL: [Act; 7] = [
        Act::List,
        Act::Rename,
        Act::Move,
        Act::Copy,
        Act::Delete,
        Act::Show,
        Act::Hide,
    ];
    fn word(self) -> &'static str {
        match self {
            Act::List => "List",
            Act::Rename => "Rename",
            Act::Move => "Move",
            Act::Copy => "Copy",
            Act::Delete => "Delete",
            Act::Show => "Show",
            Act::Hide => "Hide",
        }
    }
}

/// `Layouts` waiting for what to do, then for a page, then for its new name or place.
#[derive(Clone, Debug, Default)]
pub(super) struct Manage {
    act: Option<Act>,
    page: Option<hd::Id>,
}

fn redraw() -> Changed {
    Changed {
        redraw: true,
        ..Default::default()
    }
}

impl App {
    /// `Layout`, typed with or without its answers: "Layout Width=420 Height=297 Sheet A".
    pub(super) fn layout_command(&mut self, rest: &str) -> Changed {
        self.hud.cmd.set_last(LAYOUT);
        if rest.is_empty() {
            return self.layout_ask(NewPage::a4());
        }
        self.layout_input(NewPage::a4(), rest)
    }

    fn layout_ask(&mut self, page: NewPage) -> Changed {
        self.doc_prompt = Some(DocPrompt::Layout(page));
        self.ask_states();
        redraw()
    }

    pub(super) fn layout_question(&self, page: &NewPage) -> String {
        if let Some(f) = page.field {
            return format!("{} <{}>:", f.word(), page.value(f));
        }
        let options = Field::ALL.map(|f| format!("{}={}", f.word(), page.value(f)));
        let name = self.history.authority.as_ref();
        let name = name.map_or_else(String::new, |a| a.doc.next_layout_name());
        format!("Layout name <{name}>: ( {} )", options.join("  "))
    }

    /// The typed answer: options with their values, then the name. Enter takes the name shown.
    pub(super) fn layout_input(&mut self, mut page: NewPage, line: &str) -> Changed {
        let mut line = line.trim();
        if let Some(f) = page.field.take() {
            if !line.is_empty() {
                if let Err(e) = page.set(f, line) {
                    self.hud.cmd.message(format!("{LAYOUT}: {e}"));
                }
            }
            return self.layout_ask(page);
        }
        while !line.is_empty() {
            let (first, rest) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
            let (key, value) = match first.split_once('=') {
                Some((k, v)) => (k, Some(v)),
                None => (first, None),
            };
            let known = Field::ALL.into_iter();
            let Some(f) = known
                .into_iter()
                .find(|f| f.word().eq_ignore_ascii_case(key))
            else {
                break;
            };
            line = rest.trim_start();
            let value = match value {
                Some(v) => v,
                None => {
                    let (v, rest) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
                    line = rest.trim_start();
                    v
                }
            };
            if value.is_empty() {
                page.field = Some(f);
                return self.layout_ask(page);
            }
            if let Err(e) = page.set(f, value) {
                self.hud.cmd.message(format!("{LAYOUT}: {e}"));
                return self.layout_ask(page);
            }
            if line.is_empty() {
                return self.layout_ask(page);
            }
        }
        match self.add_layout(&page, line) {
            Ok(said) => self.layout_said(LAYOUT, said),
            Err(e) => {
                self.hud.cmd.message(format!("{LAYOUT}: {e}"));
                self.layout_ask(page)
            }
        }
    }

    fn add_layout(&mut self, page: &NewPage, name: &str) -> Result<String, String> {
        let detail = (page.details == 1)
            .then(|| self.page_detail(page))
            .transpose()?;
        let a = self.history.authority.as_mut().ok_or("no document")?;
        let mm = hd::Document::unit_scale(page.units, MILLIMETERS)
            .map_err(|e| e.message().to_string())?;
        let name = match name {
            "" => a.doc.next_layout_name(),
            n => n.to_string(),
        };
        a.step(LAYOUT, |t| {
            let id = t.add_layout(&name, page.size.map(|s| s * mm))?;
            if let Some(d) = &detail {
                t.add_detail(id, d, false, t.document().current_layer())?;
            }
            Ok(())
        })?;
        let added = a.doc.layouts().last().map_or_else(String::new, shown);
        Ok(format!("added {added}"))
    }

    /// The detail that a new page starts with.
    fn page_detail(&self, page: &NewPage) -> Result<hd::details::Detail, String> {
        let mm = hd::Document::unit_scale(page.units, MILLIMETERS)
            .map_err(|e| e.message().to_string())?;
        let [w, h] = page.size.map(|s| s * mm);
        let free = w.min(h) / 10.0;
        self.new_detail([free, free, w - free, h - free], &Default::default())
    }

    fn layout_said(&mut self, command: &str, said: String) -> Changed {
        for l in said.lines() {
            self.hud.cmd.message(format!("{command}: {l}"));
        }
        self.sync();
        redraw()
    }

    /// `Layouts`, typed with or without its answers: "Layouts Rename Plan->Elevation".
    pub(super) fn layouts_command(&mut self, rest: &str) -> Changed {
        self.hud.cmd.set_last(LAYOUTS);
        self.doc_prompt = Some(DocPrompt::Layouts(Manage::default()));
        if rest.is_empty() {
            self.ask_states();
            return redraw();
        }
        let (word, rest) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
        let mut c = self.doc_prompt_input(word);
        // Only the page and its value may follow, never an answer to a repeated question.
        for answer in rest.trim().splitn(2, "->").filter(|w| !w.is_empty()) {
            let waits = matches!(&self.doc_prompt, Some(DocPrompt::Layouts(m)) if m.act.is_some());
            if waits {
                c = self.doc_prompt_input(answer.trim());
            }
        }
        c
    }

    pub(super) fn layouts_question(&self, m: &Manage) -> String {
        let pages = self.history.authority.as_ref();
        let pages = pages.map_or(&[][..], |a| a.doc.layouts());
        match (m.act, m.page) {
            (None, _) => {
                let words = Act::ALL.map(Act::word);
                format!("{LAYOUTS}: choose {}", words.join(", "))
            }
            (Some(act), None) => {
                let names: Vec<&str> = pages.iter().map(|p| p.name.as_str()).collect();
                let act = act.word().to_lowercase();
                format!("Layout to {act}, by name or number ({}):", names.join(", "))
            }
            (Some(Act::Move), Some(_)) => format!("New place, 1 to {}:", pages.len()),
            (Some(_), Some(_)) => "New layout name:".into(),
        }
    }

    pub(super) fn layouts_input(&mut self, mut m: Manage, line: &str) -> Changed {
        let line = line.trim();
        if line.is_empty() {
            self.doc_prompt = Some(DocPrompt::Layouts(m));
            return self.doc_prompt_cancel();
        }
        let Some(act) = m.act else {
            let mut acts = Act::ALL.into_iter();
            m.act = acts.find(|a| a.word().eq_ignore_ascii_case(line));
            if m.act.is_none() {
                self.hud.cmd.message(format!("Unknown option \"{line}\""));
            }
            if m.act == Some(Act::Hide) {
                let said = self.hide_page();
                return self.layout_said(LAYOUTS, said);
            }
            let pages = self.history.authority.as_ref();
            let pages: Vec<String> = pages.map_or_else(Vec::new, |a| {
                let numbered = a.doc.layouts().iter().enumerate();
                numbered
                    .map(|(k, p)| format!("{}. {}", k + 1, shown(p)))
                    .collect()
            });
            if m.act.is_some() && pages.is_empty() {
                return self.layout_said(LAYOUTS, "the document has no layouts".into());
            }
            if m.act == Some(Act::List) {
                return self.layout_said(LAYOUTS, pages.join("\n"));
            }
            self.doc_prompt = Some(DocPrompt::Layouts(m));
            self.ask_states();
            return redraw();
        };
        let said = self.layouts_step(act, &mut m, line);
        match said {
            Ok(Some(said)) => self.layout_said(LAYOUTS, said),
            Ok(None) => {
                self.doc_prompt = Some(DocPrompt::Layouts(m));
                self.ask_states();
                redraw()
            }
            // A page that cannot be changed ends the command; a wrong answer asks again.
            Err(e) if m.page.is_none() && matches!(act, Act::Copy | Act::Delete) => {
                self.layout_said(LAYOUTS, e)
            }
            Err(e) => {
                self.hud.cmd.message(format!("{LAYOUTS}: {e}"));
                self.doc_prompt = Some(DocPrompt::Layouts(m));
                self.ask_states();
                redraw()
            }
        }
    }

    /// The page, then what it becomes. `None`: more is asked.
    fn layouts_step(
        &mut self,
        act: Act,
        m: &mut Manage,
        line: &str,
    ) -> Result<Option<String>, String> {
        let a = self.history.authority.as_mut().ok_or("no document")?;
        let count = a.doc.layouts().len();
        let place = |t: &str| t.parse::<usize>().ok().filter(|n| (1..=count).contains(n));
        let at = match m.page {
            Some(id) => a.doc.layouts().iter().position(|p| p.id == id),
            None => (a.doc.layout_named(line)).or_else(|| place(line).map(|n| n - 1)),
        };
        let at = at.ok_or_else(|| format!("no layout \"{line}\""))?;
        let name = a.doc.layouts()[at].name.clone();
        let done = match (act, m.page) {
            (Act::Copy, _) => {
                let names = (2..).map(|n| format!("{name} ({n})"));
                let mut free = names.filter(|n| a.doc.layout_named(n).is_none());
                let new = free.next().expect("the numbers do not end");
                a.step(LAYOUTS, |t| t.copy_layout(at, &new))?;
                format!("\"{name}\" copied as \"{new}\"")
            }
            (Act::Show, _) => {
                let id = a.doc.layouts()[at].id;
                self.scene.views[self.scene.active].show_page(&a.doc, id);
                format!("\"{name}\" is shown in the active viewport")
            }
            (Act::Delete, _) => {
                a.step(LAYOUTS, |t| t.delete_layout(at))?;
                format!("\"{name}\" deleted")
            }
            (_, None) => {
                m.page = Some(a.doc.layouts()[at].id);
                return Ok(None);
            }
            (Act::Move, _) => {
                let to = place(line).ok_or_else(|| format!("a place is 1 to {count}"))?;
                a.step(LAYOUTS, |t| t.move_layout(at, to - 1))?;
                format!("\"{name}\" is now layout {to} of {count}")
            }
            _ => {
                a.step(LAYOUTS, |t| t.rename_layout(at, line))?;
                format!("\"{name}\" renamed to \"{line}\"")
            }
        };
        Ok(Some(done))
    }
}

fn shown(p: &hd::layouts::LayoutPage) -> String {
    let [w, h] = p.size_mm.map(|s| fmt_g(s, 6));
    format!("\"{}\", {w} x {h} mm", p.name)
}

#[cfg(test)]
#[path = "layouts_tests.rs"]
mod tests;
