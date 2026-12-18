//! Selection command family, first native slice (#223): SelAll, SelNone, Invert and
//! the six object-type filters. Selection never writes the document, so these need
//! no document adapter: the host reports one fact row per named document object, the
//! policy here returns the ordered rows to select (REPLACE) and the report line, and
//! the host applies the selection in one place.
//!
//! Ported from `commands.py` `SelAllCmd`/`_SelKindCmd`/`_added_to_selection`/
//! `_selection_noun` and `sel_commands.py`. MEASURED (Research13 #76/#134): SelAll and
//! Invert only take visible, unlocked objects. MEASURED (help, Lock): "You cannot select
//! locked objects."; (help, Hide): Hide "conceals selected objects from view". So the
//! type filters also skip hidden and locked objects -- a deliberate correction of the
//! Python host, which selected them (README, #223).
use crate::{header_ok, CAPACITY, MALFORMED, OK};
use std::panic::{catch_unwind, AssertUnwindSafe};

pub const SELECT_ALL: u32 = 1;
pub const SELECT_NONE: u32 = 2;
pub const SELECT_INVERT: u32 = 3;
pub const SELECT_CURVES: u32 = 4;
pub const SELECT_SURFACES: u32 = 5;
pub const SELECT_POLYSURFACES: u32 = 6;
pub const SELECT_POINTS: u32 = 7;
pub const SELECT_CLOSED_CURVES: u32 = 8;
pub const SELECT_OPEN_CURVES: u32 = 9;
/// Property family (`property_select.py`, retired): each ADDS to the selection.
pub const SELECT_NAME: u32 = 10;
pub const SELECT_GROUP: u32 = 11;
pub const SELECT_KEY: u32 = 12;
pub const SELECT_VALUE: u32 = 13;
pub const SELECT_KEY_VALUE: u32 = 14;
/// SelLayer: `arguments[0]` = the typed layer name/pattern; `table` = the layer table.
pub const SELECT_LAYER: u32 = 15;
/// SelLast / SelPrev: `arguments` = `["1"|"0" (DeselectOthersBeforeSelect), names...]`
/// from the host's selection history; no arguments = no history at all.
pub const SELECT_LAST: u32 = 16;
pub const SELECT_PREVIOUS: u32 = 17;
/// SelDup: rows carry the host's geometry fingerprint.
pub const SELECT_DUPLICATES: u32 = 18;
/// One answer at Select's "Select objects:" prompt: `arguments[0]` = the typed word.
pub const SELECT_WORD: u32 = 19;
/// SelID: `arguments[0]` = the typed object ID; each row's `fingerprint` carries that object's
/// `Attributes.Id` text. Adds to the selection like SelName.
pub const SELECT_ID: u32 = 20;
/// SelVisible: visible, unlocked surfaces/breps/extrusions/meshes inside the dragged
/// crossing window (`OBJECT_IN_CROSSING_WINDOW`) with at least one unoccluded
/// depth-buffer pixel (`visible_pixels > 0`) in the active view.
pub const SELECT_VISIBLE: u32 = 21;

/// Object kinds the host reports (the rhino3dm geometry class).
pub const OBJECT_OTHER: u32 = 0;
pub const OBJECT_CURVE: u32 = 1;
pub const OBJECT_POINT: u32 = 2;
pub const OBJECT_BREP: u32 = 3;
pub const OBJECT_EXTRUSION: u32 = 4;
pub const OBJECT_MESH: u32 = 5;

pub const OBJECT_HIDDEN: u32 = 1;
pub const OBJECT_LOCKED: u32 = 2;
/// A curve whose `IsClosed` is true.
pub const OBJECT_CLOSED: u32 = 4;
/// `IsClosed` could not be read: the curve is neither open nor closed.
pub const OBJECT_CLOSED_UNKNOWN: u32 = 8;
/// Mode is neither Normal, Hidden nor Locked (property commands take Normal only).
pub const OBJECT_ABNORMAL: u32 = 16;
/// Object is inside or crosses the host's dragged crossing window.
pub const OBJECT_IN_CROSSING_WINDOW: u32 = 32;

const VALID_OBJECT_FLAGS: u32 = OBJECT_HIDDEN
    | OBJECT_LOCKED
    | OBJECT_CLOSED
    | OBJECT_CLOSED_UNKNOWN
    | OBJECT_ABNORMAL
    | OBJECT_IN_CROSSING_WINDOW;

/// How the host applies the selection: through the viewport session (refusing
/// without one, as `SelAll` always has) or straight on the document context.
pub const APPLY_VIEWPORT: u32 = 1;
pub const APPLY_DOCUMENT: u32 = 2;
/// Select the rows on the document context, keeping the current selection: rows at
/// or past the object count are entries of `before`.
pub const APPLY_ADD: u32 = 3;
/// Nothing to apply: print the report (a refusal) instead.
pub const APPLY_NONE: u32 = 0;

/// One named document object, as the host sees it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ObjectFacts {
    pub name: String,
    pub kind: u32,
    pub flags: u32,
    /// Brep face count (0 when unreadable).
    pub faces: u32,
    /// Group-table indices this object belongs to (`GetGroupList2`).
    pub groups: Vec<u32>,
    /// User text rows `(key, value)` (`GetUserStrings2`), in order.
    pub user_text: Vec<(String, String)>,
    /// `Attributes.LayerIndex`.
    pub layer: u32,
    /// A host text fact: SelDup's shape-and-position fingerprint, or SelID's object ID text;
    /// `None` when unreadable (or not asked for).
    pub fingerprint: Option<String>,
    /// Number of unoccluded depth-buffer pixels in the active view (host depth pass).
    pub visible_pixels: u32,
}

impl ObjectFacts {
    fn selectable(&self) -> bool {
        self.flags & (OBJECT_HIDDEN | OBJECT_LOCKED) == 0
    }
    /// `property_select.selectable_mode`: Mode is exactly Normal.
    fn normal(&self) -> bool {
        self.flags & (OBJECT_HIDDEN | OBJECT_LOCKED | OBJECT_ABNORMAL) == 0
    }
    fn curve(&self) -> bool {
        self.kind == OBJECT_CURVE
    }
    fn known_closed(&self) -> Option<bool> {
        (self.curve() && self.flags & OBJECT_CLOSED_UNKNOWN == 0)
            .then_some(self.flags & OBJECT_CLOSED != 0)
    }
    fn matches(&self, command: u32) -> bool {
        match command {
            SELECT_CURVES => self.curve(),
            SELECT_SURFACES => self.kind == OBJECT_BREP && self.faces == 1,
            SELECT_POLYSURFACES => self.kind == OBJECT_BREP && self.faces > 1,
            SELECT_POINTS => self.kind == OBJECT_POINT,
            SELECT_CLOSED_CURVES => self.known_closed() == Some(true),
            SELECT_OPEN_CURVES => self.known_closed() == Some(false),
            SELECT_VISIBLE => {
                matches!(self.kind, OBJECT_BREP | OBJECT_EXTRUSION | OBJECT_MESH)
                    && (self.flags & OBJECT_IN_CROSSING_WINDOW != 0)
                    && self.visible_pixels > 0
            }
            _ => false,
        }
    }
    /// `_selection_noun(geom, 1)`.
    fn noun(&self) -> &'static str {
        match self.kind {
            OBJECT_CURVE => "curve",
            OBJECT_BREP if self.faces == 1 => "surface",
            OBJECT_BREP => "polysurface",
            OBJECT_EXTRUSION => "extrusion",
            OBJECT_MESH => "mesh",
            OBJECT_POINT => "point",
            _ => "object",
        }
    }
}

/// The rows to select (replacing the selection) and how to apply them, or None for
/// an unknown command.
pub fn select(
    command: u32,
    objects: &[ObjectFacts],
    selected: &[&str],
) -> Option<(Vec<usize>, u32)> {
    // `dict.fromkeys` over names: the first row of each name, in document order.
    let distinct = |keep: &dyn Fn(&ObjectFacts) -> bool| -> Vec<usize> {
        let mut seen: Vec<&str> = Vec::new();
        (0..objects.len())
            .filter(|&i| {
                let o = &objects[i];
                keep(o) && !seen.contains(&o.name.as_str()) && {
                    seen.push(&o.name);
                    true
                }
            })
            .collect()
    };
    Some(match command {
        SELECT_ALL => (distinct(&|o| o.selectable()), APPLY_VIEWPORT),
        SELECT_NONE => (Vec::new(), APPLY_VIEWPORT),
        SELECT_INVERT => (
            distinct(&|o| o.selectable() && !selected.contains(&o.name.as_str())),
            APPLY_VIEWPORT,
        ),
        SELECT_CURVES..=SELECT_OPEN_CURVES | SELECT_VISIBLE => (
            (0..objects.len())
                .filter(|&i| objects[i].selectable() && objects[i].matches(command))
                .collect(),
            APPLY_DOCUMENT,
        ),
        _ => return None,
    })
}

/// `_added_to_selection`: the report for what the command added. `wanted` are the
/// rows [`select`] returned; `found` the names the host's apply reported. `None`
/// when the command prints nothing (SelNone).
pub fn report(
    command: u32,
    objects: &[ObjectFacts],
    before: &[&str],
    wanted: &[usize],
    found: &[&str],
) -> Option<String> {
    let names: Vec<&str> = match command {
        SELECT_NONE => return None,
        SELECT_ALL | SELECT_INVERT => found.to_vec(),
        _ => wanted
            .iter()
            .map(|&i| {
                objects
                    .get(i)
                    .map_or_else(|| before[i - objects.len()], |o| o.name.as_str())
            })
            .collect(),
    };
    Some(added_line(objects, before, &names))
}

/// fnmatch-style match of a SelName pattern, both sides lowercased (`fnmatchcase`
/// on `.lower()`): `*`, `?` and `[...]` classes (`[!...]` negates, `a-z` ranges, a
/// leading `]` is literal; an unclosed `[` is literal).
fn fnmatch(name: &[char], pattern: &[char]) -> bool {
    let Some((&p, rest)) = pattern.split_first() else {
        return name.is_empty();
    };
    match p {
        '*' => (0..=name.len()).any(|i| fnmatch(&name[i..], rest)),
        '?' => !name.is_empty() && fnmatch(&name[1..], rest),
        '[' => {
            let mut j = 0;
            let negate = rest.first() == Some(&'!');
            if negate {
                j += 1;
            }
            if rest.get(j) == Some(&']') {
                j += 1;
            }
            while j < rest.len() && rest[j] != ']' {
                j += 1;
            }
            if j >= rest.len() {
                return name.first() == Some(&'[') && fnmatch(&name[1..], rest);
            }
            let class = &rest[usize::from(negate)..j];
            let Some(&c) = name.first() else { return false };
            let mut hit = false;
            let mut k = 0;
            while k < class.len() {
                if k + 2 < class.len() && class[k + 1] == '-' {
                    hit |= class[k] <= c && c <= class[k + 2];
                    k += 3;
                } else {
                    hit |= class[k] == c;
                    k += 1;
                }
            }
            hit != negate && fnmatch(&name[1..], &rest[j + 1..])
        }
        _ => name.first() == Some(&p) && fnmatch(&name[1..], rest),
    }
}

fn lower_chars(text: &str) -> Vec<char> {
    text.to_lowercase().chars().collect()
}

/// The user-text wildcard (MEASURED, selection_commands: `?`, `*` and `~`; `~` quotes
/// the next character, a trailing `~` is literal), case-insensitive.
fn text_matches(text: &str, pattern: &str) -> bool {
    enum Tok {
        Any,
        One,
        Lit(char),
    }
    let p: Vec<char> = pattern.chars().collect();
    let mut toks = Vec::new();
    let mut i = 0;
    while i < p.len() {
        toks.push(match p[i] {
            '~' if i + 1 < p.len() => {
                i += 1;
                Tok::Lit(p[i])
            }
            '*' => Tok::Any,
            '?' => Tok::One,
            c => Tok::Lit(c),
        });
        i += 1;
    }
    fn go(t: &[char], toks: &[Tok]) -> bool {
        match toks.split_first() {
            None => t.is_empty(),
            Some((Tok::Any, rest)) => (0..=t.len()).any(|i| go(&t[i..], rest)),
            Some((Tok::One, rest)) => !t.is_empty() && go(&t[1..], rest),
            Some((Tok::Lit(c), rest)) => {
                t.first()
                    .is_some_and(|x| x.to_lowercase().eq(c.to_lowercase()))
                    && go(&t[1..], rest)
            }
        }
    }
    go(&text.chars().collect::<Vec<_>>(), &toks)
}

/// A canonical object ID (`8-4-4-4-12` hexadecimal digits), optionally in braces, lowercased.
/// `None` when `text` is not one.
fn canonical_object_id(text: &str) -> Option<String> {
    let t = strip_py(text);
    let t = t
        .strip_prefix('{')
        .map_or(Some(t), |inner| inner.strip_suffix('}'))?;
    let groups: Vec<&str> = t.split('-').collect();
    let widths = [8usize, 4, 4, 4, 12];
    let ok = groups.len() == widths.len()
        && groups
            .iter()
            .zip(widths)
            .all(|(g, w)| g.len() == w && g.chars().all(|c| c.is_ascii_hexdigit()));
    ok.then(|| t.to_ascii_lowercase())
}

/// The property family: `Ok(rows)` (indices into `objects`, then `before`, for
/// [`APPLY_ADD`]) or `Err(refusal line)`. `groups` is the document group table.
pub fn select_property(
    command: u32,
    objects: &[ObjectFacts],
    before: &[&str],
    groups: &[&str],
    args: &[&str],
) -> Option<Result<Vec<usize>, String>> {
    let arg = |i: usize| args.get(i).copied().unwrap_or("");
    let matched: Vec<usize> = match command {
        SELECT_NAME => {
            let pattern = arg(0);
            if pattern.is_empty() {
                return Some(Err("SelName: no object name or pattern given".into()));
            }
            let p = lower_chars(pattern);
            let rows: Vec<usize> = (0..objects.len())
                .filter(|&i| objects[i].normal() && fnmatch(&lower_chars(&objects[i].name), &p))
                .collect();
            if rows.is_empty() {
                return Some(Err(format!(
                    "SelName: no visible, unlocked object matching {}",
                    crate::text::repr(pattern)
                )));
            }
            rows
        }
        SELECT_ID => {
            let typed = arg(0);
            if strip_py(typed).is_empty() {
                return Some(Err("SelID: no object ID given".into()));
            }
            let quoted = crate::text::repr(typed);
            let Some(id) = canonical_object_id(typed) else {
                return Some(Err(format!(
                    "SelID: {quoted} is not an object ID (expected 8-4-4-4-12 hexadecimal digits)"
                )));
            };
            let found: Vec<usize> = (0..objects.len())
                .filter(|&i| {
                    objects[i]
                        .fingerprint
                        .as_deref()
                        .and_then(canonical_object_id)
                        .is_some_and(|other| other == id)
                })
                .collect();
            if found.is_empty() {
                return Some(Err(format!("SelID: no object with ID {quoted}")));
            }
            let rows: Vec<usize> = found.into_iter().filter(|&i| objects[i].normal()).collect();
            if rows.is_empty() {
                return Some(Err(format!(
                    "SelID: the object with ID {quoted} is hidden or locked and cannot be selected"
                )));
            }
            rows
        }
        SELECT_GROUP => {
            let name = arg(0);
            if name.is_empty() {
                return Some(Err("SelGroup: no group name given".into()));
            }
            // MEASURED: SelGroup's named lookup is exact and case-sensitive.
            let found: Vec<u32> = (0..groups.len() as u32)
                .filter(|&g| groups[g as usize] == name)
                .collect();
            let quoted = crate::text::repr(name);
            let index = match found.as_slice() {
                [] => return Some(Err(format!("SelGroup: group {quoted} was not found"))),
                [one] => *one,
                many => {
                    return Some(Err(format!(
                        "SelGroup: group name {quoted} is ambiguous ({} matches)",
                        many.len()
                    )))
                }
            };
            let mut seen: Vec<&str> = Vec::new();
            let rows: Vec<usize> = (0..objects.len())
                .filter(|&i| {
                    let o = &objects[i];
                    o.normal() && o.groups.contains(&index) && !seen.contains(&o.name.as_str()) && {
                        seen.push(&o.name);
                        true
                    }
                })
                .collect();
            if rows.is_empty() {
                return Some(Err(format!(
                    "SelGroup: group {quoted} has no visible, unlocked members"
                )));
            }
            rows
        }
        SELECT_KEY | SELECT_VALUE | SELECT_KEY_VALUE => {
            let label = ["SelKey", "SelValue", "SelKeyValue"][(command - SELECT_KEY) as usize];
            let (key, value) = (arg(0), arg(1));
            if command == SELECT_KEY_VALUE && (key.is_empty() || value.is_empty()) {
                return Some(Err(format!("{label}: key and value are required")));
            }
            if command != SELECT_KEY_VALUE && key.is_empty() {
                return Some(Err(format!("{label}: a pattern is required")));
            }
            let rows: Vec<usize> = (0..objects.len())
                .filter(|&i| {
                    objects[i].normal()
                        && objects[i].user_text.iter().any(|(k, v)| match command {
                            SELECT_KEY => text_matches(k, key),
                            SELECT_VALUE => text_matches(v, key),
                            // the same row, ANDed -- never ORed across rows
                            _ => text_matches(k, key) && text_matches(v, value),
                        })
                })
                .collect();
            if rows.is_empty() {
                // MEASURED (research_preview_14 R6)
                return Some(Err("No objects added to selection.".into()));
            }
            rows
        }
        _ => return None,
    };
    // Keep the current selection first, then add matches not already in it
    // (case-insensitive; repeated matching names stay, as the host always did).
    let seen: Vec<String> = before.iter().map(|n| n.to_lowercase()).collect();
    let mut rows: Vec<usize> = (0..before.len()).map(|i| objects.len() + i).collect();
    rows.extend(
        matched
            .into_iter()
            .filter(|&i| !seen.contains(&objects[i].name.to_lowercase())),
    );
    Some(Ok(rows))
}

/// What a history/layer/duplicate/word command does: rows to apply (indices into
/// `objects`, then `before`, then `args`) with a mode and the report, a refusal
/// (`APPLY_NONE` + line), or nothing more to do (`APPLY_NONE`, no line: Select's Enter).
pub type Outcome = (Vec<usize>, u32, Option<String>);

/// SelLayer, SelLast, SelPrev, SelDup and Select's typed word.
pub fn select_more(
    command: u32,
    objects: &[ObjectFacts],
    before: &[&str],
    table: &[&str],
    args: &[&str],
) -> Option<Outcome> {
    let (n, b) = (objects.len(), before.len());
    let refuse = |line: &str| Some((Vec::new(), APPLY_NONE, Some(line.to_owned())));
    let plural =
        |count: usize, one: &str, many: &str| if count == 1 { one } else { many }.to_owned();
    Some(match command {
        SELECT_LAYER => {
            let mut raw = strip_py(args.first().copied().unwrap_or(""));
            if raw.chars().count() >= 2 && raw.starts_with('"') && raw.ends_with('"') {
                raw = &raw[1..raw.len() - 1]; // names with spaces are quoted
            }
            if raw.is_empty() {
                return refuse("SelLayer: no layer name given");
            }
            let pattern = lower_chars(raw);
            let matches: Vec<u32> = (0..table.len() as u32)
                .filter(|&i| fnmatch(&lower_chars(table[i as usize]), &pattern))
                .collect();
            let shown = |i: usize| if table[i].is_empty() { "?" } else { table[i] };
            if matches.is_empty() {
                let have: Vec<&str> = (0..table.len()).map(shown).collect();
                return refuse(&format!(
                    "SelLayer: no layer matching {} (the document has: {})",
                    crate::text::repr(raw),
                    have.join(", ")
                ));
            }
            // Every selectable named object on a matching layer. Correction (MEASURED,
            // help Lock: "You cannot select locked objects."; hidden: the recorded Hide
            // inference): the Python host also selected hidden and locked ones.
            let rows: Vec<usize> = (0..n)
                .filter(|&i| objects[i].selectable() && matches.contains(&objects[i].layer))
                .collect();
            let which: Vec<&str> = matches.iter().map(|&i| shown(i as usize)).collect();
            let line = format!(
                "SelLayer: {} {} selected on {}",
                rows.len(),
                plural(rows.len(), "object", "objects"),
                which.join(", ")
            );
            (rows, APPLY_DOCUMENT, Some(line))
        }
        SELECT_LAST | SELECT_PREVIOUS => {
            let history = args.get(1..).unwrap_or(&[]);
            if args.is_empty() || (command == SELECT_LAST && history.is_empty()) {
                return refuse(if command == SELECT_LAST {
                    "SelLast: nothing has been created this session to select (the 'last created objects' set is empty)"
                } else {
                    "SelPrev: there is no previous selection to re-select (a selection has never been made)"
                });
            }
            let deselect = args[0] == "1";
            let history_rows = (0..history.len()).map(|i| n + b + 1 + i);
            let (rows, prior): (Vec<usize>, &[&str]) = if deselect {
                (history_rows.collect(), &[])
            } else {
                let seen: Vec<String> = before.iter().map(|x| x.to_lowercase()).collect();
                let mut rows: Vec<usize> = (n..n + b).collect();
                rows.extend(
                    history_rows.filter(|&i| !seen.contains(&args[i - n - b].to_lowercase())),
                );
                (rows, before)
            };
            let names: Vec<usize> = (0..history.len()).map(|i| n + b + 1 + i).collect();
            let line = added_line(objects, prior, &pool(objects, before, args, &names));
            (
                rows,
                if deselect { APPLY_DOCUMENT } else { APPLY_ADD },
                Some(line),
            )
        }
        SELECT_DUPLICATES => {
            // first-seen fingerprint order; every member after the first is a duplicate
            let mut groups: Vec<(&str, Vec<usize>)> = Vec::new();
            for (i, o) in objects.iter().enumerate() {
                if o.flags & OBJECT_HIDDEN != 0 {
                    continue;
                }
                let Some(fp) = o.fingerprint.as_deref() else {
                    continue;
                };
                match groups.iter_mut().find(|(g, _)| *g == fp) {
                    Some((_, rows)) => rows.push(i),
                    None => groups.push((fp, vec![i])),
                }
            }
            // A locked object still makes its copies duplicates, but is never selected
            // itself (the same Lock correction; hidden objects were always skipped).
            let rows: Vec<usize> = groups
                .into_iter()
                .flat_map(|(_, rows)| rows.into_iter().skip(1))
                .filter(|&i| objects[i].flags & OBJECT_LOCKED == 0)
                .collect();
            let line = match rows.len() {
                0 => "No duplicates found. Nothing added to the selection.".to_owned(),
                k => format!(
                    "Found {k} {}. {k} {} added to selection.",
                    plural(k, "duplicate", "duplicates"),
                    plural(k, "object", "objects")
                ),
            };
            (rows, APPLY_DOCUMENT, Some(line))
        }
        SELECT_WORD => {
            let word = strip_py(args.first().copied().unwrap_or(""));
            if word.is_empty() {
                return Some((Vec::new(), APPLY_NONE, None)); // Enter ends the prompt
            }
            let candidates: Vec<usize> = match word.to_lowercase().as_str() {
                "all" => (0..n).filter(|&i| objects[i].normal()).collect(),
                "none" => return Some((Vec::new(), APPLY_DOCUMENT, None)),
                _ => {
                    let low = word.to_lowercase();
                    if !objects.iter().any(|o| o.name.to_lowercase() == low) {
                        return refuse(&format!("No object named {}", crate::text::repr(word)));
                    }
                    vec![n + b] // the word as typed
                }
            };
            let names = pool(objects, before, args, &candidates);
            let added: Vec<usize> = candidates
                .into_iter()
                .zip(&names)
                .filter(|(_, name)| !before.contains(name))
                .map(|(i, _)| i)
                .collect();
            let line = added_line(objects, &[], &pool(objects, before, args, &added));
            let mut rows: Vec<usize> = (n..n + b).collect();
            rows.extend(added);
            (rows, APPLY_DOCUMENT, Some(line))
        }
        _ => return None,
    })
}

/// Names for combined row indices (objects, then `before`, then `args`).
fn pool<'a>(
    objects: &'a [ObjectFacts],
    before: &[&'a str],
    args: &[&'a str],
    rows: &[usize],
) -> Vec<&'a str> {
    let (n, b) = (objects.len(), before.len());
    rows.iter()
        .map(|&i| match i {
            i if i < n => objects[i].name.as_str(),
            i if i < n + b => before[i - n],
            i => args[i - n - b],
        })
        .collect()
}

/// `_added_to_selection(ctx, names, prior)` over named-object facts.
fn added_line(objects: &[ObjectFacts], prior: &[&str], names: &[&str]) -> String {
    let prior: Vec<String> = prior.iter().map(|n| n.to_lowercase()).collect();
    let nouns: Vec<&str> = names
        .iter()
        .filter(|n| !prior.contains(&n.to_lowercase()))
        // `ctx.geom_by_name`: the first object with that name, case-insensitively
        .filter_map(|n| {
            let low = n.to_lowercase();
            objects.iter().find(|o| o.name.to_lowercase() == low)
        })
        .map(ObjectFacts::noun)
        .collect();
    match nouns.as_slice() {
        [] => "No objects added to selection.".to_owned(),
        [first, rest @ ..] if rest.iter().all(|n| n == first) => {
            let plural = match (nouns.len(), *first) {
                (1, noun) => noun.to_owned(),
                (_, "mesh") => "meshes".to_owned(),
                (_, noun) => format!("{noun}s"),
            };
            format!("{} {plural} added to selection.", nouns.len())
        }
        _ => format!("{} objects added to selection.", nouns.len()),
    }
}

/// Python `str.strip()`.
fn strip_py(text: &str) -> &str {
    crate::protocol::strip(text)
}

/// One host object row.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct SelectionObject {
    pub name: *const u8,
    pub name_len: usize,
    pub kind: u32,
    pub flags: u32,
    pub faces: u32,
    /// `Attributes.LayerIndex`.
    pub layer: u32,
    /// Group-table indices this object belongs to.
    pub groups: *const u32,
    pub group_count: usize,
    /// User text, flattened `key, value, key, value, ...`.
    pub user_text: *const crate::TextRef,
    pub user_text_count: usize,
    /// SelDup's geometry fingerprint; null means unreadable.
    pub fingerprint: *const u8,
    pub fingerprint_len: usize,
    /// SelVisible: unoccluded depth-buffer pixels in the active view.
    pub visible_pixels: u32,
    pub reserved: u32,
}

/// In: command, object rows, names (selection before), and for the report the
/// wanted rows and found names. Out: rows to select, apply mode, report text.
#[repr(C)]
pub struct SelectionRequest {
    pub version: u32,
    pub size: u32,
    pub command: u32,
    /// Out: `APPLY_*`.
    pub apply: u32,
    pub objects: *const SelectionObject,
    pub object_count: usize,
    pub before: *const crate::TextRef,
    pub before_count: usize,
    /// Report only: the rows `nc_selection_compute` returned.
    pub wanted: *const u32,
    pub wanted_count: usize,
    /// Report only: the names the host's apply found.
    pub found: *const crate::TextRef,
    pub found_count: usize,
    /// Compute out: rows to select (`count` is the required length on CAPACITY).
    pub rows: *mut u32,
    pub rows_capacity: usize,
    pub rows_len: usize,
    /// Report out: the line; `has_report` 0 when the command prints nothing.
    pub report: *mut u8,
    pub report_capacity: usize,
    pub report_len: usize,
    pub has_report: u32,
    pub reserved: u32,
    /// Property commands: the document group-table names, and the typed answers.
    pub groups: *const crate::TextRef,
    pub group_count: usize,
    pub arguments: *const crate::TextRef,
    pub argument_count: usize,
    pub object_size: usize,
}

const MAX_SELECTION_ITEMS: usize = 1 << 20;
const MAX_SELECTION_TEXT: usize = 16 * 1024 * 1024;
const MAX_OUTPUT_ROWS: usize = MAX_SELECTION_ITEMS * 3;
const MAX_OUTPUT_REPORT: usize = MAX_SELECTION_TEXT * 2;

#[derive(Clone, Copy)]
struct Span {
    start: usize,
    len: usize,
}

impl Span {
    fn of<T>(ptr: *const T, count: usize, max_count: usize) -> Result<Self, i32> {
        if count > max_count {
            return Err(MALFORMED);
        }
        if count == 0 {
            return Ok(Self { start: 0, len: 0 });
        }
        if ptr.is_null() {
            return Err(MALFORMED);
        }
        if !(ptr as usize).is_multiple_of(std::mem::align_of::<T>()) {
            return Err(MALFORMED);
        }
        let bytes = count
            .checked_mul(std::mem::size_of::<T>())
            .ok_or(MALFORMED)?;
        if bytes > isize::MAX as usize {
            return Err(MALFORMED);
        }
        let start = ptr as usize;
        if start.checked_add(bytes).is_none() {
            return Err(MALFORMED);
        }
        Ok(Self { start, len: bytes })
    }

    fn overlaps(self, other: Self) -> bool {
        if self.len == 0 || other.len == 0 {
            return false;
        }
        let a_end = self.start + self.len;
        let b_end = other.start + other.len;
        self.start < b_end && other.start < a_end
    }
}

fn check_disjoint(mut_spans: &[Span], input_spans: &[Span]) -> Result<(), i32> {
    for (i, &a) in mut_spans.iter().enumerate() {
        for &b in &mut_spans[i + 1..] {
            if a.overlaps(b) {
                return Err(MALFORMED);
            }
        }
        for &b in input_spans {
            if a.overlaps(b) {
                return Err(MALFORMED);
            }
        }
    }
    Ok(())
}

unsafe fn slice<'a, T>(
    ptr: *const T,
    len: usize,
    max_count: usize,
    spans: &mut Vec<Span>,
) -> Result<&'a [T], i32> {
    let span = Span::of(ptr, len, max_count)?;
    if len == 0 {
        return Ok(&[]);
    }
    spans.push(span);
    Ok(std::slice::from_raw_parts(ptr, len))
}

unsafe fn text<'a>(ptr: *const u8, len: usize, spans: &mut Vec<Span>) -> Result<&'a str, i32> {
    std::str::from_utf8(slice(ptr, len, MAX_SELECTION_TEXT, spans)?).map_err(|_| MALFORMED)
}

unsafe fn names<'a>(refs: &[crate::TextRef], spans: &mut Vec<Span>) -> Result<Vec<&'a str>, i32> {
    refs.iter().map(|r| text(r.text, r.len, spans)).collect()
}

unsafe fn objects(
    rows: &[SelectionObject],
    spans: &mut Vec<Span>,
) -> Result<Vec<ObjectFacts>, i32> {
    rows.iter()
        .map(|r| {
            if r.kind > OBJECT_MESH
                || (r.flags & !VALID_OBJECT_FLAGS) != 0
                || r.reserved != 0
                || r.user_text_count % 2 != 0
                || (r.fingerprint.is_null() && r.fingerprint_len != 0)
            {
                return Err(MALFORMED);
            }
            let user_refs = slice(r.user_text, r.user_text_count, MAX_SELECTION_ITEMS, spans)?;
            let user = names(user_refs, spans)?;
            let name = text(r.name, r.name_len, spans)?.to_owned();
            let fingerprint = if r.fingerprint.is_null() {
                None
            } else {
                Some(text(r.fingerprint, r.fingerprint_len, spans)?.to_owned())
            };
            let groups = slice(r.groups, r.group_count, MAX_SELECTION_ITEMS, spans)?.to_vec();
            Ok(ObjectFacts {
                name,
                kind: r.kind,
                flags: r.flags,
                faces: r.faces,
                layer: r.layer,
                fingerprint,
                visible_pixels: r.visible_pixels,
                groups,
                user_text: user
                    .chunks(2)
                    .map(|kv| (kv[0].to_owned(), kv[1].to_owned()))
                    .collect(),
            })
        })
        .collect()
}

unsafe fn validate_request<'a>(
    request: *mut SelectionRequest,
) -> Result<(&'a SelectionRequest, Span), i32> {
    let req_span = Span::of(request, 1, 1)?;
    let r = &*request;
    header_ok(r.version, r.size, std::mem::size_of::<SelectionRequest>())?;
    if r.reserved != 0 || r.object_size != std::mem::size_of::<SelectionObject>() {
        return Err(MALFORMED);
    }
    Ok((r, req_span))
}

fn guarded(f: impl FnOnce() -> Result<i32, i32>) -> i32 {
    catch_unwind(AssertUnwindSafe(|| f().unwrap_or_else(|status| status))).unwrap_or(crate::FAILED)
}

/// Rows to select for `command` (replacing the selection) and the apply mode.
///
/// # Safety
/// `request` must be null or a valid record whose spans are readable/writable and disjoint.
#[no_mangle]
pub unsafe extern "C" fn nc_selection_compute(request: *mut SelectionRequest) -> i32 {
    guarded(|| {
        let (r_ref, req_span) = validate_request(request)?;
        let rows_span = Span::of(r_ref.rows, r_ref.rows_capacity, MAX_OUTPUT_ROWS)?;
        let report_span = Span::of(r_ref.report, r_ref.report_capacity, MAX_OUTPUT_REPORT)?;
        let mut input_spans = Vec::new();
        let obj_slice = slice(
            r_ref.objects,
            r_ref.object_count,
            MAX_SELECTION_ITEMS,
            &mut input_spans,
        )?;
        let before_slice = slice(
            r_ref.before,
            r_ref.before_count,
            MAX_SELECTION_ITEMS,
            &mut input_spans,
        )?;
        let group_slice = slice(
            r_ref.groups,
            r_ref.group_count,
            MAX_SELECTION_ITEMS,
            &mut input_spans,
        )?;
        let arg_slice = slice(
            r_ref.arguments,
            r_ref.argument_count,
            MAX_SELECTION_ITEMS,
            &mut input_spans,
        )?;
        let objects = objects(obj_slice, &mut input_spans)?;
        let before = names(before_slice, &mut input_spans)?;
        let groups = names(group_slice, &mut input_spans)?;
        let args = names(arg_slice, &mut input_spans)?;
        check_disjoint(&[req_span, rows_span, report_span], &input_spans)?;

        let (rows, apply, refusal) = match select(r_ref.command, &objects, &before) {
            Some((rows, apply)) => (rows, apply, None),
            None => match select_property(r_ref.command, &objects, &before, &groups, &args) {
                Some(Ok(rows)) => (rows, APPLY_ADD, None),
                Some(Err(line)) => (Vec::new(), APPLY_NONE, Some(line)),
                None => select_more(r_ref.command, &objects, &before, &groups, &args)
                    .ok_or(MALFORMED)?,
            },
        };
        let report_bytes = refusal.as_deref().unwrap_or("").as_bytes();
        let rows_fit = rows.len() <= r_ref.rows_capacity;
        let report_fit = refusal.is_none() || report_bytes.len() <= r_ref.report_capacity;

        let r = &mut *request;
        if !rows_fit || !report_fit {
            r.rows_len = rows.len();
            if refusal.is_some() {
                r.report_len = report_bytes.len();
            }
            return Ok(CAPACITY);
        }
        for (i, &row) in rows.iter().enumerate() {
            std::ptr::write(r.rows.add(i), row as u32);
        }
        r.rows_len = rows.len();
        if refusal.is_some() {
            if !report_bytes.is_empty() {
                std::ptr::copy_nonoverlapping(report_bytes.as_ptr(), r.report, report_bytes.len());
            }
            r.report_len = report_bytes.len();
            r.has_report = 1;
        } else {
            r.report_len = 0;
            r.has_report = 0;
        }
        r.apply = apply;
        Ok(OK)
    })
}

/// The report line for what `command` added (`has_report` 0: prints nothing).
///
/// # Safety
/// As for `nc_selection_compute`.
#[no_mangle]
pub unsafe extern "C" fn nc_selection_report(request: *mut SelectionRequest) -> i32 {
    guarded(|| {
        let (r_ref, req_span) = validate_request(request)?;
        let report_span = Span::of(r_ref.report, r_ref.report_capacity, MAX_OUTPUT_REPORT)?;
        let mut input_spans = Vec::new();
        let obj_slice = slice(
            r_ref.objects,
            r_ref.object_count,
            MAX_SELECTION_ITEMS,
            &mut input_spans,
        )?;
        let before_slice = slice(
            r_ref.before,
            r_ref.before_count,
            MAX_SELECTION_ITEMS,
            &mut input_spans,
        )?;
        let found_slice = slice(
            r_ref.found,
            r_ref.found_count,
            MAX_SELECTION_ITEMS,
            &mut input_spans,
        )?;
        let wanted_slice = slice(
            r_ref.wanted,
            r_ref.wanted_count,
            MAX_SELECTION_ITEMS,
            &mut input_spans,
        )?;
        let objects = objects(obj_slice, &mut input_spans)?;
        let before = names(before_slice, &mut input_spans)?;
        let found = names(found_slice, &mut input_spans)?;
        let wanted: Vec<usize> = wanted_slice.iter().map(|&i| i as usize).collect();
        check_disjoint(&[req_span, report_span], &input_spans)?;

        if wanted.iter().any(|&i| i >= objects.len() + before.len())
            || !((SELECT_ALL..=SELECT_KEY_VALUE).contains(&r_ref.command)
                || r_ref.command == SELECT_ID
                || r_ref.command == SELECT_VISIBLE)
        // later ids report from compute
        {
            return Err(MALFORMED);
        }
        let line = report(r_ref.command, &objects, &before, &wanted, &found);
        let bytes = line.as_deref().unwrap_or("").as_bytes();
        let r = &mut *request;
        r.report_len = bytes.len();
        if bytes.len() > r.report_capacity {
            return Ok(CAPACITY);
        }
        if !bytes.is_empty() {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), r.report, bytes.len());
        }
        r.has_report = u32::from(line.is_some());
        Ok(OK)
    })
}
