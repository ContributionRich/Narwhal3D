//! OURS (owner decision 2026-12-29): at a free-text NAME step a typed letter or word
//! is the name, never an option's activation letter or abbreviation; the full option
//! word and `Option=value` still choose the option. Elsewhere letters stay shortcuts.
use narwhal_command_core::protocol::{
    free_name_prompt, Arg, Context, Descriptor, Next, OptionKind, OptionSpec, Protocol, StepKind,
    Value,
};
use std::sync::Arc;

fn proto(label: &str, kind: StepKind) -> Protocol {
    Protocol::new(Arc::new(Descriptor {
        name: "Probe".into(),
        steps: vec![(label.into(), kind)],
        variable_points: false,
        options: vec![OptionSpec {
            name: "AppendCounter".into(),
            kind: OptionKind::Toggle,
            default: Some(Value::Bool(false)),
        }],
        preselect_names: 0,
        cancel_on_empty_set: false,
        silent_empty_cancel: false,
        mode_switches: Vec::new(),
        step_options: Vec::new(),
    }))
}

fn counter(p: &Protocol) -> bool {
    matches!(p.option_value("AppendCounter"), Some(Value::Bool(true)))
}

#[test]
fn a_letter_or_abbreviation_at_a_name_step_is_the_name() {
    let ctx = Context::default();
    for typed in ["A", "a", "Append", "app"] {
        let mut p = proto("New object name", StepKind::Text);
        p.begin(&ctx);
        assert!(!p.matches_any_option(typed), "{typed}");
        let s = p.feed_text(typed, &ctx);
        assert_eq!(s.next, Next::Execute, "{typed}");
        assert_eq!(p.args, vec![Arg::Text(typed.into())], "{typed}");
        assert!(!counter(&p), "{typed}");
    }
    // The full word and Option=value still choose the option.
    let mut p = proto("New object name", StepKind::Text);
    p.begin(&ctx);
    assert_eq!(p.feed_text("appendcounter", &ctx).next, Next::Continue);
    assert!(counter(&p));
    assert_eq!(p.feed_text("AppendCounter=No", &ctx).next, Next::Continue);
    assert!(!counter(&p));
}

#[test]
fn letters_stay_shortcuts_at_other_prompts() {
    let ctx = Context::default();
    let mut p = proto("Accept", StepKind::Text);
    p.begin(&ctx);
    assert_eq!(p.feed_text("a", &ctx).next, Next::Continue);
    assert!(counter(&p));
}

#[test]
fn name_prompts_are_recognised_by_their_words() {
    for p in [
        "New object name ( AppendCounter=No ):",
        "Name of the new layer (Enter to end) ( Rename  Current  Delete ):",
        "Select group or type its name ( Copy=No ):",
        "Block definition name <Block 01>:",
        "New text <Hello>:",
        "Text key <All keys>:",
        "Text:",
    ] {
        assert!(free_name_prompt(p), "{p}");
    }
    for p in [
        "-NamedView ( Save  Restore  Delete  Rename  List ):",
        "Text height <1>:",
        "Start of line ( BothSides=No  Normal ):",
        "Accept ( Yes  No ):",
    ] {
        assert!(!free_name_prompt(p), "{p}");
    }
}
