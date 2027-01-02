//! Authored UI DATA and menu expansion. No geometry, font, or viewport ownership.
//! Typed trees retain Python tuple keys, frozensets and dictionary insertion order.
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;

const DATA: &str = include_str!("content_data/content.json");
const MAX_BYTES: usize = 8 * 1024 * 1024;
const MAX_NODES: usize = 100_000;
const MAX_DEPTH: usize = 48;
type Result<T> = std::result::Result<T, u32>;

fn sequence<'a>(v: &'a Value, tag: &str) -> Result<&'a Vec<Value>> {
    if v.get("t").and_then(Value::as_str) != Some(tag) {
        return Err(2);
    }
    v.get("v").and_then(Value::as_array).ok_or(2)
}
fn tuple(v: &Value) -> Result<&Vec<Value>> {
    sequence(v, "tuple")
}
fn iterable(v: &Value) -> Result<&Vec<Value>> {
    // Host overrides historically accept both list and tuple iterables.
    match v.get("t").and_then(Value::as_str) {
        Some("list") => sequence(v, "list"),
        _ => tuple(v),
    }
}
fn pairs(v: &Value) -> Result<&Vec<Value>> {
    sequence(v, "dict")
}
fn text(v: &Value) -> Result<&str> {
    v.as_str().ok_or(2)
}
fn field<'a>(v: &'a Value, key: &str) -> Result<&'a Value> {
    pairs(v)?
        .iter()
        .find_map(|p| {
            let p = p.as_array()?;
            (p.first()?.as_str()? == key).then(|| &p[1])
        })
        .ok_or(2)
}
fn optional_text<'a>(v: &'a Value, key: &str) -> Result<Option<&'a str>> {
    match field(v, key) {
        Ok(Value::Null) | Err(_) => Ok(None),
        Ok(v) => Ok(Some(text(v)?)),
    }
}
fn tagged(tag: &str, rows: Vec<Value>) -> Value {
    json!({"t":tag,"v":rows})
}
fn tup(rows: Vec<Value>) -> Value {
    tagged("tuple", rows)
}
fn dictionary(rows: Vec<(Value, Value)>) -> Value {
    tagged(
        "dict",
        rows.into_iter().map(|(k, v)| json!([k, v])).collect(),
    )
}
fn validate_tree(v: &Value, depth: usize, nodes: &mut usize) -> Result<()> {
    *nodes += 1;
    if depth > MAX_DEPTH || *nodes > MAX_NODES {
        return Err(3);
    }
    match v {
        Value::Null | Value::Bool(_) | Value::Number(_) => Ok(()),
        Value::String(s) if s.len() <= 65536 => Ok(()),
        Value::Object(o) if o.len() == 2 => {
            let tag = v.get("t").and_then(Value::as_str).ok_or(2u32)?;
            let rows = v.get("v").and_then(Value::as_array).ok_or(2u32)?;
            if !matches!(tag, "dict" | "tuple" | "list" | "frozenset" | "set") {
                return Err(2);
            }
            let mut keys = BTreeSet::new();
            for row in rows {
                if tag == "dict" {
                    let pair = row.as_array().filter(|a| a.len() == 2).ok_or(2u32)?;
                    if !hashable(&pair[0]) || !keys.insert(pair[0].to_string()) {
                        return Err(2);
                    }
                    validate_tree(&pair[0], depth + 1, nodes)?;
                    validate_tree(&pair[1], depth + 1, nodes)?;
                } else {
                    if matches!(tag, "frozenset" | "set")
                        && (!hashable(row) || !keys.insert(row.to_string()))
                    {
                        return Err(2);
                    }
                    validate_tree(row, depth + 1, nodes)?;
                }
            }
            Ok(())
        }
        _ => Err(2),
    }
}
fn hashable(v: &Value) -> bool {
    match v {
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => true,
        _ => {
            tuple(v).is_ok_and(|a| a.iter().all(hashable))
                || sequence(v, "frozenset").is_ok_and(|a| a.iter().all(hashable))
        }
    }
}
struct Content {
    resources: BTreeMap<String, Value>,
    folds: BTreeMap<char, String>,
    whitespace: BTreeSet<char>,
}
impl Content {
    fn load(data: &str) -> Result<Self> {
        if data.len() > MAX_BYTES {
            return Err(3);
        }
        let root: Value = serde_json::from_str(data).map_err(|_| 2u32)?;
        if root["schema"] != 1 || root["unicode_version"] != "15.1.0" {
            return Err(2);
        }
        let resources = root["resources"].as_object().ok_or(2u32)?;
        if resources.len() != 4 {
            return Err(2);
        }
        for name in [
            "toolbar_data",
            "toolbar_macro_data",
            "menubar_resource_data",
            "flyout_icon_data",
        ] {
            validate_tree(resources.get(name).ok_or(2u32)?, 0, &mut 0)?;
        }
        let mut folds = BTreeMap::new();
        for row in root["casefold"].as_array().ok_or(2u32)? {
            let pair = row.as_array().filter(|p| p.len() == 2).ok_or(2u32)?;
            let chars: Vec<_> = text(&pair[0])?.chars().collect();
            if chars.len() != 1
                || text(&pair[1])?.len() > 16
                || folds.insert(chars[0], text(&pair[1])?.to_owned()).is_some()
            {
                return Err(2);
            }
        }
        if folds.len() != 1530 {
            return Err(2);
        }
        let mut whitespace = BTreeSet::new();
        for v in root["whitespace"].as_array().ok_or(2u32)? {
            let chars: Vec<_> = text(v)?.chars().collect();
            if chars.len() != 1 || !whitespace.insert(chars[0]) {
                return Err(2);
            }
        }
        if whitespace.len() != 29 {
            return Err(2);
        }
        let owner = Self {
            resources: resources
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
            folds,
            whitespace,
        };
        owner.validate_resources()?;
        Ok(owner)
    }
    fn resource(&self, name: &str) -> Result<&Value> {
        self.resources.get(name).ok_or(2)
    }
    fn menu(&self, key: &str) -> Result<&Value> {
        field(self.resource("menubar_resource_data")?, key)
    }
    fn fold(&self, s: &str) -> String {
        let mut result = String::new();
        for c in s.chars() {
            if let Some(f) = self.folds.get(&c) {
                result.push_str(f);
            } else {
                result.push(c);
            }
        }
        result
    }
    fn strip<'a>(&self, s: &'a str) -> &'a str {
        s.trim_matches(|c| self.whitespace.contains(&c))
    }
    fn validate_resources(&self) -> Result<()> {
        let toolbar = self.resource("toolbar_data")?;
        if pairs(toolbar)?.len() != 10
            || pairs(self.resource("toolbar_macro_data")?)?.len() != 1
            || pairs(self.resource("flyout_icon_data")?)?.len() != 4
            || pairs(self.resource("menubar_resource_data")?)?.len() != 6
        {
            return Err(2);
        }
        text(field(toolbar, "CONTAINER")?)?;
        let suffix = text(field(toolbar, "TODO_SUFFIX")?)?;
        if suffix != " (Not implemented)" || text(self.menu("TODO_SUFFIX")?)? != suffix {
            return Err(2);
        }
        let mut icon_names = BTreeSet::new();
        for tab in tuple(field(toolbar, "TABS")?)? {
            text(field(tab, "name")?)?;
            validate_buttons(field(tab, "buttons")?, &mut icon_names)?;
        }
        text(field(field(toolbar, "SIDEBAR")?, "name")?)?;
        validate_buttons(
            field(field(toolbar, "SIDEBAR")?, "buttons")?,
            &mut icon_names,
        )?;
        for pair in pairs(field(toolbar, "FLYOUTS")?)? {
            text(&pair[0])?;
            validate_buttons(&pair[1], &mut icon_names)?;
        }
        if string_set(field(toolbar, "TOOLBAR_ICON_NAMES")?)? != icon_names {
            return Err(2);
        }
        let panel = string_set(field(toolbar, "PANEL_ICON_NAMES")?)?;
        let flyout = self.resource("flyout_icon_data")?;
        let fly_icons = string_set(field(flyout, "ICON_NAMES")?)?;
        let mut all = icon_names;
        all.extend(panel);
        all.extend(fly_icons.clone());
        if string_set(field(toolbar, "ICON_NAMES")?)? != all {
            return Err(2);
        }
        let sources = field(toolbar, "ICON_SOURCES")?;
        for pair in pairs(sources)? {
            text(&pair[0])?;
            if !pair[1].is_null() {
                text(&pair[1])?;
            }
        }
        for pair in pairs(field(flyout, "ICON_SOURCES")?)? {
            if field(sources, text(&pair[0])?)? != &pair[1] {
                return Err(2);
            }
        }
        if pairs(field(flyout, "ICON_SOURCES")?)?
            .iter()
            .map(|p| text(&p[0]).map(str::to_owned))
            .collect::<Result<BTreeSet<_>>>()?
            != fly_icons
        {
            return Err(2);
        }
        for pair in pairs(field(flyout, "FLYOUT_SOURCES")?)? {
            let key = tuple(&pair[0])?;
            if key.len() != 2 {
                return Err(2);
            }
            text(&key[0])?;
            text(&key[1])?;
            let runtime = format!("narwhal-{}", text(&pair[1])?.replace('+', "plus"));
            if field(field(flyout, "ICON_SOURCES")?, &runtime)? != &pair[1] {
                return Err(2);
            }
        }
        for pair in pairs(field(flyout, "ICON_BADGES")?)? {
            text(&pair[0])?;
            if !pair[1].is_u64() {
                return Err(2);
            }
        }
        for pair in pairs(field(self.resource("toolbar_macro_data")?, "MACROS")?)? {
            if tuple(&pair[0])?.len() != 3 || tuple(&pair[1])?.len() != 2 {
                return Err(2);
            }
            for v in tuple(&pair[0])?.iter().chain(tuple(&pair[1])?) {
                if !v.is_null() {
                    text(v)?;
                }
            }
        }
        for v in tuple(field(toolbar, "MISSING_ARTWORK")?)? {
            text(v)?;
        }
        for v in sequence(self.menu("SPECIAL_COMMANDS")?, "frozenset")? {
            text(v)?;
        }
        for pair in tuple(self.menu("_CORE_MENUS")?)? {
            let pair = tuple(pair)?;
            if pair.len() != 2 {
                return Err(2);
            }
            text(&pair[0])?;
            walk(&pair[1], &mut BTreeSet::new())?;
        }
        for pair in pairs(self.menu("_SERVICE_GROUPS")?)? {
            text(&pair[0])?;
            walk(&pair[1], &mut BTreeSet::new())?;
        }
        for key in ["_TAB_MENU_GROUPS", "_STANDARD_COMMAND_GROUPS"] {
            for pair in pairs(self.menu(key)?)? {
                text(&pair[0])?;
                let group = tuple(&pair[1])?;
                if group.len() != 2 {
                    return Err(2);
                }
                text(&group[0])?;
                text(&group[1])?;
            }
        }
        Ok(())
    }
    fn groups(&self, registered: &BTreeSet<String>, tabs: &Value) -> Result<Value> {
        let mut used = BTreeSet::new();
        for pair in tuple(self.menu("_CORE_MENUS")?)? {
            walk(&tuple(pair)?[1], &mut used)?;
        }
        for pair in pairs(self.menu("_SERVICE_GROUPS")?)? {
            walk(&pair[1], &mut used)?;
        }
        let mut grouped: Vec<(Value, Value)> = Vec::new();
        let mut labels: BTreeMap<(String, String), BTreeSet<String>> = BTreeMap::new();
        for tab in iterable(tabs)? {
            let tab_name = text(field(tab, "name")?)?;
            for record in iterable(field(tab, "buttons")?)? {
                let Some(command) = optional_text(record, "command")?.filter(|s| !s.is_empty())
                else {
                    continue;
                };
                if used.contains(command) {
                    continue;
                }
                let group = if tab_name == "Standard" {
                    field(self.menu("_STANDARD_COMMAND_GROUPS")?, command)
                } else {
                    field(self.menu("_TAB_MENU_GROUPS")?, tab_name)
                };
                let Ok(group) = group else {
                    continue;
                };
                let group = tuple(group)?;
                let target = text(&group[0])?;
                let name = text(&group[1])?;
                let tooltip = optional_text(record, "tooltip")?.unwrap_or("");
                let button_text = optional_text(record, "text")?.unwrap_or("");
                let label = if !tooltip.is_empty() {
                    tooltip
                } else if !button_text.is_empty() {
                    button_text
                } else {
                    command
                };
                let mut label = self.strip(label).to_owned();
                if label.is_empty() {
                    continue;
                }
                let seen = labels
                    .entry((target.to_owned(), name.to_owned()))
                    .or_default();
                if seen.contains(&self.fold(&label)) {
                    let alternate = self.strip(if button_text.is_empty() {
                        command
                    } else {
                        button_text
                    });
                    label = if seen.contains(&self.fold(alternate)) {
                        format!("{label} [{command}]")
                    } else {
                        alternate.to_owned()
                    };
                }
                seen.insert(self.fold(&label));
                if !registered.contains(command) {
                    label.push_str(text(self.menu("TODO_SUFFIX")?)?);
                }
                let row = tup(vec![json!("item"), json!(label), json!(""), json!(command)]);
                let key = tup(vec![json!(target), json!(name)]);
                if let Some((_, rows)) = grouped.iter_mut().find(|(k, _)| k == &key) {
                    rows.get_mut("v")
                        .and_then(Value::as_array_mut)
                        .ok_or(2u32)?
                        .push(row);
                } else {
                    grouped.push((key, tagged("list", vec![row])));
                }
                used.insert(command.to_owned());
            }
        }
        Ok(dictionary(grouped))
    }
    fn expanded(&self, registered: &BTreeSet<String>, tabs: &Value) -> Result<Value> {
        let groups = self.groups(registered, tabs)?;
        let mut expanded = Vec::new();
        for pair in tuple(self.menu("_CORE_MENUS")?)? {
            let pair = tuple(pair)?;
            let menu = text(&pair[0])?;
            let mut rows = tuple(&pair[1])?.clone();
            if menu == "Solid" && registered.contains("truncatedpyramid") {
                for row in &mut rows {
                    if let Ok(items) = tuple(row) {
                        if items.len() == 5 && items[0] == "popup" && items[1] == "Primitives" {
                            if let Ok(mut children) = tuple(&items[3]).cloned() {
                                let already = children.iter().any(|c| {
                                    tuple(c).ok().and_then(|t| t.get(3)).and_then(Value::as_str)
                                        == Some("truncatedpyramid")
                                });
                                if !already {
                                    children.push(tup(vec![
                                        json!("item"),
                                        json!("Truncated Pyramid"),
                                        json!(""),
                                        json!("truncatedpyramid"),
                                    ]));
                                    *row = tup(vec![
                                        items[0].clone(),
                                        items[1].clone(),
                                        items[2].clone(),
                                        tup(children),
                                        items[4].clone(),
                                    ]);
                                }
                            }
                        }
                    }
                }
            }
            // Frozen rows carry the unavailable suffix from when their command was not
            // built (IncrementalSave #535, Import/Export/Insert/Purge, ...). Drop it from
            // every row, nested too, whose command is registered now, so a row's label
            // always matches whether the host runs it; an unbuilt command keeps saying so.
            let suffix = text(self.menu("TODO_SUFFIX")?)?;
            for row in &mut rows {
                strip_registered_suffix(row, registered, suffix);
            }
            if menu == "Mesh" && registered.contains("repairmesh") {
                // The frozen row stands for the whole mesh editing group ("Edit, Repair,
                // Reduce, and Boolean Meshes"), not for the command it would run. Mesh Edit
                // has a row of its own for RepairMesh.
                rows.retain(|r| {
                    !tuple(r).is_ok_and(|p| {
                        p.len() == 4 && p[0] == "item" && p[3].as_str() == Some("repairmesh")
                    })
                });
            }
            if menu == "Transform" && registered.contains("arraylinear") {
                // The frozen "Linear Array" row runs the rectangular Array (as the toolbar's
                // "Rectangular array" button does). Once ArrayLinear is built, name that row
                // for what it runs and give "Linear Array" to the command it describes.
                for row in &mut rows {
                    let Ok(items) = tuple(row).cloned() else {
                        continue;
                    };
                    if items.len() != 5 || items[0] != "popup" || items[1] != "Mirror and Array" {
                        continue;
                    }
                    let mut children = Vec::new();
                    for child in tuple(&items[3])? {
                        let c = tuple(child)?;
                        if c.len() == 4 && c[0] == "item" && c[3] == "array" {
                            children.push(tup(vec![
                                c[0].clone(),
                                json!("Rectangular Array"),
                                c[2].clone(),
                                c[3].clone(),
                            ]));
                            children.push(tup(vec![
                                json!("item"),
                                json!("Linear Array"),
                                json!(""),
                                json!("arraylinear"),
                            ]));
                        } else {
                            children.push(child.clone());
                        }
                    }
                    let mut items = items;
                    items[3] = tup(children);
                    *row = tup(items);
                }
            }
            if menu == "Edit" && registered.contains("selbadobjects") {
                for row in &mut rows {
                    let is_select = row
                        .get("v")
                        .and_then(Value::as_array)
                        .is_some_and(|a| a.len() == 5 && a[0] == "popup" && a[1] == "Select");
                    if is_select {
                        if let Some(children) = row
                            .get_mut("v")
                            .and_then(Value::as_array_mut)
                            .and_then(|a| a.get_mut(3))
                            .and_then(|c| c.get_mut("v"))
                            .and_then(Value::as_array_mut)
                        {
                            let already = children.iter().any(|c| {
                                tuple(c).ok().and_then(|t| t.get(3)).and_then(Value::as_str)
                                    == Some("selbadobjects")
                            });
                            if !already {
                                children.push(tup(vec![
                                    json!("item"),
                                    json!("Select Bad Objects"),
                                    json!(""),
                                    json!("selbadobjects"),
                                ]));
                            }
                        }
                        break;
                    }
                }
            }
            if menu == "Transform" && registered.contains("distribute") {
                rows.push(tup(vec![
                    json!("item"),
                    json!("Distribute"),
                    json!(""),
                    json!("distribute"),
                ]));
            }
            // #352: the row follows "Curve Through Point Objects" once registered.
            if registered.contains("linethroughpt") {
                insert_after_command(
                    &mut rows,
                    "curvethroughpt",
                    tup(vec![
                        json!("item"),
                        json!("Line Through Point Objects"),
                        json!(""),
                        json!("linethroughpt"),
                    ]),
                );
            }
            if menu == "Surface" && registered.contains("planethroughpt") {
                rows.push(tup(vec![
                    json!("item"),
                    json!("Plane Through Points"),
                    json!(""),
                    json!("planethroughpt"),
                ]));
            }
            if menu == "Surface" && registered.contains("extrudecrvtopoint") {
                for row in &mut rows {
                    let is_create_from_curves =
                        row.get("v").and_then(Value::as_array).is_some_and(|a| {
                            a.len() == 5
                                && a[0] == "popup"
                                && a[1] == "Create Directly or from Curves"
                        });
                    if is_create_from_curves {
                        if let Some(children) = row
                            .get_mut("v")
                            .and_then(Value::as_array_mut)
                            .and_then(|a| a.get_mut(3))
                            .and_then(|c| c.get_mut("v"))
                            .and_then(Value::as_array_mut)
                        {
                            children.push(tup(vec![
                                json!("item"),
                                json!("Extrude Curve to Point"),
                                json!(""),
                                json!("extrudecrvtopoint"),
                            ]));
                        }
                        break;
                    }
                }
            }
            // #1216, #1375, #1218, #1382: the native solid commands join Solid > Create and Edit
            // once registered, so an unbuilt command never shows as runnable.
            if menu == "Solid" {
                let wanted: Vec<Value> = [
                    ("extrudesrftopoint", "Extrude Surface to Point"),
                    ("extrudesrfalongcrv", "Extrude Surface Along Curve"),
                    ("slab", "Slab"),
                    ("wirecut", "Wire Cut"),
                ]
                .iter()
                .filter(|(key, _)| registered.contains(*key))
                .map(|(key, label)| tup(vec![json!("item"), json!(label), json!(""), json!(key)]))
                .collect();
                append_to_popup(&mut rows, "Create and Edit", wanted);
            }
            // Native layer commands join the Tools > Layers popup once registered, so an
            // unbuilt command never shows as runnable.
            if menu == "Tools" {
                let wanted: Vec<Value> = LAYER_COMMAND_ROWS
                    .iter()
                    .filter(|(key, _)| registered.contains(*key))
                    .map(|(key, label)| {
                        tup(vec![json!("item"), json!(label), json!(""), json!(key)])
                    })
                    .collect();
                append_to_popup(&mut rows, "Layers", wanted);
            }
            // Native host commands join their menu once registered, so every command the
            // host runs is reachable from the menubar and an unbuilt one never shows.
            add_native_rows(&mut rows, menu, registered);
            let mut additions = match field(self.menu("_SERVICE_GROUPS")?, menu) {
                Ok(v) => tuple(v)?.clone(),
                Err(_) => Vec::new(),
            };
            for pair in pairs(&groups)? {
                let key = tuple(&pair[0])?;
                if text(&key[0])? == menu {
                    additions.push(tup(vec![
                        json!("popup"),
                        key[1].clone(),
                        json!(""),
                        tup(sequence(&pair[1], "list")?.clone()),
                        Value::Null,
                    ]));
                }
            }
            if !additions.is_empty() {
                rows.push(tup(vec![json!("sep"), json!(""), json!(""), Value::Null]));
                rows.extend(additions);
            }
            expanded.push(tup(vec![json!(menu), tup(rows)]));
        }
        Ok(tup(expanded))
    }
}
/// (menu, popup or "" for the menu itself, command key, label): the native host
/// commands' menubar rows, added once the key is registered. A missing popup is created
/// at the end of its menu.
#[rustfmt::skip]
const NATIVE_MENU_ROWS: &[(&str, &str, &str, &str)] = &[
    ("File", "", "igesexport", "Export IGES..."),
    ("File", "", "saveastemplate", "Save as Template..."),
    ("Dimension", "", "setcurrentannotationstyle", "Set Current Annotation Style"),
    ("Edit", "", "repeat", "Repeat Last Command"),
    ("Edit", "", "setlinetype", "Set Linetype"),
    ("Edit", "Object Data", "setobjectdisplaymode", "Object Display Mode"),
    ("Edit", "Select", "seldupall", "Select All Duplicates"),
    ("Edit", "Select", "selectionfilter", "Selection Filter"),
    ("Edit", "Select", "selleader", "Select Leaders"),
    ("Edit", "Select", "seldimlinear", "Select Linear Dimensions"),
    ("Edit", "Select", "seldimangular", "Select Angular Dimensions"),
    ("Edit", "Select", "seldimradial", "Select Radial Dimensions"),
    ("Edit", "Select", "seldimordinate", "Select Ordinate Dimensions"),
    ("Edit", "Select", "seldimcentermark", "Select Centermarks"),
    ("Edit", "Select", "sellinetype", "Select Objects by Linetype"),
    ("Edit", "Select", "selannotationstyle", "Select by Annotation Style"),
    ("Edit", "Select", "selcircle", "Select Circles"),
    ("Edit", "Select", "selarc", "Select Arcs"),
    ("Edit", "Select", "selnonplanarcrv", "Select Non-Planar Curves"),
    ("Edit", "Select", "selellipse", "Select Ellipses"),
    ("Edit", "Select", "selperiodic", "Select Periodic Curves and Surfaces"),
    ("Edit", "Select", "selrational", "Select Rational Curves and Surfaces"),
    ("Edit", "Select", "selsinglespan", "Select Single-Span Curves"),
    ("Edit", "Select", "seldegree", "Select by Degree"),
    ("Edit", "Select", "selsolid", "Select Solids"),
    ("Edit", "Select", "selannotation", "Select Annotations"),
    ("Edit", "Select", "selnonplanarsrf", "Select Non-Planar Surfaces"),
    ("Edit", "Select", "selkinked", "Select Kinked Curves"),
    ("Edit", "Select", "selsubd", "Select SubDs"),
    ("Edit", "Select", "selopensubd", "Select Open SubDs"),
    ("Edit", "Select", "selclosedsubd", "Select Closed SubDs"),
    (
        "Edit",
        "Select",
        "selselfintersectingcrv",
        "Select Self-Intersecting Curves",
    ),
    (
        "Edit",
        "Select",
        "selnakedmeshedgept",
        "Select Naked Mesh Edge Points",
    ),
    ("Edit", "Select", "selmeshedges", "Select Mesh Edges"),
    ("Edit", "Select", "seledgeloop", "Select Edge Loop"),
    (
        "Edit",
        "Select",
        "selconnectedmeshfaces",
        "Select Connected Mesh Faces",
    ),
    ("Edit", "Select", "selmeshfacesbyarea", "Select Mesh Faces by Area"),
    (
        "Edit",
        "Select",
        "selmeshfacesbyaspectratio",
        "Select Mesh Faces by Aspect Ratio",
    ),
    (
        "Edit",
        "Select",
        "selmeshfacesbydraftangle",
        "Select Mesh Faces by Draft Angle",
    ),
    (
        "Edit",
        "Select",
        "selmeshfacesbyedgelength",
        "Select Mesh Faces by Edge Length",
    ),
    ("Edit", "Select", "selmeshpart", "Select Mesh Part"),
    ("Edit", "Select", "selcontrolpointregion", "Select Control Point Region"),
    ("Edit", "Select", "selopenmesh", "Select Open Meshes"),
    ("Edit", "Select", "selclosedmesh", "Select Closed Meshes"),
    ("Edit", "Select", "selrectangular", "Select with Rectangle"),
    ("Edit", "Select", "selcircular", "Select with Circle"),
    ("Edit", "Select", "selfence", "Select with Fence"),
    ("Edit", "Select", "lasso", "Select with Lasso"),
    ("Edit", "Select", "selbrush", "Select with Brush"),
    ("Drafting", "", "textmask", "Text Mask"),
    ("Dimension", "", "hatchscale", "Hatch Scale"),
    ("Dimension", "", "hatchbase", "Hatch Base Point"),
    ("Edit", "Blocks", "block", "Create Block Definition"),
    ("Edit", "Blocks", "explodeblock", "Explode Block"),
    // #2012-#2017. Reference help: Edit > Blocks > Reset Block Scale; OURS the others.
    ("Edit", "Blocks", "blockresetscale", "Reset Block Scale"),
    ("Edit", "Blocks", "replaceblock", "Replace Block"),
    ("Edit", "Blocks", "createuniqueblock", "Create Unique Block"),
    ("Edit", "Blocks", "selblockinstance", "Select Block Instances"),
    ("Edit", "Blocks", "selblockinstancenamed", "Select Block Instances by Name"),
    ("Edit", "Blocks", "selmirroredblocks", "Select Mirrored Blocks"),
    ("Dimension", "", "dimvolume", "Volume Dimension"),
    ("Drafting", "", "balloon", "Balloon"),
    ("View", "Camera and Viewports", "flatshade", "Flat Shade"),
    ("View", "Camera and Viewports", "fullscreen", "Fullscreen"),
    ("View", "Camera and Viewports", "shadeselected", "Shade Selected Objects Only"),
    ("View", "Camera and Viewports", "gradientview", "Gradient Background"),
    ("View", "Camera and Viewports", "walkabout", "Walk About"),
    ("View", "Camera and Viewports", "showzbuffer", "Show Z-Buffer"),
    ("Edit", "Select", "selboundary", "Select with Boundary Curve"),
    ("Dimension", "", "convertdots", "Convert Dots"),
    ("Drafting", "", "matchannotation", "Match Annotation"),
    ("Edit", "Select", "selptcloud", "Select Point Clouds"),
    ("Drafting", "", "importannotationstyles", "Import Annotation Styles..."),
    ("Drafting", "", "layouts", "Layouts"),
    ("Edit", "Visibility and Access", "unisolatelock", "Unisolate Lock"),
    ("Edit", "Draw Order", "bringtofront", "Bring to Front"),
    ("Edit", "Draw Order", "sendtoback", "Send to Back"),
    ("Edit", "Draw Order", "bringforward", "Bring Forward"),
    ("Edit", "Draw Order", "sendbackward", "Send Backward"),
    ("Edit", "Draw Order", "cleardraworder", "Clear Draw Order"),
    ("View", "Construction Plane and Grid", "synchronizecplanes", "Synchronize CPlanes"),
    ("View", "Construction Plane and Grid", "autoaligncplane", "Auto-align CPlane"),
    ("View", "Construction Plane and Grid", "copycplanetoall", "Copy CPlane to All"),
    ("View", "Construction Plane and Grid", "mplane", "Mobile CPlane"),
    ("View", "Camera and Viewports", "isometric", "Isometric View"),
    ("View", "Camera and Viewports", "linetypedisplay", "Linetype Display"),
    ("View", "Camera and Viewports", "printdisplay", "Print Display"),
    ("View", "Camera and Viewports", "zoomwindow", "Zoom Window"),
    ("View", "Camera and Viewports", "tiltview", "Tilt View"),
    ("View", "Construction Plane and Grid", "addguide", "Add Guide"),
    ("View", "Construction Plane and Grid", "removeguide", "Remove Guide"),
    ("View", "Camera and Viewports", "zoomtarget", "Zoom Target"),
    ("View", "Camera and Viewports", "rotatecamera", "Rotate Camera"),
    ("View", "Camera and Viewports", "perspectiveangle", "Perspective Angle"),
    ("View", "Camera and Viewports", "cameralens", "Camera Lens Length"),
    ("View", "Camera and Viewports", "redoview", "Redo View Change"),
    ("View", "Camera and Viewports", "swapview", "Swap Views"),
    ("View", "Camera and Viewports", "setactiveviewport", "Set Active Viewport"),
    ("View", "Camera and Viewports", "nextviewport", "Next Viewport"),
    ("View", "Camera and Viewports", "setmaximizedviewport", "Set Maximized Viewport"),
    ("View", "Camera and Viewports", "oneview", "One View"),
    ("View", "Camera and Viewports", "viewcapturetoclipboard", "Capture View to Clipboard"),
    ("View", "Camera and Viewports", "viewcapturetofile", "Capture View to File"),
    ("View", "Camera and Viewports", "refreshshade", "Refresh Shading"),
    ("View", "Camera and Viewports", "clearallmeshes", "Clear All Display Meshes"),
    ("Curve", "Points and Basic Curves", "closestpt", "Closest Point"),
    ("Curve", "Points and Basic Curves", "pointsfromuv", "Points from UV"),
    ("Curve", "Points and Basic Curves", "drapept", "Drape Point Grid"),
    ("Curve", "Points and Basic Curves", "pointcloud", "Point Cloud"),
    ("Curve", "Points and Basic Curves", "reducepointcloud", "Reduce Point Cloud"),
    ("Curve", "Points and Basic Curves", "revcloud", "Revision Cloud"),
    ("Curve", "Points and Basic Curves", "pointgrid", "Point Grid"),
    ("Curve", "Points and Basic Curves", "polylineonmesh", "Polyline on Mesh"),
    ("Curve", "Derive and Extract", "interpcrvonsrf", "Interpolate on Surface"),
    ("Curve", "Derive and Extract", "shortpath", "Shortest Path on Surface"),
    ("Curve", "Derive and Extract", "contour", "Contour"),
    ("Curve", "Derive and Extract", "pointcloudcontour", "Contour Through Points"),
    ("Curve", "Derive and Extract", "section", "Section"),
    ("Curve", "Derive and Extract", "csec", "Cross-Section Curves"),
    ("Curve", "Derive and Extract", "silhouette", "Silhouette"),
    ("Curve", "Derive and Extract", "make2d", "Make 2D Drawing"),
    ("Curve", "Derive and Extract", "pull", "Pull"),
    ("Curve", "Derive and Extract", "dupfaceborder", "Duplicate Face Border"),
    ("Curve", "Derive and Extract", "dupmeshedge", "Duplicate Mesh Edge"),
    ("Curve", "Derive and Extract", "createuvcrv", "Create UV Curves"),
    ("Curve", "Derive and Extract", "bounce", "Bounce Path"),
    ("Curve", "Derive and Extract", "applycrv", "Apply Curves to Surface"),
    ("Curve", "Derive and Extract", "meshoutline", "Mesh Outline"),
    ("Curve", "Derive and Extract", "extractlinetypesegments", "Extract Linetype Segments"),
    ("Curve", "Modify", "extendcrvonsrf", "Extend on Surface"),
    ("Curve", "Modify", "fixedlengthcrvedit", "Fixed Length Curve Edit"),
    ("Curve", "Modify", "fitcurvetosurface", "Fit to Surface"),
    ("Curve", "Modify", "hbar", "Handlebar Editor"),
    ("Curve", "Modify", "insertkink", "Insert Kink"),
    ("Curve", "Modify", "inserteditpoint", "Insert Edit Point"),
    ("Curve", "Modify", "insertcontrolpoint", "Insert Control Point"),
    ("Curve", "Modify", "removecontrolpoint", "Remove Control Point"),
    ("Curve", "Modify", "removeknot", "Remove Knot"),
    ("Curve", "Modify", "splitkink", "Split at Kinks"),
    ("Curve", "Modify", "equalizeknots", "Equalize Knots"),
    ("Curve", "Modify", "chamfercorners", "Chamfer Corners"),
    ("Curve", "Modify", "makenonperiodic", "Make Non-Periodic"),
    ("Curve", "Modify", "rebuildcrvnonuniform", "Rebuild Curve Non-Uniform"),
    ("Curve", "Modify", "reducepolyline", "Reduce Polyline"),
    ("Curve", "Modify", "continueinterpcrv", "Continue Interpolated Curve"),
    ("Curve", "Control-Point Display", "editpton", "Edit Points On"),
    ("Curve", "Control-Point Display", "ptoffselected", "Points Off for Selected Objects"),
    ("Curve", "Control-Point Display", "showpt", "Show Hidden Points"),
    ("Curve", "Control-Point Display", "invertpt", "Invert Point Selection"),
    ("Curve", "Control-Point Display", "selu", "Select U"),
    ("Curve", "Control-Point Display", "selv", "Select V"),
    ("Curve", "Control-Point Display", "seluv", "Select UV"),
    ("Curve", "Control-Point Display", "cullcontrolpolygon", "Cull Control Polygon"),
    ("Curve", "Control-Point Display", "weight", "Control Point Weight"),
    ("Curve", "Control-Point Display", "moveuvn", "Move UVN"),
    ("Curve", "Control-Point Display", "dragmode", "Drag Mode"),
    ("Surface", "Create Directly or from Curves", "railrevolve", "Rail Revolve"),
    ("Surface", "Create Directly or from Curves", "patch", "Patch"),
    ("Surface", "Create Directly or from Curves", "extrudecrvalongcrv", "Extrude Curve Along Curve"),
    ("Surface", "Create Directly or from Curves", "ribbon", "Ribbon"),
    ("Surface", "Create Directly or from Curves", "splitrefitsurface", "Split and Refit Surface"),
    ("Surface", "Create Directly or from Curves", "ribbonoffset", "Ribbon Offset"),
    ("Surface", "Create Directly or from Curves", "spheretangenttothreesurfaces", "Sphere Tangent to Three Surfaces"),
    ("Surface", "Create Directly or from Curves", "devloft", "Developable Loft"),
    ("Surface", "Create Directly or from Curves", "paraboloid", "Paraboloid"),
    ("Surface", "Create Directly or from Curves", "cutplane", "Cut Plane"),
    ("Surface", "Create Directly or from Curves", "srfptgrid", "Surface from Point Grid"),
    ("Surface", "Create Directly or from Curves", "srfcontrolptgrid", "Surface from Control Point Grid"),
    ("Surface", "Create Directly or from Curves", "drape", "Drape"),
    ("Surface", "Modify and Close", "joinedge", "Join Edge"),
    ("Surface", "Modify and Close", "connectsrf", "Connect Surfaces"),
    ("Surface", "Modify and Close", "rebuildedges", "Rebuild Edges"),
    ("Surface", "Modify and Close", "removeallnakedmicroedges", "Remove All Naked Micro Edges"),
    ("Surface", "Modify and Close", "untrimborder", "Untrim Border"),
    ("Surface", "Modify and Close", "replaceedge", "Replace Edge"),
    ("Surface", "Surface Edit Tools", "filletsrfcrv", "Fillet Surface and Curve"),
    ("Surface", "Surface Edit Tools", "filletsrftorail", "Fillet Surface to Rail"),
    ("Surface", "Surface Edit Tools", "makeuniformuv", "Make Uniform UV"),
    ("Surface", "Surface Edit Tools", "shrinktrimmedsrftoedge", "Shrink Trimmed Surface to Edge"),
    ("Surface", "", "heightfield", "Heightfield from Image..."),
    ("Surface", "Surface Edit Tools", "rebuilduv", "Rebuild UV"),
    ("Surface", "Surface Edit Tools", "fitsrf", "Fit Surface"),
    ("Surface", "Surface Edit Tools", "setsurfacetangent", "Set Surface Tangent"),
    ("Solid", "Create and Edit", "tcone", "Truncated Cone (Two Points)"),
    (
        "Solid",
        "Create and Edit",
        "extrudesrftoboundary",
        "Extrude Surface to Boundary",
    ),
    ("Solid", "Create and Edit", "revolvedhole", "Revolved Hole"),
    ("Solid", "Create and Edit", "placehole", "Place Hole"),
    ("Solid", "Create and Edit", "createregions", "Create Regions"),
    ("Surface", "Surface Edit Tools", "refittrim", "Refit Trim"),
    ("Tools", "Clipping Planes", "clippingplane", "Clipping Plane"),
    ("Tools", "Clipping Planes", "disableclippingplane", "Disable Clipping Plane"),
    ("Edit", "Select", "selclippingplane", "Select Clipping Planes"),
    (
        "Edit",
        "Select",
        "selclippingplaneinviewport",
        "Select Clipping Planes in Viewport",
    ),
    ("Edit", "Select", "sellight", "Select Lights"),
    ("Edit", "Control Points", "addnextu", "Add Next U"),
    ("Edit", "Control Points", "addnextv", "Add Next V"),
    ("Edit", "Control Points", "addprevu", "Add Previous U"),
    ("Edit", "Control Points", "addprevv", "Add Previous V"),
    ("Edit", "Control Points", "selconnected", "Select Connected Points"),
    ("Tools", "Lights", "pointlight", "Point Light"),
    ("Tools", "Lights", "directionallight", "Directional Light"),
    ("Tools", "Lights", "linearlight", "Linear Light"),
    ("Tools", "Lights", "rectangularlight", "Rectangular Light"),
    ("Tools", "Lights", "spotlight", "Spotlight"),
    ("Tools", "Lights", "setviewtospotlight", "Set View to Spotlight"),
    ("Tools", "Lights", "setspotlighttoview", "Set Spotlight to View"),
    ("Tools", "Lights", "editlightbylooking", "Edit Light by Looking"),
    ("Tools", "Lights", "editlightbyhighlight", "Edit Light by Highlight"),
    ("Solid", "Create and Edit", "copyhole", "Copy Hole"),
    ("Solid", "Create and Edit", "mirrorhole", "Mirror Hole"),
    ("Solid", "Create and Edit", "mergeedge", "Merge Edge"),
    ("Solid", "Create and Edit", "removeedge", "Remove Edge"),
    ("Solid", "Create and Edit", "unjoinedge", "Unjoin Edge"),
    ("Solid", "Create and Edit", "moveuntrimmedface", "Move Untrimmed Face"),
    ("Solid", "Create and Edit", "moveuntrimmededge", "Move Untrimmed Edge"),
    ("Solid", "Create and Edit", "mergealledges", "Merge All Edges"),
    ("Solid", "Create and Edit", "pushpull", "Push/Pull Faces"),
    ("Solid", "Create and Edit", "extractpipedcurve", "Extract Piped Curve"),
    ("Solid", "Create and Edit", "inset", "Inset Face"),
    ("Solid", "Create and Edit", "solidrepair", "Solid Repair"),
    ("Solid", "Create and Edit", "mergeallcoplanarfaces", "Merge All Coplanar Faces"),
    ("Solid", "Create and Edit", "foldface", "Fold Face"),
    ("Solid", "Create and Edit", "solidpton", "Solid Points On"),
    ("Solid", "Boolean", "boolean2objects", "Boolean Two Objects"),
    ("Solid", "", "textobject", "Text Object"),
    ("Mesh", "Mesh Primitives", "meshbox", "Mesh Box"),
    ("Mesh", "Mesh Primitives", "meshsphere", "Mesh Sphere"),
    ("Mesh", "Mesh Primitives", "meshellipsoid", "Mesh Ellipsoid"),
    ("Mesh", "Mesh Primitives", "meshtorus", "Mesh Torus"),
    ("Mesh", "Mesh Primitives", "meshtruncatedcone", "Mesh Truncated Cone"),
    ("Mesh", "Mesh Edit", "meshpolyline", "Mesh from Closed Polyline"),
    ("Mesh", "Mesh Edit", "meshpatch", "Mesh Patch from Curves and Points"),
    ("Mesh", "Mesh Edit", "meshtonurb", "Mesh to NURBS"),
    ("Mesh", "Mesh Edit", "extractrendermesh", "Extract Render Mesh"),
    ("Mesh", "Mesh Edit", "shrinkwrap", "Shrink Wrap"),
    ("Mesh", "Mesh Edit", "quadremesh", "Quad Remesh"),
    ("Mesh", "Mesh Edit", "extractmeshedges", "Extract Mesh Edges"),
    ("Mesh", "Mesh Edit", "extractnonmanifoldmeshedges", "Extract Non-Manifold Mesh Edges"),
    ("Mesh", "Mesh Edit", "extractmeshpart", "Extract Mesh Part"),
    ("Mesh", "Mesh Edit", "fillmeshholes", "Fill Mesh Holes"),
    ("Mesh", "Mesh Edit", "addngonstomesh", "Add N-gons to Mesh"),
    ("Mesh", "Mesh Edit", "deletemeshngons", "Delete Mesh N-gons"),
    ("Mesh", "Mesh Edit", "removeperfacecolors", "Remove Per-Face Colors"),
    ("Mesh", "Mesh Edit", "weldvertices", "Weld Vertices"),
    ("Mesh", "Mesh Edit", "stitch", "Stitch"),
    ("Mesh", "Mesh Edit", "polylineonmesh", "Polyline on Mesh"),
    ("Mesh", "Mesh Edit", "meshsplit", "Mesh Split"),
    ("Mesh", "Mesh Edit", "splitmeshwithcurve", "Split Mesh with Curve"),
    ("Mesh", "Mesh Edit", "meshbooleansplit", "Mesh Boolean Split"),
    ("Mesh", "Mesh Edit", "meshselfintersect", "Mesh Self Intersect"),
    ("Mesh", "Mesh Edit", "mergefaces", "Merge Faces"),
    ("Mesh", "Mesh Edit", "collapsemeshvertex", "Collapse Mesh Vertex"),
    ("Mesh", "Mesh Edit", "collapsemeshface", "Collapse Mesh Face"),
    ("Mesh", "Mesh Edit", "collapsemeshfacesbyarea", "Collapse Mesh Faces by Area"),
    ("Mesh", "Mesh Edit", "collapsemeshfacesbyedgelength", "Collapse Mesh Faces by Edge Length"),
    ("Mesh", "Mesh Edit", "collapsemeshfacesbyaspectratio", "Collapse Mesh Faces by Aspect Ratio"),
    ("Mesh", "Mesh Edit", "unweld", "Unweld Mesh"),
    ("Mesh", "Mesh Edit", "unweldedge", "Unweld Mesh Edge"),
    ("Mesh", "Mesh Edit", "unweldvertex", "Unweld Mesh Vertex"),
    ("Mesh", "Mesh Edit", "weldedge", "Weld Mesh Edge"),
    ("Mesh", "Mesh Edit", "collapsemeshedge", "Collapse Mesh Edge"),
    ("Mesh", "Mesh Edit", "alignvertices", "Align Vertices"),
    ("Mesh", "Mesh Edit", "alignmeshvertices", "Align Mesh Vertices"),
    ("Mesh", "Mesh Edit", "extrudemesh", "Extrude Mesh"),
    ("Mesh", "Mesh Edit", "meshintersect", "Mesh Intersect"),
    ("Mesh", "Mesh Edit", "meshrepair", "Mesh Repair"),
    ("Mesh", "Mesh Edit", "repairmesh", "Repair Mesh"),
    ("Transform", "", "dragcopy", "Drag Copy"),
    ("Mesh", "Mesh Edit", "insertpoint", "Insert Point"),
    ("Mesh", "Mesh Edit", "patchsingleface", "Patch Single Face"),
    ("Transform", "Mirror and Array", "arraycrv", "Array Along Curve"),
    ("Transform", "Mirror and Array", "arraysrf", "Array on Surface"),
    ("Transform", "Mirror and Array", "arraycrvonsrf", "Array Along Curve on Surface"),
    ("Transform", "Scale", "scalenu", "Non-Uniform Scale"),
    ("Transform", "Scale", "scalepositions", "Scale Positions"),
    ("Transform", "Scale", "scalebyplane", "Scale by Plane"),
    ("Transform", "Scale", "scaletextheight", "Scale Text Height"),
    ("Transform", "Scale", "boxedit", "Box Edit"),
    ("Transform", "Deform", "stretch", "Stretch"),
    ("Transform", "Deform", "flowalongsrf", "Flow Along Surface"),
    ("Transform", "Deform", "softmove", "Soft Move"),
    ("Transform", "Deform", "maelstrom", "Maelstrom"),
    ("Transform", "Deform", "splop", "Splop"),
    ("Transform", "Deform", "flowalongsrf", "Flow Along Surface"),
    ("Transform", "Deform", "softtransform", "Soft Transform"),
    ("Analyze", "Measure", "evaluateuvpt", "Evaluate UV Point"),
    ("Analyze", "Inspect", "gcon", "Geometric Continuity"),
    ("Analyze", "Inspect", "edgecontinuity", "Edge Continuity"),
    ("Analyze", "Inspect", "intersectself", "Self Intersection"),
    ("Analyze", "Inspect", "intersecttwosets", "Intersect Two Sets"),
    ("Analyze", "Inspect", "curvaturegraphoff", "Curvature Graph Off"),
    ("Analyze", "Inspect", "showdiroff", "Direction Display Off"),
    ("Analyze", "Inspect", "showedgesoff", "Edge Display Off"),
    ("Analyze", "Inspect", "showknots", "Show Knots"),
    ("Analyze", "Inspect", "curvaturecircle", "Curvature Circle"),
    ("Analyze", "Inspect", "draftangleanalysis", "Draft Angle Analysis"),
    ("Analyze", "Inspect", "draftangleanalysisoff", "Draft Angle Analysis Off"),
    ("Analyze", "Inspect", "draftanglepoint", "Draft Angle Point"),
    ("Analyze", "Inspect", "emap", "Environment Map"),
    ("Analyze", "Inspect", "emapoff", "Environment Map Off"),
    ("Analyze", "Inspect", "thicknessanalysis", "Thickness Analysis"),
    ("Analyze", "Inspect", "thicknessanalysisoff", "Thickness Analysis Off"),
    ("Analyze", "Inspect", "zoomnaked", "Zoom to Naked Edges"),
    ("Analyze", "Inspect", "zoomnonmanifold", "Zoom to Non-Manifold Edges"),
    ("Tools", "Document Settings and Maintenance", "audit", "Audit"),
    ("Tools", "Document Settings and Maintenance", "modelbasepoint", "Model Base Point"),
    ("Help", "", "systeminfo", "System Information"),
    ("Help", "", "about", "About"),
];
/// Adds `NATIVE_MENU_ROWS` for `menu` whose key is registered and not already on it.
fn add_native_rows(rows: &mut Vec<Value>, menu: &str, registered: &BTreeSet<String>) {
    fn has(rows: &[Value], key: &str) -> bool {
        rows.iter().any(|r| {
            tuple(r).is_ok_and(|p| {
                (p.len() == 4 && p[3].as_str() == Some(key))
                    || (p.len() == 5 && tuple(&p[3]).is_ok_and(|c| has(c, key)))
            })
        })
    }
    for (m, popup, key, label) in NATIVE_MENU_ROWS {
        if *m != menu || !registered.contains(*key) || has(rows, key) {
            continue;
        }
        let item = tup(vec![json!("item"), json!(label), json!(""), json!(key)]);
        if popup.is_empty() {
            rows.push(item);
            continue;
        }
        let found = rows
            .iter()
            .any(|r| tuple(r).is_ok_and(|p| p.len() == 5 && p[0] == "popup" && p[1] == *popup));
        if found {
            append_to_popup(rows, popup, vec![item]);
        } else {
            rows.push(tup(vec![
                json!("popup"),
                json!(popup),
                json!(""),
                tup(vec![item]),
                Value::Null,
            ]));
        }
    }
}
/// (command key, Tools > Layers label) for the native layer commands, in menu order.
const LAYER_COMMAND_ROWS: &[(&str, &str)] = &[
    ("changetocurrentlayer", "Change Objects to Current Layer"),
    ("setlayertoobject", "Set Current Layer to Object"),
    ("onelayeroff", "Turn Off Layer of Object"),
    ("matchlayer", "Match Object Layer"),
    ("sellayernumber", "Select Objects by Layer Number"),
    ("onelayeron", "Show Only One Layer"),
    ("copytolayer", "Copy Objects to Layer"),
    ("duplayer", "Duplicate Layer"),
    ("layerbook", "Layer Book"),
];
/// Append `items` to the children of the first top-level popup labelled `label`.
fn append_to_popup(rows: &mut [Value], label: &str, items: Vec<Value>) {
    if items.is_empty() {
        return;
    }
    for row in rows.iter_mut() {
        let Some(parts) = row.get_mut("v").and_then(Value::as_array_mut) else {
            continue;
        };
        if parts.len() == 5 && parts[0] == "popup" && parts[1] == label {
            if let Some(children) = parts[3].get_mut("v").and_then(Value::as_array_mut) {
                children.extend(items);
            }
            return;
        }
    }
}
/// Inserts `item` after the item row running `command`, in `rows` or a nested popup.
fn insert_after_command(rows: &mut Vec<Value>, command: &str, item: Value) -> bool {
    let at = rows.iter().position(|row| {
        tuple(row).is_ok_and(|p| p.len() == 4 && p[0] == "item" && p[3].as_str() == Some(command))
    });
    if let Some(at) = at {
        rows.insert(at + 1, item);
        return true;
    }
    for row in rows.iter_mut() {
        let Some(parts) = row.get_mut("v").and_then(Value::as_array_mut) else {
            continue;
        };
        if parts.len() == 5 && parts[0] == "popup" {
            if let Some(children) = parts[3].get_mut("v").and_then(Value::as_array_mut) {
                if insert_after_command(children, command, item.clone()) {
                    return true;
                }
            }
        }
    }
    false
}
fn validate_buttons(v: &Value, icons: &mut BTreeSet<String>) -> Result<()> {
    for record in tuple(v)? {
        for key in [
            "text",
            "tooltip",
            "command",
            "right_command",
            "right_tooltip",
            "icon",
            "link",
        ] {
            let v = field(record, key)?;
            if !v.is_null() {
                text(v)?;
            }
        }
        if let Some(icon) = optional_text(record, "icon")?.filter(|s| !s.is_empty()) {
            icons.insert(icon.to_owned());
        }
    }
    Ok(())
}
fn string_set(v: &Value) -> Result<BTreeSet<String>> {
    sequence(v, "frozenset")?
        .iter()
        .map(|v| text(v).map(str::to_owned))
        .collect()
}
fn walk(rows: &Value, used: &mut BTreeSet<String>) -> Result<()> {
    for row in tuple(rows)? {
        let row = tuple(row)?;
        match row.first().and_then(Value::as_str) {
            Some("item") if row.len() == 4 => {
                text(&row[1])?;
                text(&row[2])?;
                if !row[3].is_null() {
                    used.insert(text(&row[3])?.to_owned());
                }
            }
            Some("sep") if row.len() == 4 && row[1] == "" && row[2] == "" && row[3].is_null() => (),
            Some("popup") if row.len() == 5 => {
                text(&row[1])?;
                text(&row[2])?;
                walk(&row[3], used)?;
                if !row[4].is_null() {
                    text(&row[4])?;
                }
            }
            _ => return Err(2),
        }
    }
    Ok(())
}
fn ordered_commands(rows: &Value, output: &mut Vec<Value>) -> Result<()> {
    for row in iterable(rows)? {
        let row = iterable(row)?;
        match row.first().and_then(Value::as_str) {
            Some("item") if row.len() == 4 => {
                if row[3].as_str().is_some_and(|s| !s.is_empty()) {
                    output.push(row[3].clone());
                }
            }
            Some("popup") if row.len() == 5 => ordered_commands(&row[3], output)?,
            Some("sep") if row.len() == 4 => (),
            _ => return Err(2),
        }
    }
    Ok(())
}
fn counts(menus: &Value) -> Result<Value> {
    fn count(rows: &Value, n: &mut [usize; 3]) -> Result<()> {
        for row in tuple(rows)? {
            let row = tuple(row)?;
            match row.first().and_then(Value::as_str) {
                Some("item") if row.len() == 4 => n[0] += 1,
                Some("sep") if row.len() == 4 => n[1] += 1,
                Some("popup") if row.len() == 5 => {
                    n[2] += 1;
                    count(&row[3], n)?;
                }
                _ => return Err(2),
            }
        }
        Ok(())
    }
    let mut n = [0; 3];
    for pair in tuple(menus)? {
        let pair = tuple(pair)?;
        if pair.len() != 2 {
            return Err(2);
        }
        count(&pair[1], &mut n)?;
    }
    Ok(dictionary(vec![
        (json!("items"), json!(n[0])),
        (json!("separators"), json!(n[1])),
        (json!("popups"), json!(n[2])),
    ]))
}
static CONTENT: OnceLock<Result<Content>> = OnceLock::new();
fn loaded_content() -> Result<&'static Content> {
    CONTENT
        .get_or_init(|| Content::load(DATA))
        .as_ref()
        .map_err(|_| 4u32)
}
pub(crate) fn toolbar_meta() -> Result<(String, Vec<String>)> {
    let content = loaded_content()?;
    let toolbar = content.resource("toolbar_data")?;
    let container = text(field(toolbar, "CONTAINER")?)?.to_owned();
    let mut names = Vec::new();
    for tab in tuple(field(toolbar, "TABS")?)? {
        names.push(text(field(tab, "name")?)?.to_owned());
    }
    Ok((container, names))
}
pub(crate) fn toolbar_coverage(implemented: &BTreeSet<String>) -> Result<(usize, usize)> {
    let content = loaded_content()?;
    let toolbar = content.resource("toolbar_data")?;
    let mut enabled = 0usize;
    let mut total = 0usize;
    for tab in tuple(field(toolbar, "TABS")?)? {
        for button in tuple(field(tab, "buttons")?)? {
            if let Some(cmd) = optional_text(button, "command")? {
                if !cmd.is_empty() {
                    total += 1;
                    let available = match field(button, "available") {
                        Ok(Value::Bool(b)) => *b,
                        _ => true,
                    };
                    if available && implemented.contains(cmd) {
                        enabled += 1;
                    }
                }
            }
        }
    }
    Ok((enabled, total))
}
fn request(op: u32, input: &[u8]) -> Result<Vec<u8>> {
    let content = loaded_content()?;
    let args: Value = serde_json::from_slice(input).map_err(|_| 2u32)?;
    let args = args.as_object().ok_or(2u32)?;
    let result = match op {
        0 => {
            if args.len() != 1 {
                return Err(2);
            }
            content
                .resource(text(args.get("name").ok_or(2u32)?)?)?
                .clone()
        }
        1 | 2 => {
            if args.keys().any(|k| k != "registered" && k != "tabs") {
                return Err(2);
            }
            let keys = args
                .get("registered")
                .and_then(Value::as_array)
                .filter(|v| v.len() <= 8192)
                .ok_or(2u32)?;
            let mut registered = BTreeSet::new();
            for v in keys {
                let s = text(v)?;
                if s.len() > 4096 {
                    return Err(3);
                }
                registered.insert(s.to_owned());
            }
            let tabs = args
                .get("tabs")
                .unwrap_or(field(content.resource("toolbar_data")?, "TABS")?);
            validate_tree(tabs, 0, &mut 0)?;
            if op == 1 {
                content.groups(&registered, tabs)?
            } else {
                content.expanded(&registered, tabs)?
            }
        }
        3 => {
            if args.len() != 1 {
                return Err(2);
            }
            let menus = args.get("menus").ok_or(2u32)?;
            validate_tree(menus, 0, &mut 0)?;
            counts(menus)?
        }
        4 => {
            if args.len() != 1 {
                return Err(2);
            }
            let rows = args.get("rows").ok_or(2u32)?;
            validate_tree(rows, 0, &mut 0)?;
            let mut commands = Vec::new();
            ordered_commands(rows, &mut commands)?;
            tup(commands)
        }
        _ => return Err(1),
    };
    let bytes = serde_json::to_vec(&result).map_err(|_| 4u32)?;
    if bytes.len() > MAX_BYTES {
        return Err(3);
    }
    Ok(bytes)
}
/// Independent content ABI; editor/popup/transcript ABI versions are unchanged.
#[no_mangle]
pub extern "C" fn narwhal_ui_content_abi() -> u32 {
    1
}
/// Stateless, deterministic two-pass read. Status: 0 OK, 1 descriptor/op,
/// 2 schema, 3 budget/capacity, 4 embedded-content failure. No partial output.
///
/// # Safety
/// Input/output/required pointers must be valid for their advertised lengths,
/// and required and output must not alias input or each other. Buffers are caller-owned.
#[no_mangle]
pub unsafe extern "C" fn narwhal_ui_content_read(
    op: u32,
    input: *const u8,
    input_len: usize,
    output: *mut u8,
    capacity: usize,
    required: *mut usize,
) -> u32 {
    if required.is_null()
        || input.is_null()
        || input_len == 0
        || (output.is_null() && capacity != 0)
    {
        return 1;
    }
    unsafe {
        *required = 0;
    }
    if input_len > MAX_BYTES || capacity > MAX_BYTES {
        return 3;
    }
    let input = unsafe { std::slice::from_raw_parts(input, input_len) };
    let bytes = match request(op, input) {
        Ok(v) => v,
        Err(status) => return status,
    };
    unsafe {
        *required = bytes.len();
    }
    if output.is_null() {
        return 0;
    }
    if capacity < bytes.len() {
        return 3;
    }
    unsafe {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), output, bytes.len());
    }
    0
}

/// Removes `suffix` from the label of every `item` row (and popup child) whose command is
/// in `registered`.
fn strip_registered_suffix(row: &mut Value, registered: &BTreeSet<String>, suffix: &str) {
    let Ok(items) = tuple(row).cloned() else {
        return;
    };
    if items.len() == 4 && items[0] == "item" {
        let registered_row = items[3].as_str().is_some_and(|c| registered.contains(c));
        if let Some(label) = items[1]
            .as_str()
            .and_then(|l| l.strip_suffix(suffix))
            .filter(|_| registered_row)
        {
            *row = tup(vec![
                items[0].clone(),
                json!(label),
                items[2].clone(),
                items[3].clone(),
            ]);
        }
    } else if items.len() == 5 && items[0] == "popup" {
        let Ok(children) = tuple(&items[3]) else {
            return;
        };
        let mut children = children.clone();
        for c in &mut children {
            strip_registered_suffix(c, registered, suffix);
        }
        *row = tup(vec![
            items[0].clone(),
            items[1].clone(),
            items[2].clone(),
            tup(children),
            items[4].clone(),
        ]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_invalid_resource_schema_and_budgets() {
        assert_eq!(Content::load(DATA).err(), None);
        let mut data: Value = serde_json::from_str(DATA).unwrap();
        data["schema"] = json!(2);
        assert!(Content::load(&data.to_string()).is_err());
        data["schema"] = json!(1);
        data["casefold"] = json!([]);
        assert!(Content::load(&data.to_string()).is_err());
        let mut nodes = MAX_NODES;
        assert_eq!(validate_tree(&Value::Null, 0, &mut nodes), Err(3));
        assert!(validate_tree(&json!({"t":"dict","v":[["x",1],["x",2]]}), 0, &mut 0).is_err());
        assert!(validate_tree(&json!({"t":"execute","v":[]}), 0, &mut 0).is_err());
    }

    /// #1216, #1375, #1218, #1382: Solid > Create and Edit lists the native commands only once
    /// their keys are registered.
    #[test]
    fn solid_extrusions_join_create_and_edit_when_registered() {
        let rows = |keys: &[&str]| -> String {
            let input = json!({"registered": keys}).to_string();
            String::from_utf8(request(2, input.as_bytes()).unwrap()).unwrap()
        };
        let none = rows(&["shell"]);
        let all = rows(&[
            "shell",
            "extrudesrftopoint",
            "extrudesrfalongcrv",
            "slab",
            "wirecut",
        ]);
        for key in [
            "extrudesrftopoint",
            "extrudesrfalongcrv",
            "\"slab\"",
            // The key alone is on the toolbars too.
            "Wire Cut",
        ] {
            assert!(!none.contains(key), "{key} shows unregistered");
            assert!(all.contains(key), "{key} missing");
        }
        let at = all.find("Create and Edit").unwrap();
        let next = all[at..].find("\"popup\"").map_or(all.len(), |k| at + k);
        assert!(all[at..next].contains("Extrude Surface Along Curve"));
        assert!(all[at..next].contains("Wire Cut"));
    }
}
