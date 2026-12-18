//! Layer commands (#989 #990 #992 #995 #996 #997 #1006 #1021): ChangeToCurrentLayer,
//! CopyToLayer, MatchLayer, SetLayerToObject, OneLayerOn, OneLayerOff, DupLayer and
//! SelLayerNumber.
//!
//! The host reports the layer table, the current layer, one row per named object (its
//! layer, hidden/locked state and whether it is in the chosen set or is the picked
//! target) and the typed answer. [`plan`] decides everything and returns a [`Plan`]:
//! objects to move or copy, layers to turn on/off, the layer to make current, a layer to
//! create, rows to select and the report line. The host only applies the plan, inside the
//! one Undo record its command already owns; a plan with no document change
//! ([`Plan::changes`] false) must not record Undo. A refusal changes nothing.
//!
//! OURS (no reference measurement yet; each listed for a reference check):
//! - CopyToLayer `SetCurrent` defaults to No; copies sit at the same position.
//! - DupLayer duplicates only the chosen layer (not its sublayers) under the same parent;
//!   the default name is `<name> 001` (next free number); every object on the layer is
//!   copied, hidden and locked ones included, since the layer is duplicated whole.
//! - OneLayerOn makes the chosen layer current (the current layer cannot be off) and keeps
//!   its parent chain on; locked state is never changed.
//! - OneLayerOff refuses the current layer instead of switching the current layer.
//! - SelLayerNumber takes one index; hidden and locked objects are not selected.
//! - Layer names match case-insensitively, as the host's layer table keeps them unique.
use crate::MALFORMED;
use std::panic::{catch_unwind, AssertUnwindSafe};

pub const OP_CHANGE_TO_CURRENT: u32 = 1;
pub const OP_COPY_TO_LAYER: u32 = 2;
pub const OP_MATCH_LAYER: u32 = 3;
pub const OP_SET_LAYER_TO_OBJECT: u32 = 4;
pub const OP_ONE_LAYER_ON: u32 = 5;
pub const OP_ONE_LAYER_OFF: u32 = 6;
pub const OP_DUP_LAYER: u32 = 7;
pub const OP_SEL_LAYER_NUMBER: u32 = 8;

/// Option bits.
pub const SET_CURRENT: u32 = 1;
/// CopyToLayer `NewLayer`: the typed answer names a layer to create.
pub const NEW_LAYER: u32 = 2;

/// One layer-table row (index = position in the table).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Layer {
    pub name: String,
    pub parent: Option<usize>,
    pub on: bool,
    pub locked: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Object {
    pub layer: usize,
    pub hidden: bool,
    pub locked: bool,
    /// In the selected set the command acts on.
    pub chosen: bool,
    /// The single object the user picked to name a layer (may also be chosen).
    pub picked: bool,
}

/// A layer the plan refers to: an existing row, or the one the plan creates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    Existing(usize),
    New,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Plan {
    /// (object row, layer): change the object's layer.
    pub moves: Vec<(usize, usize)>,
    /// (object row, layer): add a copy of the object (exact geometry, same attributes)
    /// on the layer.
    pub copies: Vec<(usize, Target)>,
    /// Layers whose on/off state changes, with the new state.
    pub visibility: Vec<(usize, bool)>,
    pub current: Option<Target>,
    /// (layer whose settings and parent to copy, or None for a fresh layer; name).
    pub new_layer: Option<(Option<usize>, String)>,
    /// Object rows to select (replacing the selection).
    pub select: Vec<usize>,
    pub message: String,
}

impl Plan {
    /// True when applying the plan writes the document (and so records one Undo step).
    pub fn changes(&self) -> bool {
        !(self.moves.is_empty()
            && self.copies.is_empty()
            && self.visibility.is_empty()
            && self.current.is_none()
            && self.new_layer.is_none())
    }
}

pub struct Request<'a> {
    pub op: u32,
    pub options: u32,
    pub current: usize,
    pub layers: &'a [Layer],
    pub objects: &'a [Object],
    /// The typed answer (layer name, layer number or new layer name), if any.
    pub typed: Option<&'a str>,
}

fn plural(count: usize, noun: &str) -> String {
    if count == 1 {
        format!("1 {noun}")
    } else {
        format!("{count} {noun}s")
    }
}

/// Trimmed, with one pair of surrounding double quotes removed (names with spaces).
fn unquote(text: &str) -> &str {
    let text = text.trim();
    if text.len() >= 2 && text.starts_with('"') && text.ends_with('"') {
        text[1..text.len() - 1].trim()
    } else {
        text
    }
}

fn find_layer(layers: &[Layer], name: &str) -> Option<usize> {
    let want = unquote(name).to_lowercase();
    layers.iter().position(|l| l.name.to_lowercase() == want)
}

/// The next free `<base> NNN` name.
fn next_free_name(layers: &[Layer], base: &str) -> String {
    (1..)
        .map(|n| format!("{base} {n:03}"))
        .find(|name| find_layer(layers, name).is_none())
        .expect("unbounded")
}

/// `index` and every ancestor of it (cycle-safe).
fn chain(layers: &[Layer], index: usize) -> Vec<usize> {
    let mut out = vec![index];
    let mut at = layers[index].parent;
    while let Some(parent) = at {
        if parent >= layers.len() || out.contains(&parent) {
            break;
        }
        out.push(parent);
        at = layers[parent].parent;
    }
    out
}

/// A refused plan: nothing changes. `retry` refusals keep the command at its last prompt
/// (a correctable answer: a target inside the selection, a layer name already used).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refusal {
    pub line: String,
    pub retry: bool,
}

impl Refusal {
    fn retry(line: String) -> Self {
        Refusal { line, retry: true }
    }
}

impl From<String> for Refusal {
    fn from(line: String) -> Self {
        Refusal { line, retry: false }
    }
}

impl From<&str> for Refusal {
    fn from(line: &str) -> Self {
        line.to_owned().into()
    }
}

/// Decide a layer command. `Err` is a refusal line: nothing changes.
pub fn plan(request: &Request) -> Result<Plan, Refusal> {
    let Request {
        op,
        options,
        current,
        layers,
        objects,
        typed,
    } = *request;
    let name = |i: usize| layers[i].name.as_str();
    let chosen: Vec<usize> = (0..objects.len()).filter(|&i| objects[i].chosen).collect();
    let picked = objects.iter().position(|o| o.picked);
    // Several typed answers arrive newline-joined; the first names the layer.
    let typed = typed
        .and_then(|t| t.split('\n').next())
        .map(unquote)
        .filter(|t| !t.is_empty());
    // The layer named by the typed answer or, failing that, the picked object.
    let target = |command: &str| -> Result<usize, String> {
        if let Some(text) = typed {
            return find_layer(layers, text)
                .ok_or_else(|| format!("{command}: there is no layer named {text:?}"));
        }
        picked
            .map(|row| objects[row].layer)
            .ok_or_else(|| format!("{command}: no layer chosen"))
    };
    let mut plan = Plan::default();
    match op {
        OP_CHANGE_TO_CURRENT | OP_MATCH_LAYER => {
            let command = if op == OP_MATCH_LAYER {
                "MatchLayer"
            } else {
                "ChangeToCurrentLayer"
            };
            if chosen.is_empty() {
                return Err(format!("{command}: no objects selected").into());
            }
            let layer = if op == OP_MATCH_LAYER {
                let row = picked.ok_or_else(|| format!("{command}: no target object picked"))?;
                if chosen.contains(&row) {
                    return Err(Refusal::retry(format!(
                        "{command}: the target object is one of the objects to change \
                         -- pick an object on another layer"
                    )));
                }
                objects[row].layer
            } else {
                current
            };
            plan.moves = chosen
                .iter()
                .filter(|&&row| objects[row].layer != layer)
                .map(|&row| (row, layer))
                .collect();
            let unchanged = chosen.len() - plan.moves.len();
            plan.message = format!(
                "{command}: {} changed to layer {}",
                plural(plan.moves.len(), "object"),
                name(layer)
            );
            if unchanged > 0 {
                plan.message += &format!(" ({unchanged} already there)");
            }
        }
        OP_COPY_TO_LAYER => {
            if chosen.is_empty() {
                return Err("CopyToLayer: no objects selected".into());
            }
            let (layer, shown) = if options & NEW_LAYER != 0 {
                let text = typed.ok_or("CopyToLayer: no name given for the new layer")?;
                if find_layer(layers, text).is_some() {
                    return Err(format!(
                        "CopyToLayer: a layer named {text:?} already exists (names must be unique)"
                    )
                    .into());
                }
                plan.new_layer = Some((None, text.to_owned()));
                (Target::New, text.to_owned())
            } else {
                let layer = target("CopyToLayer")?;
                if layers[layer].locked {
                    return Err(format!("CopyToLayer: layer {} is locked", name(layer)).into());
                }
                (Target::Existing(layer), name(layer).to_owned())
            };
            plan.copies = chosen.iter().map(|&row| (row, layer)).collect();
            if options & SET_CURRENT != 0 && layer != Target::Existing(current) {
                plan.current = Some(layer);
            }
            plan.message = format!(
                "CopyToLayer: {} copied to layer {shown}",
                plural(chosen.len(), "object")
            );
        }
        OP_SET_LAYER_TO_OBJECT => {
            let row = picked.ok_or("SetLayerToObject: no object picked")?;
            let layer = objects[row].layer;
            if layer == current {
                plan.message = format!("SetLayerToObject: {} is already current", name(layer));
            } else {
                plan.current = Some(Target::Existing(layer));
                plan.message = format!("SetLayerToObject: {} is now current", name(layer));
            }
        }
        OP_ONE_LAYER_ON => {
            let layer = target("OneLayerOn")?;
            let keep = chain(layers, layer);
            plan.visibility = (0..layers.len())
                .filter_map(|i| {
                    let on = keep.contains(&i);
                    (layers[i].on != on).then_some((i, on))
                })
                .collect();
            if layer != current {
                plan.current = Some(Target::Existing(layer));
            }
            plan.message = if plan.changes() {
                format!("OneLayerOn: only {} is on", name(layer))
            } else {
                format!("OneLayerOn: {} is already the only layer on", name(layer))
            };
        }
        OP_ONE_LAYER_OFF => {
            let row = picked.ok_or("OneLayerOff: no object picked")?;
            let layer = objects[row].layer;
            if layer == current {
                return Err(format!(
                    "OneLayerOff: {} is the current layer and cannot be turned off",
                    name(layer)
                )
                .into());
            }
            if layers[layer].on {
                plan.visibility.push((layer, false));
                plan.message = format!("OneLayerOff: {} is off", name(layer));
            } else {
                plan.message = format!("OneLayerOff: {} is already off", name(layer));
            }
        }
        OP_DUP_LAYER => {
            let source = target("DupLayer")?;
            // The new name is the second typed answer: `typed` is "<layer>\n<new name>".
            let new_name = request
                .typed
                .and_then(|t| t.split_once('\n'))
                .map(|(_, n)| unquote(n))
                .filter(|n| !n.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| next_free_name(layers, name(source)));
            if find_layer(layers, &new_name).is_some() {
                return Err(Refusal::retry(format!(
                    "DupLayer: a layer named {new_name:?} already exists -- type another name"
                )));
            }
            plan.copies = (0..objects.len())
                .filter(|&row| objects[row].layer == source)
                .map(|row| (row, Target::New))
                .collect();
            if options & SET_CURRENT != 0 {
                plan.current = Some(Target::New);
            }
            plan.message = format!(
                "DupLayer: {} duplicated as {new_name} with {}",
                name(source),
                plural(plan.copies.len(), "object")
            );
            plan.new_layer = Some((Some(source), new_name));
        }
        OP_SEL_LAYER_NUMBER => {
            let text = typed.ok_or("SelLayerNumber: no layer number given")?;
            let number: usize = text
                .parse()
                .map_err(|_| format!("SelLayerNumber: {text:?} is not a layer number"))?;
            if number >= layers.len() {
                return Err(format!(
                    "SelLayerNumber: there is no layer number {number} (numbers run 0 to {})",
                    layers.len().saturating_sub(1)
                )
                .into());
            }
            plan.select = (0..objects.len())
                .filter(|&i| {
                    let o = &objects[i];
                    o.layer == number && !o.hidden && !o.locked
                })
                .collect();
            plan.message = format!(
                "SelLayerNumber: {} selected on {}",
                plural(plan.select.len(), "object"),
                name(number)
            );
        }
        _ => return Err(String::new().into()),
    }
    Ok(plan)
}

fn number(field: Option<&str>) -> Option<usize> {
    field?.parse().ok()
}

/// Parse the host's tab/newline request (see `nc_layer_plan`).
/// (op, options, current, layers, objects, newline-joined typed answers).
type Parsed = (u32, u32, usize, Vec<Layer>, Vec<Object>, Option<String>);

fn parse(input: &str) -> Option<Parsed> {
    let mut lines = input.split('\n');
    let mut head = lines.next()?.split('\t');
    let op: u32 = head.next()?.parse().ok()?;
    let options: u32 = head.next()?.parse().ok()?;
    let current = number(head.next())?;
    let (mut layers, mut objects, mut typed): (Vec<Layer>, Vec<Object>, Vec<&str>) =
        Default::default();
    for line in lines {
        let mut f = line.split('\t');
        match f.next()? {
            "L" => {
                let name = f.next()?.to_owned();
                let parent: i64 = f.next()?.parse().ok()?;
                let flags: u32 = f.next()?.parse().ok()?;
                layers.push(Layer {
                    name,
                    parent: usize::try_from(parent).ok(),
                    on: flags & 1 != 0,
                    locked: flags & 2 != 0,
                });
            }
            "O" => {
                let layer = number(f.next())?;
                let flags: u32 = f.next()?.parse().ok()?;
                let role: u32 = f.next()?.parse().ok()?;
                if role > 3 {
                    return None;
                }
                objects.push(Object {
                    layer,
                    hidden: flags & 1 != 0,
                    locked: flags & 2 != 0,
                    chosen: role & 1 != 0,
                    picked: role & 2 != 0,
                });
            }
            "A" => typed.push(f.next()?),
            "" => continue,
            _ => return None,
        }
        if f.next().is_some() {
            return None;
        }
    }
    let n = layers.len();
    let bad_parent = layers.iter().any(|l| l.parent.is_some_and(|p| p >= n));
    if current >= n || bad_parent || objects.iter().any(|o| o.layer >= n) {
        return None;
    }
    if objects.iter().filter(|o| o.picked).count() > 1 {
        return None;
    }
    let typed = (!typed.is_empty()).then(|| typed.join("\n"));
    Some((op, options, current, layers, objects, typed))
}

/// The plan as the host reads it: a first line `ok`, `refuse` or `retry` (re-prompt), then one record per line.
pub fn encode(result: &Result<Plan, Refusal>) -> String {
    let plan = match result {
        Err(Refusal { line, retry }) => {
            return format!("{}\nR\t{line}", if *retry { "retry" } else { "refuse" })
        }
        Ok(plan) => plan,
    };
    let target = |t: &Target| match t {
        Target::Existing(i) => i.to_string(),
        Target::New => "-1".into(),
    };
    let mut out = vec!["ok".to_owned()];
    if let Some((source, name)) = &plan.new_layer {
        let source = source.map_or("-1".into(), |s| s.to_string());
        out.push(format!("N\t{source}\t{name}"));
    }
    out.extend(plan.moves.iter().map(|(r, l)| format!("M\t{r}\t{l}")));
    out.extend(
        plan.copies
            .iter()
            .map(|(r, l)| format!("C\t{r}\t{}", target(l))),
    );
    out.extend(
        plan.visibility
            .iter()
            .map(|(l, on)| format!("V\t{l}\t{}", u8::from(*on))),
    );
    out.extend(plan.current.iter().map(|t| format!("K\t{}", target(t))));
    out.extend(plan.select.iter().map(|r| format!("S\t{r}")));
    out.push(format!("R\t{}", plan.message));
    out.join("\n")
}

/// Decide a layer command from the host's UTF-8 request and write the encoded plan.
///
/// Request: a head line `op\toptions\tcurrent`, then `L\tname\tparent(-1 none)\tflags(1 on,
/// 2 locked)` per layer in table order, `O\tlayer\tflags(1 hidden, 2 locked)\trole(bits: 1
/// chosen, 2 picked)` per object and `A\ttext` per typed answer. Returns the length
/// written, or a negated `NC_MALFORMED` / `NC_CAPACITY` (nothing written).
///
/// # Safety
/// `input` must cover `len` bytes and `out` must cover `capacity` bytes.
#[no_mangle]
pub unsafe extern "C" fn nc_layer_plan(
    input: *const u8,
    len: usize,
    out: *mut u8,
    capacity: usize,
) -> isize {
    let run = || {
        if input.is_null() || out.is_null() || len > 1 << 26 {
            return None;
        }
        let text = std::str::from_utf8(std::slice::from_raw_parts(input, len)).ok()?;
        let (op, options, current, layers, objects, typed) = parse(text)?;
        if !(OP_CHANGE_TO_CURRENT..=OP_SEL_LAYER_NUMBER).contains(&op) || options > 3 {
            return None;
        }
        let result = plan(&Request {
            op,
            options,
            current,
            layers: &layers,
            objects: &objects,
            typed: typed.as_deref(),
        });
        Some(encode(&result))
    };
    match catch_unwind(AssertUnwindSafe(run)) {
        Ok(Some(reply)) if reply.len() <= capacity => {
            std::ptr::copy_nonoverlapping(reply.as_ptr(), out, reply.len());
            reply.len() as isize
        }
        Ok(Some(_)) => -(crate::CAPACITY as isize),
        _ => -(MALFORMED as isize),
    }
}
