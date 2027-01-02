// SPDX-License-Identifier: GPL-3.0-or-later
//! Rescue3dmFile (#2019): the objects that can still be read in a damaged .3dm file, added
//! to this document in one Undo step. The file is only read.
//!
//! `host_document::rescue` makes a sound archive of the whole records in memory; a copy of
//! it in a folder of our own then goes the way of Import (layers, groups, materials, units).
//!
//! OURS: the prompt; the objects that arrive are selected, as
//! Import selects them; any file whose content is a .3dm is read, whatever its name ends in.
use super::docstate::DocPrompt;
use super::file_dialogs::{start_dir, FileRequest};
use super::{App, Changed, Chosen};
use crate::authority::import_3dm::Scratch;
use narwhal_host_document::rescue::{rescue_3dm, Rescued};
use narwhal_pure_core::audit_3dm::MAX_ARCHIVE_BYTES;
use std::io::Read as _;
use std::path::Path;

pub(super) const NAME: &str = "Rescue3dmFile";
pub(super) const QUESTION: &str = "Damaged .3dm file to recover objects from:";

/// The file's bytes; `limit`: the largest file.
fn read(path: &Path, limit: usize) -> Result<Vec<u8>, String> {
    let cannot = |e: std::io::Error| match e.kind() {
        std::io::ErrorKind::NotFound => "there is no such file".to_string(),
        _ => format!("it cannot be read: {e}"),
    };
    let meta = std::fs::metadata(path).map_err(cannot)?;
    if !meta.is_file() {
        return Err("it is not a file".into());
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .and_then(|f| f.take(limit as u64 + 1).read_to_end(&mut bytes))
        .map_err(cannot)?;
    if bytes.len() > limit {
        let size = meta.len();
        return Err(format!(
            "it is too large: {size} bytes, and at most {limit} can be read"
        ));
    }
    Ok(bytes)
}

/// "skipped 2 object(s) (1 damaged record, 1 not valid)", and whether there may be more.
fn skipped(r: &Rescued) -> String {
    let n: usize = r.skipped.iter().map(|(_, n)| n).sum();
    let why: Vec<String> = r.skipped.iter().map(|(w, n)| format!("{n} {w}")).collect();
    let least = if r.at_least { "at least " } else { "" };
    let why = if why.is_empty() {
        String::new()
    } else {
        format!(" ({})", why.join(", "))
    };
    format!("skipped {least}{n} object(s){why}")
}

/// What else the user must know about the file.
fn warnings(r: &Rescued) -> Vec<String> {
    let mut out = Vec::new();
    if r.cut_off {
        out.push("the file ends too early: objects after that point are lost".to_string());
    }
    if !r.units {
        out.push(
            "its units cannot be read and were taken as millimeters: check the sizes".to_string(),
        );
    }
    if !r.tables.is_empty() {
        out.push(format!(
            "these tables of it are damaged: {}",
            r.tables.join(", ")
        ));
    }
    out
}

impl App {
    /// `Rescue3dmFile`, typed with or without the file: without it the chooser opens, or the
    /// command line asks where there is none.
    pub(super) fn rescue_command(&mut self, rest: &str) -> Changed {
        self.hud.cmd.set_last(NAME);
        if !rest.is_empty() {
            return self.rescue_input(rest);
        }
        if self.dialogs {
            let request = FileRequest {
                title: "Rescue 3DM File".into(),
                open: true,
                // OURS: a .3dmbak, the backup beside a damaged file, is read too.
                filters: vec![("3DM Models".into(), vec!["3dm".into(), "3dmbak".into()])],
                start_dir: start_dir(self.doc_file().as_deref()),
                file_name: None,
            };
            match self.choose_full(request) {
                Chosen::Path(p) => return self.rescue_run(&p),
                Chosen::Cancelled => return self.rescue_input(""),
                Chosen::Unavailable => {}
            }
        }
        self.doc_prompt = Some(DocPrompt::Rescue);
        self.ask_states();
        Changed {
            redraw: true,
            ..Default::default()
        }
    }

    /// The typed answer: the file, or nothing to cancel.
    pub(super) fn rescue_input(&mut self, line: &str) -> Changed {
        let line = line.trim();
        if line.is_empty() {
            self.doc_prompt = Some(DocPrompt::Rescue);
            return self.doc_prompt_cancel();
        }
        self.rescue_run(&super::nzcmds::user_path(line))
    }

    fn rescue_run(&mut self, path: &Path) -> Changed {
        let said = self
            .rescue(path, MAX_ARCHIVE_BYTES)
            .unwrap_or_else(|why| format!("\"{}\": {why}; nothing was added", path.display()));
        self.hud.cmd.message(format!("{NAME}: {said}"));
        self.sync();
        Changed {
            redraw: true,
            geometry: true,
            upload: true,
        }
    }

    /// An error changes nothing.
    fn rescue(&mut self, path: &Path, limit: usize) -> Result<String, String> {
        let bytes = read(path, limit)?;
        let found = rescue_3dm(&bytes).map_err(|e| e.message().to_string())?;
        if found.objects == 0 {
            return Err(format!("no object in it can be read, {}", skipped(&found)));
        }
        let scratch = Scratch::new("nw-rescue3dm")?;
        let copy = scratch.0.join("rescued.3dm");
        std::fs::write(&copy, &found.archive).map_err(|e| e.to_string())?;
        self.ensure_authority()?;
        let before = self.scene.doc.objects.iter().map(|o| o.id).collect();
        let a = self.history.authority.as_mut().ok_or("no document")?;
        let (n, said) = a
            .import_3dm(NAME, &copy, Some(&found.no_layer))
            .map_err(|e| e.trim_start_matches("Import: ").to_string())?;
        self.history.refresh_all(&mut self.scene.doc)?;
        self.scene.selected.clear();
        self.scene.rebuild();
        self.select_arrived(&before);
        let imported = format!("Imported {n} object(s) from rescued.3dm");
        let details = said.strip_prefix(imported.as_str()).unwrap_or(&said);
        let mut lines = vec![format!(
            "recovered {n} object(s) from \"{}\", {}{details}",
            path.display(),
            skipped(&found)
        )];
        lines.extend(warnings(&found));
        Ok(lines.join(". "))
    }
}

#[cfg(test)]
#[path = "rescue_tests.rs"]
mod tests;
