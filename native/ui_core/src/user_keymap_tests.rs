//! Behaviour of the user keymap document: chords, platform mapping, strict
//! parsing, presets, conflicts and filters.

use crate::keymap_policy::{MOD_ALT, MOD_CTRL, MOD_SHIFT};
use crate::user_keymap::{
    modifier_tokens, modifiers_from_host_bits, os_reserved, Binding, Context, KeyChord, KeyCode,
    KeymapDocument, KeymapError, Modifiers, NamedKey, Platform, Preset, Punctuation, ResolvedChord,
    KEYMAP_VERSION, MAX_ARGUMENT_BYTES, MAX_COMMAND_BYTES,
};

/// Every command the built-in presets name. Kept explicit so a preset typo is a
/// test failure, not a silently unknown command.
const PRESET_CATALOG: &[&str] = &[
    "Copy",
    "CopyToClipboard",
    "Cut",
    "Delete",
    "Exit",
    "ExtrudeCrv",
    "Grid",
    "Help",
    "Hide",
    "Join",
    "Mirror",
    "Move",
    "New",
    "Open",
    "Ortho",
    "Paste",
    "Plan",
    "PointsOff",
    "PointsOn",
    "Print",
    "Redo",
    "RedoView",
    "Rotate",
    "Save",
    "Scale",
    "SelAll",
    "SetDisplayMode",
    "Show",
    "Snap",
    "Undo",
    "UndoView",
];

fn chord(text: &str) -> KeyChord {
    KeyChord::parse(text).expect("chord")
}

fn binding(context: Context, chord_text: &str, command: &str) -> Binding {
    Binding::new(context, chord(chord_text), command)
}

fn doc(bindings: Vec<Binding>) -> KeymapDocument {
    KeymapDocument {
        version: KEYMAP_VERSION,
        name: "Test".to_string(),
        base: None,
        bindings,
    }
}

#[test]
fn chords_round_trip_through_canonical_text() {
    let cases = [
        ("Shift+D", "Shift+KeyD"),
        ("Primary+Z", "Primary+KeyZ"),
        ("ctrl+alt+Delete", "Ctrl+Alt+Delete"),
        ("Cmd+Shift+Z", "Shift+Meta+KeyZ"),
        ("F11", "F11"),
        ("Numpad7", "Numpad7"),
        ("Meta+[", "Meta+BracketLeft"),
        ("option+space", "Alt+Space"),
        ("Digit4", "Digit4"),
        ("1", "Digit1"),
    ];
    for (input, canonical) in cases {
        let parsed = chord(input);
        assert_eq!(parsed.text(), canonical, "input {input}");
        assert_eq!(chord(canonical), parsed, "re-parse {canonical}");
    }
}

#[test]
fn chord_parser_rejects_malformed_text() {
    for bad in [
        "",
        "   ",
        "Shift",
        "Shift+",
        "Hyper+X",
        "Shift+Shift+A",
        "Ctrl+NotAKey",
        "F99",
    ] {
        assert!(KeyChord::parse(bad).is_err(), "{bad} should be refused");
    }
    assert!(matches!(
        KeyChord::parse("Hyper+X"),
        Err(KeymapError::InvalidChord { .. })
    ));
}

#[test]
fn printable_keys_require_a_modifier_but_special_keys_do_not() {
    for bare in ["A", "1", "-", "Space"] {
        assert_eq!(
            chord(bare).validate_binding(),
            Err(KeymapError::BarePrintableKey {
                chord: chord(bare).text()
            }),
            "{bare}"
        );
    }
    for allowed in ["F5", "Delete", "Numpad7", "Shift+A", "Alt+G", "Primary+Z"] {
        assert!(chord(allowed).validate_binding().is_ok(), "{allowed}");
    }
}

#[test]
fn primary_resolves_to_command_on_macos_and_ctrl_elsewhere() {
    let primary = chord("Primary+Z");
    let mac = primary.resolve(Platform::MacOs);
    assert!(mac.meta && !mac.ctrl);
    let windows = primary.resolve(Platform::Windows);
    assert!(windows.ctrl && !windows.meta);
    let linux = primary.resolve(Platform::Linux);
    assert!(linux.ctrl && !linux.meta);

    // Literal Ctrl stays Control on macOS.
    let literal = chord("Ctrl+Z").resolve(Platform::MacOs);
    assert!(literal.ctrl && !literal.meta);

    // Primary and Ctrl collapse to one physical key on Windows.
    let both = chord("Primary+Ctrl+Z").resolve(Platform::Windows);
    assert!(both.ctrl && !both.meta);
}

#[test]
fn display_uses_macos_glyphs_and_platform_order() {
    assert_eq!(chord("Primary+Shift+Z").display(Platform::MacOs), "⇧⌘Z");
    assert_eq!(
        chord("Primary+Shift+Z").display(Platform::Windows),
        "Ctrl+Shift+Z"
    );
    assert_eq!(chord("Ctrl+Alt+Delete").display(Platform::MacOs), "⌃⌥Del");
    assert_eq!(
        chord("Ctrl+Alt+Delete").display(Platform::Linux),
        "Ctrl+Alt+Del"
    );
    assert_eq!(chord("F11").display(Platform::MacOs), "F11");
}

#[test]
fn keys_are_physical_positions_not_layout_characters() {
    assert_eq!(KeyCode::parse("Z"), KeyCode::parse("KeyZ"));
    assert_eq!(KeyCode::parse("z"), KeyCode::parse("KeyZ"));
    assert_eq!(KeyCode::parse("KeyZ"), Some(KeyCode::Letter(b'Z')));
    assert_eq!(
        KeyCode::parse(","),
        Some(KeyCode::Punctuation(Punctuation::Comma))
    );
    assert_eq!(
        KeyCode::parse("Esc"),
        Some(KeyCode::Named(NamedKey::Escape))
    );
    assert!(KeyCode::parse("KeyZZ").is_none());
}

#[test]
fn document_json_round_trips() {
    let original = Preset::BlenderLike.document().expect("preset");
    let text = original.to_json().expect("serialize");
    let parsed = KeymapDocument::from_json(&text).expect("parse");
    assert_eq!(parsed, original);
}

#[test]
fn document_parser_names_structural_errors() {
    assert!(matches!(
        KeymapDocument::from_json("not json"),
        Err(KeymapError::InvalidJson { .. })
    ));
    assert_eq!(
        KeymapDocument::from_json("[]"),
        Err(KeymapError::NotAnObject)
    );
    assert_eq!(
        KeymapDocument::from_json(r#"{"version":1,"bindings":[]}"#),
        Err(KeymapError::MissingField { field: "name" })
    );
    assert_eq!(
        KeymapDocument::from_json(r#"{"version":2,"name":"x","bindings":[]}"#),
        Err(KeymapError::UnsupportedVersion { found: 2 })
    );
    assert!(matches!(
        KeymapDocument::from_json(r#"{"version":1,"name":"x","bindings":[],"extra":true}"#),
        Err(KeymapError::UnknownField { .. })
    ));
    assert_eq!(
        KeymapDocument::from_json(r#"{"version":1,"name":"x","bindings":"nope"}"#),
        Err(KeymapError::WrongType {
            field: "bindings",
            expected: "an array"
        })
    );
    assert!(matches!(
        KeymapDocument::from_json(r#"{"version":1,"name":"x","base":"unknown","bindings":[]}"#),
        Err(KeymapError::InvalidPreset { .. })
    ));
}

#[test]
fn document_parser_names_binding_errors() {
    let bad_chord = r#"{"version":1,"name":"x","bindings":[{"context":"viewport","chord":"Nope+Q","command":"Move"}]}"#;
    assert!(matches!(
        KeymapDocument::from_json(bad_chord),
        Err(KeymapError::InvalidChord { .. })
    ));
    let bad_context = r#"{"version":1,"name":"x","bindings":[{"context":"nowhere","chord":"Alt+G","command":"Move"}]}"#;
    assert!(matches!(
        KeymapDocument::from_json(bad_context),
        Err(KeymapError::InvalidContext { .. })
    ));
    let bare = r#"{"version":1,"name":"x","bindings":[{"context":"viewport","chord":"G","command":"Move"}]}"#;
    assert!(matches!(
        KeymapDocument::from_json(bare),
        Err(KeymapError::BarePrintableKey { .. })
    ));
    let unknown_binding_field = r#"{"version":1,"name":"x","bindings":[{"context":"viewport","chord":"Alt+G","command":"Move","repeat":true}]}"#;
    assert!(matches!(
        KeymapDocument::from_json(unknown_binding_field),
        Err(KeymapError::UnknownField { .. })
    ));
}

#[test]
fn validate_checks_commands_against_the_registry_catalog() {
    let document = doc(vec![
        binding(Context::Viewport, "Alt+G", "Move"),
        binding(Context::Viewport, "Alt+R", "DoesNotExist"),
        Binding::new(Context::Viewport, chord("Alt+S"), ""),
    ]);
    let errors = document.validate(&["Move", "Rotate"]);
    assert!(errors.contains(&KeymapError::UnknownCommand {
        command: "DoesNotExist".to_string()
    }));
    assert!(errors.contains(&KeymapError::EmptyCommand));
    // Without a catalog only the structural errors remain.
    assert_eq!(document.validate(&[]), vec![KeymapError::EmptyCommand]);
}

#[test]
fn conflicts_are_per_context_and_per_platform() {
    let document = doc(vec![
        binding(Context::Viewport, "Primary+Z", "Move"),
        binding(Context::Viewport, "Meta+Z", "Rotate"),
        binding(Context::Global, "Primary+Z", "Scale"),
    ]);
    let mac = document.conflicts(Platform::MacOs);
    assert_eq!(mac.len(), 1, "{mac:?}");
    assert_eq!(mac[0].context, Context::Viewport);
    assert_eq!(mac[0].bindings, vec![0, 1]);
    // On Windows Primary is Ctrl and Meta is the Windows key: distinct chords.
    assert!(document.conflicts(Platform::Windows).is_empty());
    assert_eq!(
        document.conflicts_for(Platform::MacOs, Context::Viewport, chord("Cmd+Z")),
        vec![0, 1]
    );
    // A different context never conflicts with the viewport scope: the global
    // binding is the only index in its own scope.
    assert_eq!(
        document.conflicts_for(Platform::MacOs, Context::Global, chord("Primary+Z")),
        vec![2]
    );
}

#[test]
fn presets_are_valid_unique_and_free_of_reserved_chords() {
    for preset in Preset::ALL {
        let document = preset.document().expect("preset builds");
        assert_eq!(document.base, Some(preset));
        assert_eq!(document.name, preset.name());
        assert_eq!(
            document.validate(PRESET_CATALOG),
            Vec::new(),
            "{}",
            preset.id()
        );
        assert!(
            document.conflicts(Platform::MacOs).is_empty(),
            "{} has conflicts on macOS: {:?}",
            preset.id(),
            document.conflicts(Platform::MacOs)
        );
        assert!(
            document.conflicts(Platform::Windows).is_empty(),
            "{} has conflicts on Windows",
            preset.id()
        );
        for binding in &document.bindings {
            for platform in [Platform::MacOs, Platform::Windows, Platform::Linux] {
                let reserved = os_reserved(binding.chord, platform);
                // Primary+Q for Exit is the platform Quit convention itself.
                let conventional_exit =
                    binding.command == "Exit" && reserved == Some("the system Quit shortcut");
                assert!(
                    reserved.is_none() || conventional_exit,
                    "{} binds reserved {:?} on {}",
                    preset.id(),
                    binding.chord,
                    platform.id()
                );
            }
        }
    }
}

#[test]
fn blender_preset_matches_the_verified_blender_documentation() {
    let document = Preset::BlenderLike.document().expect("preset");
    let find = |command: &str| -> Vec<String> {
        document
            .bindings
            .iter()
            .filter(|binding| binding.command == command)
            .map(|binding| binding.chord.text())
            .collect()
    };
    // Verified on docs.blender.org: G/R/S transform, Shift+D duplicate,
    // Ctrl+J join, Ctrl+M mirror, H hide / Alt+H reveal, E extrude,
    // Numpad7 top view, Ctrl+Z undo, Shift+Ctrl+Z redo, Delete delete.
    assert_eq!(find("Move"), vec!["Alt+KeyG"]);
    assert_eq!(find("Rotate"), vec!["Alt+KeyR"]);
    assert_eq!(find("Scale"), vec!["Alt+KeyS"]);
    assert_eq!(find("Copy"), vec!["Shift+KeyD"]);
    assert_eq!(find("Join"), vec!["Primary+KeyJ"]);
    assert_eq!(find("Mirror"), vec!["Primary+Alt+KeyM"]);
    assert_eq!(find("Hide"), vec!["Shift+KeyH"]);
    assert_eq!(find("Show"), vec!["Alt+KeyH"]);
    assert_eq!(find("ExtrudeCrv"), vec!["Alt+KeyE"]);
    assert_eq!(find("Plan"), vec!["Numpad7"]);
    assert_eq!(find("Undo"), vec!["Primary+KeyZ"]);
    assert_eq!(find("Redo"), vec!["Primary+Shift+KeyZ"]);
    assert_eq!(find("Delete"), vec!["Delete"]);
}

#[test]
fn presets_are_switchable_by_id() {
    for preset in Preset::ALL {
        assert_eq!(Preset::parse(preset.id()), Some(preset));
        assert_eq!(
            Preset::parse(&preset.id().to_ascii_uppercase()),
            Some(preset)
        );
    }
    assert_eq!(Preset::parse("nope"), None);
}

#[test]
fn os_reserved_flags_known_system_chords_per_platform() {
    assert!(os_reserved(chord("Primary+Q"), Platform::MacOs).is_some());
    assert!(os_reserved(chord("Cmd+Tab"), Platform::MacOs).is_some());
    assert!(os_reserved(chord("Cmd+Space"), Platform::MacOs).is_some());
    assert!(os_reserved(chord("Alt+F4"), Platform::Windows).is_some());
    assert!(os_reserved(chord("Alt+F4"), Platform::Linux).is_some());
    assert_eq!(os_reserved(chord("Alt+G"), Platform::MacOs), None);
    // Cmd+Q is not reserved on Windows, where Meta is the Windows key.
    assert_eq!(os_reserved(chord("Primary+Q"), Platform::Windows), None);
}

#[test]
fn unassigned_and_conflicting_filters_use_the_registry_catalog() {
    let catalog = ["Move", "Rotate", "Scale"];
    let document = doc(vec![
        binding(Context::Viewport, "Alt+G", "Move"),
        binding(Context::Viewport, "Alt+G", "Rotate"),
    ]);
    assert_eq!(document.unassigned(&catalog), vec!["Scale"]);
    assert_eq!(
        document.conflicting_commands(Platform::MacOs),
        vec![("Move".to_string(), 1), ("Rotate".to_string(), 1)]
    );
    // Alt+G is not platform-mapped, so the conflict is the same everywhere.
    assert_eq!(
        document.conflicting_commands(Platform::Windows),
        vec![("Move".to_string(), 1), ("Rotate".to_string(), 1)]
    );
}

#[test]
fn host_modifier_bits_map_to_the_abstract_model() {
    let modifiers = modifiers_from_host_bits(MOD_CTRL | MOD_SHIFT);
    assert_eq!(
        modifiers,
        Modifiers {
            primary: true,
            ctrl: false,
            alt: false,
            shift: true,
            meta: false,
        }
    );
    let alt = modifiers_from_host_bits(MOD_ALT);
    assert!(alt.alt && !alt.shift && !alt.primary);
    assert_eq!(modifier_tokens(Platform::MacOs), vec!["⌃", "⌥", "⇧", "⌘"]);
    assert_eq!(
        modifier_tokens(Platform::Windows),
        vec!["Ctrl", "Alt", "Shift", "Meta"]
    );
}

#[test]
fn text_and_binding_limits_are_enforced() {
    let long_name = "x".repeat(200);
    let document = KeymapDocument {
        version: KEYMAP_VERSION,
        name: long_name,
        base: None,
        bindings: vec![binding(Context::Viewport, "Alt+G", "Move")],
    };
    assert!(document
        .validate(&[])
        .contains(&KeymapError::TextTooLong { field: "name" }));
    let long_arguments =
        Binding::new(Context::Viewport, chord("Alt+G"), "Move").with_arguments("a".repeat(5000));
    let document = doc(vec![long_arguments]);
    assert!(document
        .validate(&[])
        .contains(&KeymapError::TextTooLong { field: "arguments" }));
}

#[test]
fn exported_json_is_stable() {
    let document = KeymapDocument {
        version: KEYMAP_VERSION,
        name: "T".to_string(),
        base: None,
        bindings: vec![binding(Context::Viewport, "Shift+D", "Copy")],
    };
    let expected = "{\n  \"base\": null,\n  \"bindings\": [\n    {\n      \"arguments\": null,\n      \"chord\": \"Shift+KeyD\",\n      \"command\": \"Copy\",\n      \"context\": \"viewport\"\n    }\n  ],\n  \"name\": \"T\",\n  \"version\": 1\n}";
    assert_eq!(document.to_json().expect("serialize"), expected);
}

#[test]
fn host_event_names_follow_the_host_event_table() {
    assert_eq!(KeyCode::parse("Z").expect("Z").host_event(), "Z");
    assert_eq!(KeyCode::parse("4").expect("4").host_event(), "4");
    assert_eq!(KeyCode::parse("F11").expect("F11").host_event(), "F11");
    assert_eq!(
        KeyCode::parse("Numpad7").expect("Numpad7").host_event(),
        "NUMPAD_7"
    );
    assert_eq!(
        KeyCode::parse("Delete").expect("Delete").host_event(),
        "DEL"
    );
    assert_eq!(KeyCode::parse("Enter").expect("Enter").host_event(), "RET");
    assert_eq!(KeyCode::parse("[").expect("[").host_event(), "LEFT_BRACKET");
}

#[test]
fn host_shortcuts_resolve_primary_per_platform() {
    let document = Preset::BlenderLike.document().expect("preset");
    let mac = document.to_host_shortcuts(Platform::MacOs).expect("mac");
    let undo = mac.iter().find(|s| s.command == "Undo").expect("undo");
    assert_eq!(undo.chord.key, KeyCode::Letter(b'Z'));
    assert!(undo.chord.meta);
    assert_eq!(undo.chord.host_mod_bits(), crate::keymap_policy::MOD_OSKEY);
    let windows = document.to_host_shortcuts(Platform::Windows).expect("win");
    let undo = windows.iter().find(|s| s.command == "Undo").expect("undo");
    assert!(undo.chord.ctrl);
    assert_eq!(undo.chord.host_mod_bits(), crate::keymap_policy::MOD_CTRL);
}

#[test]
fn host_shortcuts_are_sorted_by_context_then_chord() {
    let mut document = doc(vec![]);
    document
        .add(binding(Context::ActiveCommand, "Alt+Z", "Second"))
        .expect("add");
    document
        .add(binding(Context::Global, "Alt+Z", "First"))
        .expect("add");
    document
        .add(binding(Context::Viewport, "Alt+A", "Third"))
        .expect("add");
    let shortcuts = document.to_host_shortcuts(Platform::Linux).expect("host");
    let commands: Vec<&str> = shortcuts.iter().map(|s| s.command.as_str()).collect();
    assert_eq!(commands, vec!["First", "Third", "Second"]);
}

#[test]
fn host_shortcuts_refuse_a_bare_printable_document() {
    let document = doc(vec![Binding::new(Context::Viewport, chord("G"), "Move")]);
    assert!(matches!(
        document.to_host_shortcuts(Platform::Linux),
        Err(KeymapError::BarePrintableKey { .. })
    ));
}

#[test]
fn edit_helpers_add_reassign_and_remove() {
    let mut document = doc(vec![]);
    document
        .add(binding(Context::Viewport, "Alt+G", "Move"))
        .expect("add");
    assert!(matches!(
        document.add(binding(Context::Viewport, "G", "Bad")),
        Err(KeymapError::BarePrintableKey { .. })
    ));
    assert_eq!(document.reassign(0, chord("Alt+R")), Ok(()));
    assert_eq!(document.bindings[0].chord, chord("Alt+R"));
    assert_eq!(
        document.reassign(9, chord("Alt+S")),
        Err(KeymapError::BindingIndex { index: 9 })
    );
    assert!(document.remove(0).is_some());
    assert!(document.remove(0).is_none());
}

#[test]
fn edit_helpers_refuse_what_the_parser_would_reject() {
    let mut document = doc(vec![]);
    document
        .add(binding(Context::Global, "Alt+G", "Move"))
        .expect("add a valid binding");
    let json = document.to_json().expect("serialize");
    assert_eq!(KeymapDocument::from_json(&json).expect("parse"), document);

    // Without the shared validation these all succeed; the saved document then
    // fails its own from_json.
    let long_command = Binding::new(
        Context::Global,
        chord("Alt+H"),
        "x".repeat(MAX_COMMAND_BYTES + 1),
    );
    assert_eq!(
        document.add(long_command),
        Err(KeymapError::TextTooLong { field: "command" })
    );
    assert!(matches!(
        document.add(Binding::new(Context::Global, chord("Alt+J"), "Mo\u{7}ve")),
        Err(KeymapError::InvalidCommandText { .. })
    ));
    let long_arguments = binding(Context::Global, "Alt+K", "Move")
        .with_arguments("a".repeat(MAX_ARGUMENT_BYTES + 1));
    assert_eq!(
        document.add(long_arguments),
        Err(KeymapError::TextTooLong { field: "arguments" })
    );
    assert!(matches!(
        document.add(binding(Context::Global, "Alt+L", "Move").with_arguments("a\u{7}")),
        Err(KeymapError::InvalidCommandText { .. })
    ));

    // reassign validates the whole resulting binding, not only the chord.
    let mut invalid = doc(vec![Binding::new(
        Context::Global,
        chord("Alt+R"),
        "Mo\u{7}ve",
    )]);
    assert!(matches!(
        invalid.reassign(0, chord("Alt+S")),
        Err(KeymapError::InvalidCommandText { .. })
    ));
    assert_eq!(invalid.bindings[0].chord, chord("Alt+R"));
}

#[test]
fn host_shortcuts_flag_os_reserved_chords() {
    // The default preset's Primary+Q is Exit: Cmd+Q on macOS is the system
    // Quit convention, so it must stay registerable but flagged.
    let document = Preset::NarwhalDefault.document().expect("preset");
    let mac = document.to_host_shortcuts(Platform::MacOs).expect("mac");
    let exit = mac.iter().find(|s| s.command == "Exit").expect("exit");
    assert_eq!(exit.os_reserved, Some("the system Quit shortcut"));
    let undo = mac.iter().find(|s| s.command == "Undo").expect("undo");
    assert_eq!(undo.os_reserved, None);

    let windows = document.to_host_shortcuts(Platform::Windows).expect("win");
    let exit = windows.iter().find(|s| s.command == "Exit").expect("exit");
    assert_eq!(exit.os_reserved, None);

    let mut document = doc(vec![]);
    document
        .add(binding(Context::Global, "Alt+F4", "Exit"))
        .expect("add");
    let windows = document.to_host_shortcuts(Platform::Windows).expect("win");
    assert_eq!(
        windows[0].os_reserved,
        Some("the system Close Window shortcut")
    );
    let linux = document.to_host_shortcuts(Platform::Linux).expect("linux");
    assert_eq!(
        linux[0].os_reserved,
        Some("the system Close Window shortcut")
    );
}

/// A recorded press is saved with Primary for Ctrl (Cmd on macOS) and resolves back to
/// exactly the keys that were pressed, on the platform they were pressed on.
#[test]
fn a_recorded_press_resolves_back_to_itself() {
    for platform in [Platform::MacOs, Platform::Windows, Platform::Linux] {
        for bits in 0..16u8 {
            let pressed = ResolvedChord {
                ctrl: bits & 1 != 0,
                alt: bits & 2 != 0,
                shift: bits & 4 != 0,
                meta: bits & 8 != 0,
                key: KeyCode::Letter(b'K'),
            };
            let saved = KeyChord::from_pressed(pressed, platform);
            assert_eq!(saved.resolve(platform), pressed, "{platform:?} {bits}");
            assert_eq!(KeyChord::parse(&saved.text()), Ok(saved));
        }
    }
    let ctrl_k = chord("Ctrl+K").resolve(Platform::Windows);
    assert_eq!(
        KeyChord::from_pressed(ctrl_k, Platform::Windows),
        chord("Primary+K")
    );
    assert_eq!(
        KeyChord::from_pressed(ctrl_k, Platform::MacOs),
        chord("Ctrl+K")
    );
}

/// The Narwhal Default keymap has every shortcut the app runs without a keymap.
#[test]
fn the_default_keymap_has_every_built_in_shortcut() {
    use crate::keymap_policy::{MOD_ALT, MOD_CTRL, MOD_SHIFT, SHORTCUTS};
    let keymap = Preset::NarwhalDefault.document().unwrap();
    let mut seen = 0;
    for s in SHORTCUTS.iter() {
        let (Some(command), "narwhal.run_command") = (s.command, s.idname) else {
            continue;
        };
        let mut text = String::new();
        for (bit, name) in [
            (MOD_CTRL, "Primary+"),
            (MOD_ALT, "Alt+"),
            (MOD_SHIFT, "Shift+"),
        ] {
            if s.mods & bit != 0 {
                text += name;
            }
        }
        text += if s.key == "DEL" { "Delete" } else { s.key };
        let wanted = chord(&text);
        assert!(
            keymap
                .bindings
                .iter()
                .any(|b| b.chord == wanted && b.line() == command),
            "{text} runs {command}"
        );
        seen += 1;
    }
    assert!(seen >= 20, "{seen} shortcuts compared");
}
