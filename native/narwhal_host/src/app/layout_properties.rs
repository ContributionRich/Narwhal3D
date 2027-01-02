// SPDX-License-Identifier: GPL-3.0-or-later
//! LayoutProperties (#98) changes the name, size and orientation of a layout page that is
//! there already. The pages are the document's (`narwhal_host_document::layouts`).
//!
//! OURS: the page is named by its name or its place in the list, and the only page is taken
//! without asking. All properties stand at one prompt as options; Enter applies them as ONE
//! Undo step, or none when nothing is different. Answers typed behind the command are applied
//! at once. `Units` is the unit the size is typed and shown in, `Orientation` swaps width and
//! height. What is on the page keeps its place from the lower left corner. The printer, the
//! margins and a panel are not implemented.
use super::docstate::DocPrompt;
use super::measure::fmt_g;
use super::units_typed::{code_name, parse_unit, unit_code};
use super::{App, Changed};
use narwhal_host_document as hd;

pub(super) const NAME: &str = "LayoutProperties";
const MILLIMETERS: u32 = 2;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Prop {
    Name,
    Width,
    Height,
    Units,
    Orientation,
}

impl Prop {
    const ALL: [(Prop, &str); 5] = [
        (Prop::Name, "Name"),
        (Prop::Width, "Width"),
        (Prop::Height, "Height"),
        (Prop::Units, "Units"),
        (Prop::Orientation, "Orientation"),
    ];
    fn word(self) -> &'static str {
        let mut all = Prop::ALL.iter();
        all.find(|p| p.0 == self).expect("every one is listed").1
    }
    fn of(word: &str) -> Option<Prop> {
        let mut all = Prop::ALL.iter();
        all.find(|p| p.1.eq_ignore_ascii_case(word)).map(|p| p.0)
    }
}

/// What a page becomes.
#[derive(Clone, Debug)]
struct Page {
    id: hd::Id,
    name: String,
    size_mm: [f64; 2],
    /// The unit the size is shown and typed in.
    units: u32,
}

impl Page {
    fn value(&self, prop: Prop) -> String {
        let shown = |side: usize| {
            let k = hd::Document::unit_scale(MILLIMETERS, self.units).unwrap_or(1.0);
            fmt_g(self.size_mm[side] * k, 6)
        };
        match prop {
            Prop::Name => self.name.clone(),
            Prop::Width => shown(0),
            Prop::Height => shown(1),
            Prop::Units => code_name(self.units).into(),
            Prop::Orientation if self.size_mm[1] > self.size_mm[0] => "Portrait".into(),
            Prop::Orientation => "Landscape".into(),
        }
    }

    fn set(&mut self, prop: Prop, text: &str) -> Result<(), String> {
        let words = |e: hd::Error| e.message().to_string();
        match prop {
            Prop::Name => self.name = text.to_string(),
            Prop::Width | Prop::Height => {
                let k = hd::Document::unit_scale(self.units, MILLIMETERS).map_err(words)?;
                let mm = text.parse::<f64>().ok().map(|v| v * k);
                let good = |v: &f64| *v > 0.0 && *v <= hd::layouts::MAX_SIDE_MM;
                self.size_mm[usize::from(prop == Prop::Height)] = mm
                    .filter(good)
                    .ok_or_else(|| format!("{} is above 0 and at most 100 m", prop.word()))?;
            }
            Prop::Units => {
                let units = unit_code(&parse_unit(text)?).ok_or("a page has no custom units")?;
                hd::Document::unit_scale(units, MILLIMETERS).map_err(words)?;
                self.units = units;
            }
            Prop::Orientation => {
                let [w, h] = self.size_mm;
                let (short, long) = (w.min(h), w.max(h));
                self.size_mm = match text {
                    t if t.eq_ignore_ascii_case("Portrait") => [short, long],
                    t if t.eq_ignore_ascii_case("Landscape") => [long, short],
                    _ => return Err("Orientation is Portrait or Landscape".into()),
                };
            }
        }
        Ok(())
    }
}

/// `LayoutProperties` waiting for its page, then for what it becomes, or for one value.
#[derive(Clone, Debug, Default)]
pub(super) struct Edit {
    page: Option<Page>,
    prop: Option<Prop>,
}

/// The words of `line` before its first `option=`, and the options with their values. A value
/// runs to the next option, so a name may have spaces.
fn parts(line: &str) -> (String, Vec<(Prop, String)>) {
    let (mut first, mut options) = (Vec::new(), Vec::<(Prop, Vec<&str>)>::new());
    for word in line.split_whitespace() {
        let option = word.split_once('=');
        let option = option.and_then(|(k, v)| Prop::of(k).map(|p| (p, v)));
        match (option, options.last_mut()) {
            (Some((p, v)), _) => options.push((p, vec![v])),
            (None, Some((_, value))) => value.push(word),
            (None, None) => first.push(word),
        }
    }
    let join = |v: Vec<&str>| v.join(" ").trim().to_string();
    let options = options.into_iter().map(|(p, v)| (p, join(v)));
    (join(first), options.collect())
}

impl App {
    fn pages(&self) -> &[hd::layouts::LayoutPage] {
        let a = self.history.authority.as_ref();
        a.map_or(&[][..], |a| a.doc.layouts())
    }

    /// The page called `name`, or at that place in the list.
    fn page_to_edit(&self, name: &str) -> Result<Page, String> {
        let a = self.history.authority.as_ref().ok_or("no document")?;
        let all = a.doc.layouts();
        let place = || name.parse::<usize>().ok()?.checked_sub(1);
        let at = a.doc.layout_named(name).or_else(place);
        let page = at.and_then(|k| all.get(k));
        let page = page.ok_or_else(|| format!("no layout \"{name}\""))?;
        Ok(Page {
            id: page.id,
            name: page.name.clone(),
            size_mm: page.size_mm,
            units: MILLIMETERS,
        })
    }

    fn layout_properties_say(&mut self, said: String) {
        self.hud.cmd.message(format!("{NAME}: {said}"));
    }

    fn layout_properties_ask(&mut self, edit: Edit) -> Changed {
        self.doc_prompt = Some(DocPrompt::LayoutProperties(edit));
        self.ask_states();
        Changed {
            redraw: true,
            ..Default::default()
        }
    }

    fn layout_properties_end(&mut self, said: String) -> Changed {
        self.layout_properties_say(said);
        self.sync();
        Changed {
            redraw: true,
            ..Default::default()
        }
    }

    /// The command, typed with or without its answers: "LayoutProperties Plan Width=420".
    pub(super) fn layout_properties_command(&mut self, rest: &str) -> Changed {
        self.hud.cmd.set_last(NAME);
        let (name, options) = parts(rest);
        let name = match (self.pages(), name) {
            ([], _) => return self.layout_properties_end("the document has no layouts".into()),
            ([only], n) if n.is_empty() => only.name.clone(),
            (_, n) if n.is_empty() => {
                if !options.is_empty() {
                    self.layout_properties_say("name the layout first".into());
                }
                return self.layout_properties_ask(Edit::default());
            }
            (_, n) => n,
        };
        let page = match self.page_to_edit(&name) {
            Ok(p) => p,
            Err(e) => {
                self.layout_properties_say(e);
                return self.layout_properties_ask(Edit::default());
            }
        };
        let (page, prop) = (Some(page), None);
        if options.is_empty() {
            return self.layout_properties_ask(Edit { page, prop });
        }
        self.layout_properties_set(Edit { page, prop }, options, true)
    }

    pub(super) fn layout_properties_question(&self, edit: &Edit) -> String {
        match (&edit.page, edit.prop) {
            (None, _) => {
                let names: Vec<&str> = self.pages().iter().map(|p| p.name.as_str()).collect();
                format!(
                    "Layout to change, by name or number ({}):",
                    names.join(", ")
                )
            }
            (Some(p), Some(prop)) => format!("{} <{}>:", prop.word(), p.value(prop)),
            (Some(p), None) => {
                let options = Prop::ALL.map(|(o, word)| format!("{word}={}", p.value(o)));
                format!(
                    "Layout properties, Enter to apply: ( {} )",
                    options.join("  ")
                )
            }
        }
    }

    pub(super) fn layout_properties_input(&mut self, mut edit: Edit, line: &str) -> Changed {
        let line = line.trim();
        let Some(page) = edit.page.as_mut() else {
            if line.is_empty() {
                self.doc_prompt = Some(DocPrompt::LayoutProperties(edit));
                return self.doc_prompt_cancel();
            }
            match self.page_to_edit(line) {
                Ok(p) => edit.page = Some(p),
                Err(e) => self.layout_properties_say(e),
            }
            return self.layout_properties_ask(edit);
        };
        if let Some(prop) = edit.prop.take() {
            // Enter keeps the value shown.
            let set = (!line.is_empty()).then(|| page.set(prop, line));
            if let Some(Err(e)) = set {
                self.layout_properties_say(e);
            }
            return self.layout_properties_ask(edit);
        }
        if line.is_empty() {
            return self.layout_properties_apply(edit);
        }
        if let Some(prop) = Prop::of(line) {
            edit.prop = Some(prop);
            return self.layout_properties_ask(edit);
        }
        match parts(line) {
            (word, options) if word.is_empty() => self.layout_properties_set(edit, options, false),
            (word, _) => {
                self.layout_properties_say(format!("unknown option \"{word}\""));
                self.layout_properties_ask(edit)
            }
        }
    }

    /// Takes `options`, all or none of them; `apply` ends the command when they are good.
    fn layout_properties_set(
        &mut self,
        mut edit: Edit,
        options: Vec<(Prop, String)>,
        apply: bool,
    ) -> Changed {
        let before = edit.page.clone();
        let page = edit.page.as_mut().expect("a page is chosen");
        for (prop, value) in options {
            if let Err(e) = page.set(prop, &value) {
                self.layout_properties_say(e);
                edit.page = before;
                return self.layout_properties_ask(edit);
            }
        }
        match apply {
            true => self.layout_properties_apply(edit),
            false => self.layout_properties_ask(edit),
        }
    }

    fn layout_properties_apply(&mut self, edit: Edit) -> Changed {
        let page = edit.page.as_ref().expect("a page is chosen");
        match self.change_page(page) {
            Ok(said) => self.layout_properties_end(said),
            Err(e) => {
                self.layout_properties_say(e);
                self.layout_properties_ask(edit)
            }
        }
    }

    /// Makes the page what `to` says, as ONE Undo step.
    fn change_page(&mut self, to: &Page) -> Result<String, String> {
        let at = self.pages().iter().position(|p| p.id == to.id);
        let at = at.ok_or("the layout is no longer there")?;
        let was = self.pages()[at].clone();
        let (renamed, sized) = (to.name.trim() != was.name, to.size_mm != was.size_mm);
        if !renamed && !sized {
            return Ok(format!("\"{}\" is as it was", was.name));
        }
        let a = self.history.authority.as_mut().ok_or("no document")?;
        a.step(NAME, |t| {
            if renamed {
                t.rename_layout(at, &to.name)?;
            }
            if sized {
                t.resize_layout(at, to.size_mm)?;
            }
            Ok(())
        })?;
        let now = &self.pages()[at];
        let [w, h] = now.size_mm.map(|s| fmt_g(s, 6));
        let mut said = format!("\"{}\" is now \"{}\", {w} x {h} mm", was.name, now.name);
        if sized && now.objects > 0 {
            said += &format!(
                "; its {} object(s) keep their place from the lower left corner",
                now.objects
            );
        }
        Ok(said)
    }
}

#[cfg(test)]
#[path = "layout_properties_tests.rs"]
mod tests;
