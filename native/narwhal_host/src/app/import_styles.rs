// SPDX-License-Identifier: GPL-3.0-or-later
//! ImportAnnotationStyles (#1785): the annotation styles of a .3dm file, copied into this
//! document. The file is typed, or chosen after `Browse`; `Overwrite` says what a style
//! whose name is taken does. One Undo step; a run that changes nothing records none.
use super::docstate::DocPrompt;
use super::{App, Changed, Chosen};
use narwhal_host_document as hd;
use std::path::Path;

pub(super) const NAME: &str = "ImportAnnotationStyles";

/// "1 annotation style: \"A\"", or nothing.
fn listed(verb: &str, names: &[String]) -> Option<String> {
    let n = names.len();
    let what = if n == 1 { "style" } else { "styles" };
    let quoted: Vec<String> = names.iter().map(|n| format!("\"{n}\"")).collect();
    (n > 0).then(|| format!("{verb} {n} annotation {what}: {}", quoted.join(", ")))
}

fn report(done: &hd::annotation::ImportedDimStyles) -> String {
    let parts = [
        listed("Imported", &done.added),
        listed("Replaced", &done.replaced),
        listed("Kept (Overwrite=Yes replaces)", &done.kept),
        listed("Already the same,", &done.same),
        listed("Not imported, their arrows are blocks,", &done.block_arrows),
    ];
    let parts: Vec<String> = parts.into_iter().flatten().collect();
    if parts.is_empty() {
        return "the file has no annotation styles".into();
    }
    parts.join(". ")
}

/// The leading `Name`, `Name=<Yes/No>` or `Name <Yes/No>` of `line`: the value it sets (the
/// name alone: the other one) and what follows it.
pub(super) fn yes_no_option<'a>(
    name: &str,
    line: &'a str,
    now: bool,
) -> Option<(Result<bool, String>, &'a str)> {
    let (first, rest) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
    let rest = rest.trim_start();
    let (key, value) = first.split_once('=').unwrap_or((first, ""));
    if !key.eq_ignore_ascii_case(name) {
        return None;
    }
    let yes_no = |w: &str| match w.to_ascii_lowercase().as_str() {
        "yes" | "y" => Some(true),
        "no" | "n" => Some(false),
        _ => None,
    };
    if first.contains('=') {
        let wrong = || format!("{name} is Yes or No, not \"{value}\"");
        return Some((yes_no(value).ok_or_else(wrong), rest));
    }
    let (next, after) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
    Some(match yes_no(next) {
        Some(v) => (Ok(v), after.trim_start()),
        None => (Ok(!now), rest),
    })
}

impl App {
    /// `ImportAnnotationStyles`, typed with or without its answers.
    pub(super) fn import_styles_command(&mut self, rest: &str) -> Changed {
        self.hud.cmd.set_last(NAME);
        if rest.is_empty() {
            return self.import_styles_ask(false);
        }
        self.import_styles_input(false, rest)
    }

    fn import_styles_ask(&mut self, overwrite: bool) -> Changed {
        self.doc_prompt = Some(DocPrompt::ImportStyles { overwrite });
        self.ask_states();
        Changed {
            redraw: true,
            ..Default::default()
        }
    }

    pub(super) fn import_styles_question(overwrite: bool) -> String {
        let word = if overwrite { "Yes" } else { "No" };
        format!("3DM file to import annotation styles from ( Overwrite={word}  Browse ):")
    }

    /// The typed answer: the option, `Browse`, or the file.
    pub(super) fn import_styles_input(&mut self, mut overwrite: bool, line: &str) -> Changed {
        let mut line = line.trim();
        while let Some((value, rest)) = yes_no_option("Overwrite", line, overwrite) {
            match value {
                Ok(v) => overwrite = v,
                Err(why) => {
                    self.hud.cmd.message(why);
                    return self.import_styles_ask(overwrite);
                }
            }
            if rest.is_empty() {
                return self.import_styles_ask(overwrite);
            }
            line = rest;
        }
        if line.is_empty() {
            return self.doc_prompt_cancel();
        }
        let path = if line.eq_ignore_ascii_case("Browse") {
            let request = self.command_request("importannotationstyles");
            match request.map(|r| self.choose_full(r)) {
                Some(Chosen::Path(p)) => p,
                Some(Chosen::Cancelled) => return self.import_styles_ask(overwrite),
                _ => {
                    let why = "no file chooser here: type the file";
                    self.hud.cmd.message(why.to_string());
                    return self.import_styles_ask(overwrite);
                }
            }
        } else {
            super::nzcmds::user_path(line)
        };
        let said = self.import_styles(&path, overwrite).unwrap_or_else(|e| e);
        self.hud.cmd.message(format!("{NAME}: {said}"));
        self.sync();
        Changed {
            redraw: true,
            geometry: true,
            upload: true,
        }
    }

    /// What cannot be read changes nothing.
    fn import_styles(&mut self, path: &Path, overwrite: bool) -> Result<String, String> {
        let shown = path.display();
        let file = hd::Document::open_3dm(path).map_err(|e| {
            let why = e.message().trim();
            format!("cannot read \"{shown}\" as a .3dm file: {why}")
        })?;
        let a = self.history.authority.as_mut().ok_or("no document")?;
        let done = a
            .step(NAME, |t| t.import_dim_styles(&file, overwrite))
            .map_err(|e| format!("\"{shown}\": {e}"))?;
        self.history.refresh(&mut self.scene.doc)?;
        Ok(report(&done))
    }
}

#[cfg(test)]
#[path = "import_styles_tests.rs"]
mod tests;
