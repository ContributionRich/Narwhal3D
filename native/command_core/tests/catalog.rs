//! #204 catalog contract. Expectations come from the MEASURED Python host
//! (`tests/data/*.tsv`, probe recorded in `src/catalog.rs`) and from the Python
//! source lists themselves, never from the catalog's own tables.
use narwhal_command_core::catalog::*;
use narwhal_command_core::engine::CommandId;
use std::collections::BTreeSet;
use std::path::PathBuf;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn rows(file: &str) -> Vec<Vec<String>> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/data")
        .join(file);
    std::fs::read_to_string(path)
        .unwrap()
        .lines()
        .filter(|l| !l.starts_with('#'))
        .map(|l| l.split('\t').map(str::to_owned).collect())
        .collect()
}

fn python(file: &str) -> String {
    std::fs::read_to_string(root().join("narwhal3d").join(file)).unwrap()
}

fn idents(text: &str) -> Vec<String> {
    text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .filter(|t| t.ends_with("Cmd"))
        .map(str::to_owned)
        .collect()
}

/// The class list between `start` and the first `end` after it.
fn between<'a>(text: &'a str, start: &str, end: &str) -> &'a str {
    let at = text
        .find(start)
        .unwrap_or_else(|| panic!("{start:?} not in source"))
        + start.len();
    let stop = text[at..].find(end).unwrap() + at;
    &text[at..stop]
}

fn default_catalog() -> Catalog {
    Catalog::build(&HostFacts::default())
}

#[test]
fn final_registry_matches_the_measured_python_registry_in_order() {
    let catalog = default_catalog();
    let got: Vec<(String, String, String)> = catalog
        .entries()
        .iter()
        .map(|e| {
            (
                e.key.clone(),
                e.name.clone(),
                e.provider.module().to_owned(),
            )
        })
        .collect();
    let want: Vec<(String, String, String)> = rows("command_registry_final.tsv")
        .into_iter()
        .map(|r| (r[0].clone(), r[1].clone(), r[3].clone()))
        .collect();
    assert_eq!(want.len(), 227);
    assert_eq!(got, want);
}

#[test]
fn base_registry_matches_build_registry_alone() {
    let want: Vec<String> = rows("command_registry_base.tsv")
        .into_iter()
        .map(|r| r[1].clone())
        .collect();
    let got: Vec<String> = BASE.iter().map(|s| s.to_string()).collect();
    assert_eq!(got, want);
}

/// The fixtures record the class behind every entry; the Python source lists must
/// still name the same classes in the same order, so a command added to or
/// reordered in Python fails here until the Rust catalog follows.
#[test]
fn python_source_lists_have_not_drifted_from_the_measurement() {
    let base: Vec<String> = rows("command_registry_base.tsv")
        .into_iter()
        .map(|r| r[2].clone())
        .collect();
    let commands = python("commands.py");
    let listed = idents(between(&commands, "def _build_registry():", "]:"));
    assert_eq!(listed, base, "_build_registry class list");

    let final_rows = rows("command_registry_final.tsv");
    for (provider, names) in LATE {
        let module = provider.module();
        let source = python(&format!("{module}.py"));
        let provided = idents(between(&source, "\nPROVIDED = (", ")\n"));
        let by_class: Vec<String> = provided
            .iter()
            .map(|class| {
                final_rows
                    .iter()
                    .find(|r| &r[2] == class && r[3] == module)
                    .unwrap_or_else(|| panic!("{module}.{class} not in the measured registry"))[1]
                    .clone()
            })
            .collect();
        assert_eq!(&by_class, names, "{module} PROVIDED");
    }
    // Late import order: commands.py imports Import, Solid, Surface at its end, then
    // state.py imports the other five.
    let tail = &commands[commands
        .find("COMMANDS: dict[str, Command] = _build_registry()")
        .unwrap()..];
    let state = python("state.py");
    let mut order: Vec<(usize, &str)> = Vec::new();
    for (provider, _) in LATE {
        let needle = format!("from . import {}", provider.module());
        let at = match tail.find(&needle) {
            Some(at) => at,
            None => {
                tail.len()
                    + state
                        .find(&needle)
                        .expect("late provider imported by state.py")
            }
        };
        order.push((at, provider.module()));
    }
    let mut sorted = order.clone();
    sorted.sort();
    assert_eq!(order, sorted, "LATE must follow the host's import order");
}

#[test]
fn default_aliases_match_the_measured_table_and_the_source() {
    let catalog = default_catalog();
    let want = rows("command_aliases.tsv");
    assert_eq!(catalog.aliases().len(), want.len());
    for (alias, row) in catalog.aliases().iter().zip(&want) {
        assert_eq!(alias.name, row[0]);
        assert_eq!(
            alias.prefix.clone().unwrap_or_default(),
            row[1],
            "{}",
            alias.name
        );
        assert_eq!(alias.command, row[2]);
        assert_eq!(alias.options.join(" "), row[3], "{}", alias.name);
        assert_eq!(
            catalog.alias_implemented(alias).to_string(),
            row[4].to_lowercase(),
            "{}",
            alias.name
        );
    }
    let source = python("alias_table.py");
    let macros = between(&source, "_MACROS: dict[str, str] = {", "\n}");
    let parsed: Vec<(String, String)> = macros
        .lines()
        .filter_map(|l| l.trim().strip_suffix(','))
        .map(|l| {
            let (k, v) = l.split_once(": ").unwrap();
            (
                k.trim_matches('"').to_owned(),
                v.trim_matches('"').to_owned(),
            )
        })
        .collect();
    let ours: Vec<(String, String)> = DEFAULT_MACROS
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    assert_eq!(ours, parsed);
    let known: BTreeSet<String> = between(&source, "_KNOWN_COMMANDS = {", "}")
        .split(',')
        .map(|t| t.trim().trim_matches('"').to_owned())
        .filter(|t| !t.is_empty())
        .collect();
    let implemented: BTreeSet<String> = catalog
        .aliases()
        .iter()
        .filter(|a| catalog.alias_implemented(a))
        .map(|a| a.command.clone())
        .collect();
    assert_eq!(implemented, known);
}

fn unescape(text: &str) -> String {
    let mut out = String::new();
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        let hex = |n: usize, chars: &mut std::str::Chars| {
            let digits: String = chars.take(n).collect();
            char::from_u32(u32::from_str_radix(&digits, 16).unwrap()).unwrap()
        };
        match chars.next().unwrap() {
            't' => out.push('\t'),
            'n' => out.push('\n'),
            '\\' => out.push('\\'),
            'x' => out.push(hex(2, &mut chars)),
            'u' => out.push(hex(4, &mut chars)),
            other => panic!("escape {other}"),
        }
    }
    out
}

/// 1255 inputs through the AST-extracted `state.py::resolve_command` over the live
/// registry: every letter, every two-letter string, truncations, gaps and
/// subsequences of every command name, aliases, case and whitespace variants.
#[test]
fn resolution_matches_python_for_every_measured_input() {
    let catalog = default_catalog();
    let table = rows("command_resolution.tsv");
    assert_eq!(table.len(), 1258);
    let mut wrong = Vec::new();
    for row in &table {
        let typed = unescape(&row[0]);
        let got = catalog
            .resolve(&typed)
            .map(|e| e.key.clone())
            .unwrap_or_else(|| "-".into());
        if got != row[1] {
            wrong.push(format!("{typed:?}: want {} got {got}", row[1]));
        }
    }
    assert!(
        wrong.is_empty(),
        "{} mismatches: {:?}",
        wrong.len(),
        &wrong[..wrong.len().min(20)]
    );
}

#[test]
fn resolution_priority_exact_then_alias_then_prefix_then_unique_fuzzy() {
    let catalog = default_catalog();
    let key = |t: &str| catalog.resolve(t).map(|e| e.key.clone());
    assert_eq!(key("  MOVE "), Some("move".into())); // exact, case-insensitive
    assert_eq!(key("m"), Some("move".into())); // alias M beats prefix neighbour Mirror
    assert_eq!(key("mi"), Some("mirror".into())); // prefix
    assert_eq!(key("pon"), Some("pointson".into())); // alias POn, not prefix/fuzzy Point
    assert_eq!(key("p"), None); // P -> unbuilt Planar: nothing, never Parabola
    assert_eq!(key("c"), None); // C -> SelCrossing, not CageEdit
    assert_eq!(key("w"), None); // W -> SelWindow, not What
    for alias in [
        "COn",
        "COff",
        "Break",
        "PlugInManager",
        "AdvancedDisplay",
        "DisplayAttrsMgr",
    ] {
        assert_eq!(key(alias), None, "{alias}");
        assert!(catalog
            .alias_message(alias)
            .unwrap()
            .contains("is not implemented yet"));
    }
    assert_eq!(key("pa"), Some("parabola".into())); // prefixes still work
    assert_eq!(key("swp1"), Some("sweep1".into())); // single fuzzy candidate
    assert_eq!(key("bxo"), None); // no candidate
    assert_eq!(key(""), None);
    assert_eq!(
        catalog.alias_message("P").as_deref(),
        Some("P -> Planar is not implemented yet (the target command is not built)")
    );
    assert_eq!(catalog.alias_message("ZE"), None);
    assert_eq!(catalog.alias_inline_options(" zsa "), "All Selected");
    assert_eq!(catalog.alias_inline_options("AdvancedDisplay"), ""); // unimplemented target
}

#[test]
fn alias_collisions_and_malformed_entries_are_refused() {
    let mut catalog = default_catalog();
    let before = catalog.aliases().len();
    assert_eq!(
        catalog.add_alias("ze", "'_Zoom").unwrap_err(),
        CatalogError::AliasCollision("ze".into())
    );
    // casefold, not lower: U+017F folds to `s`, colliding with S.
    assert!(matches!(
        catalog.add_alias("\u{17f}", "_Move"),
        Err(CatalogError::AliasCollision(_))
    ));
    assert!(matches!(
        catalog.add_alias("a b", "_Move"),
        Err(CatalogError::MalformedAliasName(_))
    ));
    assert!(matches!(
        catalog.add_alias("a=b", "_Move"),
        Err(CatalogError::MalformedAliasName(_))
    ));
    assert!(matches!(
        catalog.add_alias("  ", "_Move"),
        Err(CatalogError::MalformedAliasName(_))
    ));
    assert!(matches!(
        catalog.add_alias("mv", "  "),
        Err(CatalogError::MalformedMacro(_))
    ));
    assert!(matches!(
        catalog.add_alias("mv", "_Move\n"),
        Err(CatalogError::MalformedMacro(_))
    ));
    assert_eq!(catalog.aliases().len(), before, "refusals change nothing");
    catalog.add_alias(" Mv ", "! _Move").unwrap();
    assert_eq!(catalog.resolve("MV").map(|e| e.key.as_str()), Some("move"));
    // an alias named like a command never shadows the command
    catalog.add_alias("Line", "_Move").unwrap();
    assert_eq!(
        catalog.resolve("line").map(|e| e.key.as_str()),
        Some("line")
    );
}

#[test]
fn late_registration_replaces_in_place_and_appends_new_names() {
    let catalog = default_catalog();
    let layer = catalog
        .entries()
        .iter()
        .position(|e| e.key == "layer")
        .unwrap();
    assert_eq!(layer, 122);
    assert_eq!(catalog.entries()[layer].provider, Provider::Layer);
    let save = catalog
        .entries()
        .iter()
        .position(|e| e.key == "save")
        .unwrap();
    assert_eq!(
        (save, catalog.entries()[save].provider),
        (119, Provider::File)
    );

    let mut catalog = catalog;
    let len = catalog.entries().len();
    catalog.register(Provider::Display, "ZOOM");
    assert_eq!(catalog.entries().len(), len);
    let zoom = catalog
        .entries()
        .iter()
        .position(|e| e.key == "zoom")
        .unwrap();
    assert_eq!((zoom, catalog.entries()[zoom].name.as_str()), (62, "ZOOM"));
    catalog.register(Provider::Display, "Brand");
    assert_eq!(catalog.entries().last().unwrap().key, "brand");
    assert_eq!(catalog.entries().len(), len + 1);
}

#[test]
fn ordering_is_deterministic() {
    let a: Vec<Entry> = default_catalog().entries().to_vec();
    for _ in 0..8 {
        assert_eq!(default_catalog().entries(), &a[..]);
    }
}

fn native(catalog: &Catalog) -> Vec<(String, CommandId)> {
    catalog
        .entries()
        .iter()
        .filter_map(|e| match e.executor {
            Executor::Native(id) => Some((e.key.clone(), id)),
            _ => None,
        })
        .collect()
}

#[test]
fn native_is_claimed_only_for_implemented_commands_with_the_adapter_enabled() {
    assert!(
        native(&default_catalog()).is_empty(),
        "no adapter, no native claim"
    );
    let on = Catalog::build(&HostFacts {
        document_adapter: true,
        ..HostFacts::default()
    });
    // `EvaluateUVPt` and `MeshSphere` have their `NATIVE` catalog entries registered
    // ahead of Python/UI menu activation (`content13` / `command_registry_base.tsv`),
    // so register them explicitly on a probe catalog to verify the full `CommandId`
    // closure without drifting the 200-entry measured Python registry.
    let mut with_unwired = on.clone();
    with_unwired.register(Provider::Commands, "EvaluateUVPt");
    with_unwired.register(Provider::Commands, "MeshSphere");
    with_unwired.register(Provider::Commands, "MeshBox");
    let mut got = native(&with_unwired);
    got.sort_by_key(|(_, id)| *id as u32);
    // Reserved numbers leave gaps (README "Reserved ABI numbers"), so scan a bounded range.
    // HOST_ONLY commands have no registry row to claim (the host starts them by name).
    // NATIVE_ONLY commands have no registry entry yet (none today).
    let native_only = narwhal_command_core::catalog::NATIVE_ONLY;
    let want: Vec<(String, CommandId)> = (1..=256)
        .filter_map(CommandId::from_raw)
        .filter(|id| {
            !narwhal_command_core::catalog::HOST_ONLY.contains(id) && !native_only.contains(id)
        })
        .map(|id| (format!("{id:?}").to_lowercase(), id))
        .collect();
    // Data-driven: a new CommandId (Line, Copy, ...) fails here until NATIVE has its row.
    assert!(want.len() >= 7);
    // A host-gated command (Polyline) is claimed only for a host that performs its effect.
    let gated: Vec<CommandId> = narwhal_command_core::catalog::HOST_GATED
        .iter()
        .map(|(_, _, id)| *id)
        .collect();
    assert_eq!(gated[0], CommandId::Polyline);
    // The surface and curve commands (surface_cmds, curve_cmds) are performed only by the
    // native host.
    assert!(gated[1..].iter().all(|id| {
        narwhal_command_core::surface_cmds::is_surface(*id)
            || narwhal_command_core::curve_cmds::owns(*id)
    }));
    let ungated: Vec<_> = want
        .iter()
        .filter(|(_, id)| !gated.contains(id))
        .cloned()
        .collect();
    assert_eq!(got, ungated);
    let mut all_catalog = Catalog::build(&HostFacts {
        document_adapter: true,
        native_polyline: true,
        ..HostFacts::default()
    });
    all_catalog.register(Provider::Commands, "EvaluateUVPt");
    all_catalog.register(Provider::Commands, "MeshSphere");
    all_catalog.register(Provider::Commands, "MeshBox");
    let mut all = native(&all_catalog);
    all.sort_by_key(|(_, id)| *id as u32);
    assert_eq!(all, want);
    assert!(native(&Catalog::build(&HostFacts {
        native_polyline: true,
        ..HostFacts::default()
    }))
    .is_empty());
    assert!(NATIVE.iter().any(|&(p, k, id)| {
        p == Provider::Commands && k == "evaluateuvpt" && id == CommandId::EvaluateUVPt
    }));
    let mut off_eval = default_catalog();
    off_eval.register(Provider::Commands, "EvaluateUVPt");
    assert_eq!(
        off_eval.get("evaluateuvpt").unwrap().executor,
        Executor::HostCompatibility
    );
    let mut wrong_provider = on.clone();
    wrong_provider.register(Provider::Surface, "EvaluateUVPt");
    assert_eq!(
        wrong_provider.get("evaluateuvpt").unwrap().executor,
        Executor::HostCompatibility
    );
    for entry in on.entries() {
        if !matches!(entry.executor, Executor::Native(_)) {
            assert_eq!(entry.executor, Executor::HostCompatibility, "{}", entry.key);
        }
    }
    // A replacement by another provider is not command_core's executor.
    let mut on = on;
    on.register(Provider::Solid, "Move");
    assert_eq!(
        on.get("move").unwrap().executor,
        Executor::HostCompatibility
    );
}

#[test]
fn a_failed_provider_is_unavailable_by_name_and_keeps_what_it_would_replace() {
    let facts = HostFacts {
        document_adapter: false,
        failed_providers: vec![
            (Provider::Solid, "ImportError: OCP".into()),
            (Provider::File, "boom".into()),
        ],
        late_order: vec![],
        native_polyline: false,
    };
    let catalog = Catalog::build(&facts);
    let keys: Vec<&str> = catalog.entries().iter().map(|e| e.key.as_str()).collect();
    let reference = default_catalog();
    let want: Vec<&str> = reference.entries().iter().map(|e| e.key.as_str()).collect();
    assert_eq!(keys, want, "order is unchanged");
    let fillet = catalog.resolve("filletedge").unwrap();
    assert_eq!(
        fillet.executor,
        Executor::Unavailable("ImportError: OCP".into())
    );
    assert_eq!(
        catalog.get("saveas").unwrap().executor,
        Executor::Unavailable("boom".into())
    );
    let save = catalog.get("save").unwrap();
    assert_eq!(
        (save.provider, &save.executor),
        (Provider::Commands, &Executor::HostCompatibility)
    );
}

/// MEASURED: `spike/test_export_cmd.py` imports `export_commands` before `state`, so
/// Export registers before Import/Solid/Surface/File. The host reports that order.
#[test]
fn late_providers_register_in_the_order_the_host_reports() {
    let catalog = Catalog::build(&HostFacts {
        late_order: vec![Provider::Export, Provider::Layer],
        ..HostFacts::default()
    });
    let keys: Vec<&str> = catalog.entries().iter().map(|e| e.key.as_str()).collect();
    let base: Vec<String> = BASE.iter().map(|n| n.to_lowercase()).collect();
    assert_eq!(keys[..BASE.len()], base);
    let layer_tail = [
        "export",
        "changelayer",
        "changetocurrentlayer",
        "setlayertoobject",
        "onelayeroff",
        "matchlayer",
        "sellayernumber",
        "onelayeron",
        "copytolayer",
        "duplayer",
    ];
    assert_eq!(&keys[BASE.len()..BASE.len() + layer_tail.len()], layer_tail);
    assert_eq!(
        keys[BASE.len() + layer_tail.len()],
        "import",
        "unlisted providers follow in LATE order"
    );
    assert_eq!(
        catalog.entries()[122].provider,
        Provider::Layer,
        "replaced in place"
    );
    assert_eq!(keys.len(), default_catalog().entries().len());
}
