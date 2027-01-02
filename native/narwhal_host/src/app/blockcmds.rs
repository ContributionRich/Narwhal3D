// SPDX-License-Identifier: GPL-3.0-or-later
//! The block instance commands (#2012-#2017): SelBlockInstance, SelBlockInstanceNamed,
//! SelMirroredBlocks, CreateUniqueBlock, ReplaceBlock and BlockResetScale.
//!
//! The rules are command_core's (`other_commands::*`) and document_core's block table:
//! the document's instances and definitions are projected into a
//! `narwhal_document_core::blocks::BlockTable` and asked there (selectable instances,
//! names with wildcards, mirrored transforms, unique names, nesting cycles, scale
//! resets). This module only asks the prompts and applies the answer to the host
//! document: selection is no Undo step; every edit is ONE Undo step, and an edit that
//! changes nothing records none. Instances keep their object ids.
//!
//! Reference help (block.htm): CreateUniqueBlock copies the definition of instances of
//! one definition; ReplaceBlock redefines the selected instances with the definition of
//! a picked instance or a typed name (options All, SelectFromBlockDefinitionList,
//! BlockDefinitionName); BlockResetScale's Mode=One resets the scales to 1, Mode=Auto
//! makes them uniform, and the options are not asked for a preselection.
//! OURS: prompts; typed object ids toggle a pick; SelectFromBlockDefinitionList (a
//! dialog) is refused by name.
use super::{App, Changed};
use narwhal_command_core::other_commands::block_reset_scale::v1 as brs;
use narwhal_command_core::other_commands::create_unique_block::v1 as cub;
use narwhal_command_core::other_commands::replace_block::v1 as rb;
use narwhal_command_core::other_commands::sel_block_instance::v1 as sbi;
use narwhal_command_core::other_commands::sel_block_instance_named::v1 as sbn;
use narwhal_command_core::other_commands::sel_mirrored_blocks::v1 as smb;
use narwhal_document_core::blocks::{
    AffineTransform4x4, BlockDefinition, BlockInstance, BlockLinkMode, BlockMember,
    BlockMemberKind, BlockTable, MemberGeometryKind, ObjectState, ResetScaleMode, TrsDecomposition,
    SCALE_MATCH_TOLERANCE, SINGULAR_TOLERANCE,
};
use narwhal_host_document as hd;
use std::collections::HashMap;

pub(super) const NAMES: &[&str] = &[
    "SelBlockInstance",
    "SelBlockInstanceNamed",
    "SelMirroredBlocks",
    "CreateUniqueBlock",
    "ReplaceBlock",
    "BlockResetScale",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Named,
    Unique,
    Replace,
    ResetScale,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stage {
    Objects,
    /// SelBlockInstanceNamed, CreateUniqueBlock, ReplaceBlock's BlockDefinitionName.
    Name,
    /// ReplaceBlock: pick the replacement instance.
    Replacement,
}

pub(super) struct Pending {
    kind: Kind,
    stage: Stage,
    picked: Vec<hd::Id>,
    /// ReplaceBlock All=Yes.
    all: bool,
    /// CreateUniqueBlock: the default name offered.
    default_name: String,
}

/// The commands' state: the running one, and BlockResetScale's remembered Mode.
#[derive(Default)]
pub(super) struct State {
    pub(super) pending: Option<Pending>,
    mode: brs::ResetScaleModeV1,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Kind::Named => "SelBlockInstanceNamed",
            Kind::Unique => "CreateUniqueBlock",
            Kind::Replace => "ReplaceBlock",
            Kind::ResetScale => "BlockResetScale",
        }
    }
}

/// The document's block instances and definitions as a document_core block table, with
/// the id maps both ways.
pub(super) struct Projection {
    pub(super) table: BlockTable,
    ids: HashMap<hd::Id, u64>,
    back: HashMap<u64, hd::Id>,
    def_ids: HashMap<hd::Id, u64>,
    def_back: HashMap<u64, hd::Id>,
}

fn changed() -> Changed {
    Changed {
        redraw: true,
        geometry: true,
        upload: true,
    }
}

fn quiet() -> Changed {
    Changed {
        redraw: true,
        upload: true,
        ..Default::default()
    }
}

fn affine(m: &[f64; 16]) -> Result<AffineTransform4x4, String> {
    AffineTransform4x4::from_row_major_slice(m).map_err(|e| e.to_string())
}

/// Projects `doc` (top-level instances with their visible/locked state, including their
/// layers', and every definition with its nested instances).
pub(super) fn project(doc: &hd::Document) -> Result<Projection, String> {
    let mut next = 0u64;
    let mut key = |m: &mut HashMap<hd::Id, u64>, back: &mut HashMap<u64, hd::Id>, id: hd::Id| {
        *m.entry(id).or_insert_with(|| {
            next += 1;
            back.insert(next, id);
            next
        })
    };
    let (mut ids, mut back) = (HashMap::new(), HashMap::new());
    let (mut def_ids, mut def_back) = (HashMap::new(), HashMap::new());
    let mut layers: HashMap<hd::Id, u64> = HashMap::new();
    let mut layer_back = HashMap::new();
    let mut table = BlockTable::new();
    // Definitions in nesting order: one whose nested instances' definitions are in.
    let mut todo: Vec<&hd::BlockDefinition> = doc.blocks().iter().collect();
    while !todo.is_empty() {
        let before = todo.len();
        let mut left = Vec::new();
        for b in todo {
            let nested: Vec<hd::Id> = b
                .members
                .iter()
                .filter_map(|m| doc.object(*m)?.geometry.instance.as_ref())
                .map(|i| i.definition)
                .collect();
            if nested
                .iter()
                .any(|d| !def_ids.contains_key(d) && *d != b.id)
            {
                left.push(b);
                continue;
            }
            let id = key(&mut def_ids, &mut def_back, b.id);
            let mut members = Vec::new();
            for m in &b.members {
                let Some(o) = doc.object(*m) else { continue };
                let layer = key(&mut layers, &mut layer_back, o.attributes.layer);
                let mid = key(&mut ids, &mut back, *m);
                let kind = match &o.geometry.instance {
                    Some(i) => BlockMemberKind::NestedInstance {
                        instance_id: mid,
                        definition_id: key(&mut def_ids, &mut def_back, i.definition),
                        transform: affine(&i.xform)?,
                    },
                    None => BlockMemberKind::Geometry {
                        object_id: mid,
                        kind: MemberGeometryKind::Other,
                    },
                };
                members.push(BlockMember {
                    id: mid,
                    layer_id: layer,
                    kind,
                });
            }
            table
                .add_definition(BlockDefinition {
                    id,
                    name: b.name.clone(),
                    description: String::new(),
                    url: String::new(),
                    url_description: String::new(),
                    base_point: [0.0; 3],
                    link_mode: BlockLinkMode::Embedded,
                    link_path: None,
                    members,
                })
                .map_err(|e| format!("block definition \"{}\": {e}", b.name))?;
        }
        if left.len() == before {
            return Err("the block definitions nest in a cycle".into());
        }
        todo = left;
    }
    for &oid in doc.object_ids() {
        let Some(o) = doc.object(oid) else { continue };
        let Some(i) = &o.geometry.instance else {
            continue;
        };
        if o.attributes.mode == hd::MODE_BLOCK_MEMBER {
            continue;
        }
        let a = &o.attributes;
        let state = if !a.visible
            || a.mode == hd::MODE_HIDDEN
            || !crate::authority::layer_shown(doc, a.layer)
        {
            ObjectState::Hidden
        } else if a.mode == hd::MODE_LOCKED || crate::authority::layer_locked(doc, a.layer) {
            ObjectState::Locked
        } else {
            ObjectState::Normal
        };
        let layer_id = key(&mut layers, &mut layer_back, a.layer);
        let definition_id = *def_ids
            .get(&i.definition)
            .ok_or("an instance names a block definition the document does not hold")?;
        table
            .add_instance(BlockInstance {
                id: key(&mut ids, &mut back, oid),
                definition_id,
                transform: affine(&i.xform)?,
                layer_id,
                state,
                group_ids: Vec::new(),
            })
            .map_err(|e| e.to_string())?;
    }
    Ok(Projection {
        table,
        ids,
        back,
        def_ids,
        def_back,
    })
}

impl Projection {
    fn id(&self, k: u64) -> hd::Id {
        self.back[&k]
    }
    fn def(&self, k: u64) -> hd::Id {
        self.def_back[&k]
    }
    /// The projected instance of object `id` (None: no top-level instance).
    fn instance(&self, id: hd::Id) -> Option<&BlockInstance> {
        self.table.instance(*self.ids.get(&id)?)
    }

    /// SelBlockInstance: the selectable (visible, unlocked, top-level) instances.
    pub(super) fn selectable(&self) -> Vec<hd::Id> {
        self.table
            .selectable_instances()
            .into_iter()
            .map(|i| i.id)
            .filter(|k| {
                let i = self.table.instance(*k).expect("listed");
                sbi::is_selectable_block_instance(&sbi::ModelObjectFactV1::from_block_instance(
                    i, 1, "",
                ))
            })
            .map(|k| self.id(k))
            .collect()
    }

    /// SelMirroredBlocks: the selectable instances whose transform mirrors.
    pub(super) fn mirrored(&self) -> Vec<hd::Id> {
        self.table
            .selectable_instances()
            .into_iter()
            .filter(|i| smb::is_instance_mirrored(&i.transform, None).unwrap_or(false))
            .map(|i| self.id(i.id))
            .collect()
    }

    /// SelBlockInstanceNamed: the selectable instances of the definitions `name` matches
    /// (`*` and `?` wildcards); None when no definition matches.
    pub(super) fn named(&self, name: &str) -> Option<Vec<hd::Id>> {
        let any = self.table.definitions().any(|d| {
            narwhal_document_core::blocks::wildcard_match_case_insensitive(name.trim(), &d.name)
        });
        any.then(|| {
            self.table
                .select_instances_by_names(&[name])
                .into_iter()
                .map(|i| self.id(i.id))
                .collect()
        })
    }

    /// ReplaceBlock: refused when pointing instance `id` at `replacement` would nest a
    /// definition in itself (the instance is a member of a definition the replacement
    /// contains, or is).
    pub(super) fn replace_nests(&self, id: hd::Id, replacement: hd::Id) -> bool {
        let (Some(&mid), Some(&rid)) = (self.ids.get(&id), self.def_ids.get(&replacement)) else {
            return false;
        };
        self.table.definitions().any(|d| {
            d.members.iter().any(|m| m.id == mid)
                && smb::validate_nested_block_link(&self.table, d.id, rid, None).is_err()
        })
    }
}

/// BlockResetScale: instance transform `m` with its scale reset by `mode` (the
/// insertion point, rotation and mirroring kept); None when it is already so.
pub(super) fn reset_scale(
    m: &[f64; 16],
    mode: brs::ResetScaleModeV1,
) -> Result<Option<[f64; 16]>, String> {
    let t = affine(m)?;
    let trs = t.decompose_trs().map_err(|e| e.to_string())?;
    let updated = match mode {
        brs::ResetScaleModeV1::One => {
            if trs.is_unit_scale(SINGULAR_TOLERANCE) {
                return Ok(None);
            }
            t.reset_scale(ResetScaleMode::All)
                .map_err(|e| e.to_string())?
        }
        brs::ResetScaleModeV1::Auto => {
            if trs.is_uniform_scale(SCALE_MATCH_TOLERANCE) {
                return Ok(None);
            }
            let s = brs::compute_target_scale(trs.scale, mode);
            if !s.is_finite() || s <= SINGULAR_TOLERANCE {
                return Err("the uniform scale would be singular".into());
            }
            AffineTransform4x4::compose_trs(&TrsDecomposition {
                scale: [s; 3],
                ..trs
            })
            .map_err(|e| e.to_string())?
        }
    };
    Ok((!t.bit_eq(&updated)).then(|| updated.to_row_major()))
}

impl App {
    /// Starts one of the block instance commands by name.
    pub(super) fn block_command(&mut self, word: &str) -> Option<Changed> {
        let word = word.trim_start_matches(['_', '-']);
        let name = *NAMES.iter().find(|n| n.eq_ignore_ascii_case(word))?;
        self.hud.cmd.set_last(name);
        self.blockc.pending = None;
        if let Err(e) = self.ensure_authority() {
            self.hud.cmd.message(format!("{name}: {e}"));
            return Some(quiet());
        }
        let kind = match name {
            "SelBlockInstance" => {
                return Some(self.block_select(name, |p| Ok(p.selectable())));
            }
            "SelMirroredBlocks" => {
                return Some(self.block_select(name, |p| Ok(p.mirrored())));
            }
            "SelBlockInstanceNamed" => Kind::Named,
            "CreateUniqueBlock" => Kind::Unique,
            "ReplaceBlock" => Kind::Replace,
            _ => Kind::ResetScale,
        };
        let mut p = Pending {
            kind,
            stage: if kind == Kind::Named {
                Stage::Name
            } else {
                Stage::Objects
            },
            picked: Vec::new(),
            all: false,
            default_name: String::new(),
        };
        if kind != Kind::Named {
            // The preselection answers the first prompt.
            let pre = self.selected_ids();
            if !pre.is_empty() {
                p.picked = pre;
                self.blockc.pending = Some(p);
                return Some(self.block_objects_done());
            }
        }
        self.blockc.pending = Some(p);
        self.block_ask();
        Some(quiet())
    }

    fn block_doc(&self) -> Result<&hd::Document, String> {
        Ok(&self.history.authority.as_ref().ok_or("no document")?.doc)
    }

    /// Adds `found` to the selection (the earlier selection kept); no Undo step.
    fn block_select(
        &mut self,
        name: &str,
        found: impl FnOnce(&Projection) -> Result<Vec<hd::Id>, String>,
    ) -> Changed {
        let got = self.block_doc().and_then(project).and_then(|p| found(&p));
        let ids = match got {
            Ok(ids) => ids,
            Err(e) => {
                self.hud
                    .cmd
                    .message(format!("{name}: {e}. Nothing selected."));
                self.sync();
                return quiet();
            }
        };
        let want: std::collections::HashSet<hd::Id> = ids.into_iter().collect();
        let objects = &self.scene.doc.objects;
        let mut added = 0;
        for (k, o) in objects.iter().enumerate() {
            let k = k as u32;
            if want.contains(&hd::Id(o.id)) && !self.scene.selected.contains(&k) {
                self.scene.selected.push(k);
                added += 1;
            }
        }
        self.scene.selected.sort_unstable();
        let msg = match (name, added) {
            ("SelMirroredBlocks", 0) => smb::MSG_NO_MIRRORED_BLOCKS.to_string(),
            (_, 0) => sbi::MSG_NO_BLOCK_INSTANCES_ADDED.to_string(),
            (_, 1) => "1 block instance added to selection.".to_string(),
            (_, n) => format!("{n} block instances added to selection."),
        };
        self.hud.cmd.message(msg);
        self.sync();
        quiet()
    }

    fn block_ask(&mut self) {
        let Some(p) = &self.blockc.pending else {
            return;
        };
        let text = match (p.kind, p.stage) {
            (Kind::Named, _) => sbn::SELECT_BLOCK_NAME_PROMPT.to_string(),
            (Kind::Unique, Stage::Objects) => format!(
                "{} Press Enter when done:",
                cub::CREATE_UNIQUE_BLOCK_SELECT_PROMPT.trim_end_matches(':')
            ),
            (Kind::Unique, _) => format!(
                "{} <{}>:",
                cub::CREATE_UNIQUE_BLOCK_NAME_PROMPT_PREFIX,
                p.default_name
            ),
            (Kind::Replace, Stage::Objects) => format!(
                "{} Press Enter when done:",
                rb::PROMPT_SELECT_INSTANCES.trim_end_matches(':')
            ),
            (Kind::Replace, Stage::Replacement) => format!(
                "Select replacement block instance ( All={}  SelectFromBlockDefinitionList  BlockDefinitionName ):",
                if p.all { "Yes" } else { "No" }
            ),
            (Kind::Replace, Stage::Name) => rb::PROMPT_CHOOSE_DEFINITION_NAME.to_string(),
            (Kind::ResetScale, _) => format!(
                "{} Press Enter when done ( Mode={} ):",
                brs::SELECT_INSTANCES_PROMPT.trim_end_matches(':'),
                self.blockc.mode.label()
            ),
        };
        self.sync();
        self.hud.cmd.message(text);
    }

    pub(super) fn block_cancel(&mut self) -> Changed {
        if let Some(p) = self.blockc.pending.take() {
            self.hud.cmd.message(format!("{} cancelled", p.kind.name()));
        }
        self.sync();
        quiet()
    }

    fn block_end(&mut self, done: Result<String, String>, edited: bool) -> Changed {
        let name = self
            .blockc
            .pending
            .take()
            .map(|p| p.kind.name())
            .unwrap_or("Block");
        let msg = match done {
            Ok(m) => m,
            Err(e) => format!("{name}: {e}. Nothing changed."),
        };
        if edited {
            if let Err(e) = self.history.refresh_all(&mut self.scene.doc) {
                self.hud.cmd.message(format!("{name}: {e}"));
            }
            self.scene.rebuild();
        }
        self.hud.cmd.message(msg);
        self.sync();
        if edited {
            changed()
        } else {
            quiet()
        }
    }

    /// Toggles object `id` in the running command's picks (instances only).
    fn blockc_toggle(&mut self, id: hd::Id) {
        let is_instance = self
            .block_doc()
            .ok()
            .and_then(|d| d.object(id))
            .is_some_and(|o| o.geometry.instance.is_some());
        let p = self.blockc.pending.as_mut().expect("running");
        if !is_instance && p.kind != Kind::ResetScale {
            self.hud.cmd.message("Select a block instance".to_string());
            return;
        }
        match p.picked.iter().position(|x| *x == id) {
            Some(k) => {
                p.picked.remove(k);
            }
            None => p.picked.push(id),
        }
        let n = p.picked.len();
        self.hud.cmd.message(format!("{n} object(s) picked"));
        self.block_ask();
    }

    pub(super) fn block_click(&mut self, x: f64, y: f64) -> Changed {
        let id = self
            .pick_object(x, y)
            .and_then(|k| self.scene.doc.objects.get(k as usize))
            .map(|o| hd::Id(o.id));
        let stage = self.blockc.pending.as_ref().map(|p| p.stage);
        match (id, stage) {
            (Some(id), Some(Stage::Objects)) => self.blockc_toggle(id),
            (Some(id), Some(Stage::Replacement)) => return self.block_replacement_instance(id),
            _ => self.hud.cmd.message("Select a block instance".to_string()),
        }
        quiet()
    }

    pub(super) fn block_input(&mut self, line: &str) -> Changed {
        let t = line.trim();
        let Some(p) = self.blockc.pending.as_mut() else {
            return Changed::default();
        };
        let (kind, stage) = (p.kind, p.stage);
        let low = t.to_ascii_lowercase().replace(' ', "");
        match stage {
            Stage::Objects => {
                if t.is_empty() {
                    if p.picked.is_empty() {
                        return self.block_cancel();
                    }
                    return self.block_objects_done();
                }
                if kind == Kind::ResetScale {
                    if let Some(v) = low.strip_prefix("mode") {
                        let v = v.trim_start_matches('=');
                        let mode = match v {
                            "" => Some(match self.blockc.mode {
                                brs::ResetScaleModeV1::One => brs::ResetScaleModeV1::Auto,
                                brs::ResetScaleModeV1::Auto => brs::ResetScaleModeV1::One,
                            }),
                            // Reference help names the second value Automatic.
                            "automatic" => Some(brs::ResetScaleModeV1::Auto),
                            v => brs::ResetScaleModeV1::from_option_value(v),
                        };
                        match mode {
                            Some(m) => self.blockc.mode = m,
                            None => self
                                .hud
                                .cmd
                                .message(format!("Mode needs One or Auto, not \"{v}\"")),
                        }
                        self.block_ask();
                        return quiet();
                    }
                }
                match hd::Id::parse_uuid(t)
                    .filter(|id| self.block_doc().is_ok_and(|d| d.object(*id).is_some()))
                {
                    Some(id) => self.blockc_toggle(id),
                    None => self.hud.cmd.message(format!("Unknown answer \"{t}\"")),
                }
                quiet()
            }
            Stage::Replacement => {
                if t.is_empty() {
                    return self.block_cancel();
                }
                if let Some(v) = low.strip_prefix("all") {
                    p.all = match v.trim_start_matches('=') {
                        "" => !p.all,
                        "yes" | "y" | "true" => true,
                        "no" | "n" | "false" | "none" => false,
                        _ => p.all,
                    };
                    self.block_ask();
                    return quiet();
                }
                if low == "none" {
                    p.all = false;
                    self.block_ask();
                    return quiet();
                }
                if low == "selectfromblockdefinitionlist" {
                    self.hud.cmd.message(
                        "SelectFromBlockDefinitionList is not implemented yet; type the name (BlockDefinitionName)"
                            .to_string(),
                    );
                    self.block_ask();
                    return quiet();
                }
                if low == "blockdefinitionname" {
                    p.stage = Stage::Name;
                    self.block_ask();
                    return quiet();
                }
                if let Some(id) = hd::Id::parse_uuid(t) {
                    return self.block_replacement_instance(id);
                }
                self.block_replace_named(t)
            }
            Stage::Name => match kind {
                Kind::Named => {
                    if t.is_empty() {
                        return self.block_cancel();
                    }
                    let got = self.block_doc().and_then(project).map(|p| p.named(t));
                    match got {
                        Ok(Some(ids)) => {
                            self.blockc.pending = None;
                            self.block_select("SelBlockInstanceNamed", |_| Ok(ids))
                        }
                        Ok(None) => self.block_end(
                            Err(format!("there is no block definition named \"{t}\"")),
                            false,
                        ),
                        Err(e) => self.block_end(Err(e), false),
                    }
                }
                Kind::Unique => {
                    let name = if t.is_empty() {
                        p.default_name.clone()
                    } else {
                        t.to_string()
                    };
                    self.block_make_unique(&name)
                }
                _ => {
                    if t.is_empty() {
                        return self.block_cancel();
                    }
                    self.block_replace_named(t)
                }
            },
        }
    }

    /// The object step is answered: CreateUniqueBlock asks the name, ReplaceBlock the
    /// replacement, BlockResetScale resets.
    fn block_objects_done(&mut self) -> Changed {
        let kind = self.blockc.pending.as_ref().expect("running").kind;
        if kind == Kind::ResetScale {
            return self.block_reset_scale();
        }
        let p = self.blockc.pending.as_ref().expect("running");
        match p.kind {
            Kind::ResetScale => quiet(),
            Kind::Replace => {
                let doc = match self.block_doc() {
                    Ok(d) => d,
                    Err(e) => return self.block_end(Err(e), false),
                };
                let ids: Vec<hd::Id> = p
                    .picked
                    .iter()
                    .copied()
                    .filter(|id| {
                        doc.object(*id)
                            .is_some_and(|o| o.geometry.instance.is_some())
                    })
                    .collect();
                if ids.is_empty() {
                    return self.block_end(Err("no block instance is selected".into()), false);
                }
                let p = self.blockc.pending.as_mut().expect("running");
                p.picked = ids;
                p.stage = Stage::Replacement;
                self.scene.selected.clear();
                self.block_ask();
                quiet()
            }
            Kind::Unique => {
                let got = (|| {
                    let doc = self.block_doc()?;
                    let mut def = None;
                    for id in &p.picked {
                        let Some(i) = doc.object(*id).and_then(|o| o.geometry.instance.as_ref())
                        else {
                            continue;
                        };
                        match def {
                            Some(d) if d != i.definition => {
                                return Err(
                                    "the selected instances use different block definitions; select instances of one definition"
                                        .to_string(),
                                );
                            }
                            _ => def = Some(i.definition),
                        }
                    }
                    let def = def.ok_or("no block instance is selected")?;
                    let source = doc.block(def).ok_or("no such block definition")?;
                    let name = project(doc)?
                        .table
                        .next_unique_definition_name(&format!("{}_1", source.name))
                        .map_err(|e| e.to_string())?;
                    Ok(name)
                })();
                match got {
                    Ok(name) => {
                        let p = self.blockc.pending.as_mut().expect("running");
                        p.default_name = name;
                        p.stage = Stage::Name;
                        self.scene.selected.clear();
                        self.block_ask();
                        quiet()
                    }
                    Err(e) => self.block_end(Err(e), false),
                }
            }
            Kind::Named => quiet(),
        }
    }

    fn block_make_unique(&mut self, name: &str) -> Changed {
        let picked = self
            .blockc
            .pending
            .as_ref()
            .expect("running")
            .picked
            .clone();
        let done = (|| {
            let a = self.history.authority.as_mut().ok_or("no document")?;
            let proj = project(&a.doc)?;
            if proj.table.definition_by_name(name.trim()).is_some() {
                return Err(format!(
                    "a block definition named \"{}\" exists",
                    name.trim()
                ));
            }
            let ids: Vec<hd::Id> = picked
                .iter()
                .copied()
                .filter(|id| proj.instance(*id).is_some())
                .collect();
            let def = proj.def(
                proj.instance(ids[0])
                    .ok_or("no block instance")?
                    .definition_id,
            );
            let n = ids.len();
            let name = name.trim().to_string();
            let placed: Vec<(hd::Id, [f64; 16])> = ids
                .iter()
                .map(|id| {
                    (
                        *id,
                        proj.instance(*id)
                            .expect("filtered")
                            .transform
                            .to_row_major(),
                    )
                })
                .collect();
            a.step("CreateUniqueBlock", |t| {
                let copy = t.duplicate_block(def, &name)?;
                placed
                    .iter()
                    .try_for_each(|(id, xf)| t.set_instance(*id, copy, xf))
            })?;
            Ok(format!(
                "CreateUniqueBlock: {n} block instance(s) now use the new block definition \"{name}\""
            ))
        })();
        let ok = done.is_ok();
        self.block_end(done, ok)
    }

    /// ReplaceBlock's replacement by a picked instance.
    fn block_replacement_instance(&mut self, id: hd::Id) -> Changed {
        let def = self
            .block_doc()
            .ok()
            .and_then(|d| d.object(id))
            .and_then(|o| o.geometry.instance.as_ref())
            .map(|i| i.definition);
        match def {
            Some(d) => self.block_replace(d),
            None => {
                self.hud.cmd.message("Select a block instance".to_string());
                self.block_ask();
                quiet()
            }
        }
    }

    fn block_replace_named(&mut self, name: &str) -> Changed {
        let def = self.block_doc().ok().and_then(|d| {
            d.blocks()
                .iter()
                .find(|b| b.name.eq_ignore_ascii_case(name.trim()))
                .map(|b| b.id)
        });
        match def {
            Some(d) => self.block_replace(d),
            None => {
                self.hud.cmd.message(format!(
                    "There is no block definition named \"{}\"",
                    name.trim()
                ));
                self.block_ask();
                quiet()
            }
        }
    }

    fn block_replace(&mut self, replacement: hd::Id) -> Changed {
        let p = self.blockc.pending.as_ref().expect("running");
        let (picked, all) = (p.picked.clone(), p.all);
        let mut edited = false;
        let done = (|| {
            let a = self.history.authority.as_mut().ok_or("no document")?;
            let proj = project(&a.doc)?;
            let mut ids = picked.clone();
            if all {
                let olds: Vec<hd::Id> = picked
                    .iter()
                    .filter_map(|id| a.doc.object(*id)?.geometry.instance.as_ref())
                    .map(|i| i.definition)
                    .collect();
                for &oid in a.doc.object_ids() {
                    let o = a.doc.object(oid).expect("listed");
                    if o.attributes.mode != hd::MODE_BLOCK_MEMBER
                        && o.geometry
                            .instance
                            .as_ref()
                            .is_some_and(|i| olds.contains(&i.definition))
                        && !ids.contains(&oid)
                    {
                        ids.push(oid);
                    }
                }
            }
            if let Some(id) = ids.iter().find(|id| proj.replace_nests(**id, replacement)) {
                return Err(format!(
                    "the replacement would nest a block definition in itself (instance {})",
                    id.to_uuid_string()
                ));
            }
            let name = a
                .doc
                .block(replacement)
                .map(|b| b.name.clone())
                .unwrap_or_default();
            let todo: Vec<(hd::Id, [f64; 16])> = ids
                .iter()
                .filter_map(|id| {
                    let i = a.doc.object(*id)?.geometry.instance.as_ref()?;
                    (i.definition != replacement).then_some((*id, i.xform))
                })
                .collect();
            if todo.is_empty() {
                return Ok(format!(
                    "ReplaceBlock: the instance(s) already use \"{name}\"; nothing changed"
                ));
            }
            a.step("ReplaceBlock", |t| {
                todo.iter()
                    .try_for_each(|(id, xf)| t.set_instance(*id, replacement, xf))
            })?;
            edited = true;
            Ok(format!(
                "ReplaceBlock: {} block instance(s) now use \"{name}\"",
                todo.len()
            ))
        })();
        self.block_end(done, edited)
    }

    fn block_reset_scale(&mut self) -> Changed {
        let picked = self
            .blockc
            .pending
            .as_ref()
            .expect("running")
            .picked
            .clone();
        let mode = self.blockc.mode;
        let mut edited = false;
        let done = (|| {
            let a = self.history.authority.as_mut().ok_or("no document")?;
            let mut skipped = 0;
            let mut todo = Vec::new();
            for id in &picked {
                let Some(i) = a.doc.object(*id).and_then(|o| o.geometry.instance.as_ref()) else {
                    skipped += 1;
                    continue;
                };
                if let Some(xf) = reset_scale(&i.xform, mode)? {
                    todo.push((*id, i.definition, xf));
                }
            }
            let skip = if skipped > 0 {
                format!("; {skipped} object(s) that are not block instances skipped")
            } else {
                String::new()
            };
            if todo.is_empty() {
                return Ok(format!(
                    "BlockResetScale: no block instance scale changed{skip}"
                ));
            }
            a.step("BlockResetScale", |t| {
                todo.iter()
                    .try_for_each(|(id, def, xf)| t.set_instance(*id, *def, xf))
            })?;
            edited = true;
            Ok(format!(
                "BlockResetScale: reset the scale of {} block instance(s) (Mode={}){skip}",
                todo.len(),
                mode.label()
            ))
        })();
        self.block_end(done, edited)
    }
}

#[cfg(test)]
#[path = "blockcmds_tests.rs"]
mod tests;
