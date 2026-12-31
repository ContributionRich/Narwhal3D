//! Typed `Units` -- today's command-line route (narwhal3d/commands.py `UnitsCmd`).
//!
//! MEASURED (UnitsCmd): `Model units <current>:` with `AbsoluteTolerance`; Enter keeps the
//! unit (a tolerance-only change); a changed unit on a non-empty model asks
//! `Model units change from <old> to <new>, scale model by <f>? <Yes>:` (Enter = Yes).
//! Scaling also scales the tolerance unless one was typed (model.py `set_unit_system`).
//! Units are parsed by Rust `narwhal_pure_core::unit_ops` (today's parser).
//! `CustomUnits` (`Custom`) asks `Meters per custom unit[ <current>]:` (Enter keeps the
//! current custom scale) and `Name` names it; both are stored by `set_unit_system` and
//! written into the `.3dm` unit fields on save.

use super::docstate::DocPrompt;
use super::measure::fmt_g;
use super::App;
use super::Changed;
use narwhal_host_document::CUSTOM_UNITS;
use narwhal_pure_core::numparse::UNIT_SYSTEM_MM;
use narwhal_pure_core::unit_ops::{narwhal_pure_core_unit_ops_parse, AMBIGUOUS, EMPTY, OK};

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum UnitsAsk {
    /// `Model units <current>:`; `tol`: a typed AbsoluteTolerance; `cname`: a typed Name.
    Unit {
        current: String,
        tol: Option<f64>,
        cname: Option<String>,
    },
    /// `Meters per custom unit[ <current>]:`.
    Meters {
        current: Option<f64>,
        tol: Option<f64>,
        cname: Option<String>,
    },
    /// The scale question.
    Scale {
        prompt: String,
        units: u32,
        name: String,
        factor: f64,
        tol: Option<f64>,
        custom: Option<(f64, Option<String>)>,
    },
}

impl UnitsAsk {
    pub(super) fn prompt(&self) -> String {
        match self {
            UnitsAsk::Unit { current, .. } => {
                format!("Model units <{current}>: ( AbsoluteTolerance )")
            }
            UnitsAsk::Meters {
                current: Some(m), ..
            } => {
                format!("Meters per custom unit <{}>:", fmt_g(*m, 10))
            }
            UnitsAsk::Meters { current: None, .. } => "Meters per custom unit:".into(),
            UnitsAsk::Scale { prompt, .. } => prompt.clone(),
        }
    }
}

enum Step {
    Ask(UnitsAsk),
    Done(String),
}

/// today's `units.parse_unit`: canonical name, or the app's ValueError text.
pub(crate) fn parse_unit(text: &str) -> Result<String, String> {
    let bytes = text.as_bytes();
    let (mut id, mut mask, mut raw_len) = (0u32, 0u32, 0usize);
    let mut raw = vec![0u8; bytes.len().max(1)];
    // SAFETY: valid, disjoint buffers; `raw` holds at least the input length.
    let status = unsafe {
        narwhal_pure_core_unit_ops_parse(
            bytes.as_ptr(),
            bytes.len(),
            &mut id,
            &mut mask,
            raw.as_mut_ptr(),
            raw.len(),
            &mut raw_len,
        )
    };
    let name = |i: usize| {
        if i == 24 {
            "CustomUnits"
        } else {
            UNIT_SYSTEM_MM[i].0
        }
    };
    let typed = String::from_utf8_lossy(&raw[..raw_len.min(raw.len())]).into_owned();
    let all = || (0..25).map(name).collect::<Vec<_>>().join(", ");
    match status {
        OK => Ok(name(id as usize).to_string()),
        EMPTY => Err("no unit given".into()),
        AMBIGUOUS => Err(format!(
            "'{typed}' is ambiguous: {}",
            (0..25)
                .filter(|j| mask & (1 << j) != 0)
                .map(name)
                .collect::<Vec<_>>()
                .join(", ")
        )),
        _ => Err(format!("unknown unit system '{typed}'; valid: {}", all())),
    }
}

/// DERIVED: openNURBS `ON::LengthUnitSystem` codes by today's canonical names.
const CODES: [(&str, u32); 24] = [
    ("Microns", 1),
    ("Millimeters", 2),
    ("Centimeters", 3),
    ("Meters", 4),
    ("Kilometers", 5),
    ("Microinches", 6),
    ("Mils", 7),
    ("Inches", 8),
    ("Feet", 9),
    ("Miles", 10),
    ("Angstroms", 12),
    ("Nanometers", 13),
    ("Decimeters", 14),
    ("Dekameters", 15),
    ("Hectometers", 16),
    ("Megameters", 17),
    ("Gigameters", 18),
    ("Yards", 19),
    ("PrinterPoints", 20),
    ("PrinterPicas", 21),
    ("NauticalMiles", 22),
    ("AstronomicalUnits", 23),
    ("LightYears", 24),
    ("Parsecs", 25),
];

pub(super) fn unit_code(name: &str) -> Option<u32> {
    CODES.iter().find(|(n, _)| *n == name).map(|(_, c)| *c)
}

/// The name of an openNURBS unit code (CustomUnits 11, else "None").
pub(super) fn code_name(code: u32) -> &'static str {
    match code {
        11 => "CustomUnits",
        c => CODES
            .iter()
            .find(|(_, k)| *k == c)
            .map_or("None", |(n, _)| n),
    }
}

fn yes_no(s: &str) -> Option<bool> {
    match s.to_ascii_lowercase().as_str() {
        "" | "y" | "yes" | "true" => Some(true),
        "n" | "no" | "false" => Some(false),
        _ => None,
    }
}

impl App {
    /// `Units [unit] [AbsoluteTolerance=v] [Yes|No]` typed, or `-Units`: answers what is
    /// given and asks for the rest on the command line. Returns "" (the prompt is shown).
    pub(super) fn units_typed(&mut self, rest: &str) -> String {
        let Some((code, _)) = self.history.authority.as_ref().map(|a| a.doc.units()) else {
            return "Units: no document".into();
        };
        let current = code_name(code).to_string();
        let ask = UnitsAsk::Unit {
            current,
            tol: None,
            cname: None,
        };
        if rest.trim().is_empty() {
            self.doc_prompt = Some(DocPrompt::Units(ask));
            self.ask_states();
            return String::new();
        }
        self.units_feed(ask, rest);
        String::new()
    }

    /// A typed answer to the waiting Units prompt.
    pub(super) fn units_input(&mut self, ask: UnitsAsk, line: &str) -> Changed {
        self.units_feed(ask, line)
    }

    fn units_feed(&mut self, mut ask: UnitsAsk, line: &str) -> Changed {
        let mut words: Vec<String> = line.split_whitespace().map(str::to_string).collect();
        if words.is_empty() {
            words.push(String::new());
        }
        let mut i = 0;
        while i < words.len() {
            let mut w = words[i].clone();
            // "AbsoluteTolerance 0.01" as well as "AbsoluteTolerance=0.01".
            if w.eq_ignore_ascii_case("AbsoluteTolerance") || w.eq_ignore_ascii_case("Name") {
                if let Some(v) = words.get(i + 1) {
                    w = format!("{w}={v}");
                    i += 1;
                }
            }
            i += 1;
            match self.units_step(ask, &w) {
                Step::Ask(next) => ask = next,
                Step::Done(msg) => {
                    self.doc_prompt = None;
                    self.hud.cmd.message(msg);
                    self.sync();
                    return Changed {
                        redraw: true,
                        geometry: true,
                        upload: true,
                    };
                }
            }
        }
        self.doc_prompt = Some(DocPrompt::Units(ask));
        self.ask_states();
        Changed {
            redraw: true,
            ..Default::default()
        }
    }

    fn units_step(&mut self, ask: UnitsAsk, w: &str) -> Step {
        let (code, tolerance, count) = match self.history.authority.as_ref() {
            Some(a) => {
                let (u, t) = a.doc.units();
                (u, t, a.doc.objects().count())
            }
            None => return Step::Done("Units: no document".into()),
        };
        match ask {
            UnitsAsk::Unit {
                current,
                tol,
                cname,
            } => {
                if let Some((k, v)) = w.split_once('=') {
                    if k.eq_ignore_ascii_case("Name") {
                        // commands.py UnitsCmd.on_option_set: validated by Rust, kept on refusal.
                        use narwhal_pure_core::units_layer_states::plan_custom_unit_name;
                        let cname = match plan_custom_unit_name(true, false, Some(v), None) {
                            Ok(n) => n.map(str::to_owned).or(cname),
                            Err(e) => {
                                let msg = narwhal_host_document::custom_unit_name_message(e);
                                self.hud.cmd.message(format!("Units: {msg}"));
                                cname
                            }
                        };
                        return Step::Ask(UnitsAsk::Unit {
                            current,
                            tol,
                            cname,
                        });
                    }
                    if !k.eq_ignore_ascii_case("AbsoluteTolerance") {
                        self.hud.cmd.message(format!("Unknown option \"{k}\""));
                        return Step::Ask(UnitsAsk::Unit {
                            current,
                            tol,
                            cname,
                        });
                    }
                    match v.trim().parse::<f64>() {
                        Ok(t) if t > 0.0 && t.is_finite() => {
                            return Step::Ask(UnitsAsk::Unit {
                                current,
                                tol: Some(t),
                                cname,
                            })
                        }
                        _ => {
                            self.hud
                                .cmd
                                .message("Units: the absolute tolerance must be greater than zero");
                            return Step::Ask(UnitsAsk::Unit {
                                current,
                                tol,
                                cname,
                            });
                        }
                    }
                }
                // Enter keeps the unit (a tolerance-only change).
                let new = if w.is_empty() {
                    current.clone()
                } else {
                    match parse_unit(w) {
                        Ok(n) => n,
                        Err(e) => {
                            self.hud.cmd.message(format!("Units: {e}"));
                            return Step::Ask(UnitsAsk::Unit {
                                current,
                                tol,
                                cname,
                            });
                        }
                    }
                };
                if cname.is_some() && new != "CustomUnits" {
                    self.hud
                        .cmd
                        .message("Units: custom unit Name is only valid with CustomUnits");
                    return Step::Ask(UnitsAsk::Unit {
                        current,
                        tol,
                        cname,
                    });
                }
                if new == "CustomUnits" {
                    let current = self.current_custom_scale();
                    return Step::Ask(UnitsAsk::Meters {
                        current: if code == CUSTOM_UNITS { current } else { None },
                        tol,
                        cname,
                    });
                }
                let Some(units) = unit_code(&new) else {
                    return Step::Done(format!("Units: {new} is not a unit system"));
                };
                if units == code {
                    return match tol {
                        None => Step::Done(format!("Model Units = {new} (unchanged)")),
                        Some(t) => Step::Done(self.units_apply(units, &new, false, 1.0, t)),
                    };
                }
                let factor = narwhal_host_document::Document::unit_scale(code, units).ok();
                match factor {
                    Some(f) if count > 0 => Step::Ask(UnitsAsk::Scale {
                        prompt: format!(
                            "Model units change from {current} to {new}, scale model by {}? <Yes>:",
                            fmt_g(f, 10)
                        ),
                        units,
                        name: new,
                        factor: f,
                        tol,
                        custom: None,
                    }),
                    _ => Step::Done(self.units_apply(
                        units,
                        &new,
                        false,
                        1.0,
                        tol.unwrap_or(tolerance),
                    )),
                }
            }
            UnitsAsk::Meters {
                current,
                tol,
                cname,
            } => {
                let raw = if w.is_empty() {
                    current.map(|m| format!("{m:?}")).unwrap_or_default()
                } else {
                    w.to_string()
                };
                let parsed = raw
                    .trim()
                    .parse::<f64>()
                    .or_else(|_| narwhal_command_core::text::parse_number(raw.trim(), "mm"))
                    .map_err(|_| format!("invalid custom unit scale '{}'", raw.trim()))
                    .and_then(|m| {
                        narwhal_host_document::custom_unit_scale_mm(m)
                            .map(|_| m)
                            .map_err(|e| e.message().to_string())
                    });
                let meters = match parsed {
                    Ok(m) => m,
                    Err(e) => {
                        self.hud.cmd.message(format!("Units: {e}"));
                        return Step::Ask(UnitsAsk::Meters {
                            current,
                            tol,
                            cname,
                        });
                    }
                };
                self.custom_units_next(code, tolerance, count, meters, tol, cname)
            }
            UnitsAsk::Scale {
                prompt,
                units,
                name,
                factor,
                tol,
                custom,
            } => match yes_no(w) {
                Some(scale) => {
                    // model.py: scaling keeps the tolerance's physical size.
                    let t = tol.unwrap_or(if scale { tolerance * factor } else { tolerance });
                    match custom {
                        Some((m, cname)) => Step::Done(self.custom_units_apply(m, cname, scale, t)),
                        None => Step::Done(self.units_apply(units, &name, scale, factor, t)),
                    }
                }
                None => {
                    self.hud.cmd.message("Units: answer Yes or No");
                    Step::Ask(UnitsAsk::Scale {
                        prompt,
                        units,
                        name,
                        factor,
                        tol,
                        custom,
                    })
                }
            },
        }
    }

    /// The document's valid custom scale (None: not custom, none stored, or corrupt).
    fn current_custom_scale(&self) -> Option<f64> {
        let a = self.history.authority.as_ref()?;
        a.doc.custom_unit_scale().ok().flatten()
    }

    /// After the custom scale is known: unchanged, the scale question, or apply
    /// (commands.py `UnitsCmd.execute` / `_apply`).
    fn custom_units_next(
        &mut self,
        code: u32,
        tolerance: f64,
        count: usize,
        meters: f64,
        tol: Option<f64>,
        cname: Option<String>,
    ) -> Step {
        let Some(a) = self.history.authority.as_ref() else {
            return Step::Done("Units: no document".into());
        };
        let old_custom = a.doc.custom_unit_scale();
        let stored_name = a.doc.custom_unit_name();
        let old = code_name(code);
        let changed =
            code != CUSTOM_UNITS || old_custom.as_ref().map_or(true, |c| *c != Some(meters));
        let renamed = cname.is_some() && cname != stored_name;
        if !changed && !renamed && tol.is_none() {
            return Step::Done(format!(
                "Model Units = CustomUnits ({} m/unit) (unchanged)",
                fmt_g(meters, 10)
            ));
        }
        let old_mm = if code == CUSTOM_UNITS {
            old_custom.ok().flatten().map(|m| m * 1000.0)
        } else {
            narwhal_host_document::Document::unit_scale(code, 2).ok()
        };
        match old_mm {
            Some(old_mm) if changed && count > 0 => {
                let factor = old_mm / (meters * 1000.0);
                Step::Ask(UnitsAsk::Scale {
                    prompt: format!(
                        "Model units change from {old} to CustomUnits, scale model by {}? <Yes>:",
                        fmt_g(factor, 10)
                    ),
                    units: CUSTOM_UNITS,
                    name: "CustomUnits".into(),
                    factor,
                    tol,
                    custom: Some((meters, cname)),
                })
            }
            _ => {
                Step::Done(self.custom_units_apply(meters, cname, false, tol.unwrap_or(tolerance)))
            }
        }
    }

    fn custom_units_apply(
        &mut self,
        meters: f64,
        cname: Option<String>,
        scale: bool,
        tol: f64,
    ) -> String {
        match self.commit_units_custom(CUSTOM_UNITS, scale, Some(meters), cname.as_deref(), tol) {
            Ok(f) => {
                let name = self
                    .history
                    .authority
                    .as_ref()
                    .and_then(|a| a.doc.custom_unit_name())
                    .unwrap_or_else(|| "CustomUnits".into());
                let mut msg = format!(
                    "Model units and tolerances modified. Model Units = {name} ({} m/unit), \
                     absolute tolerance {}",
                    fmt_g(meters, 10),
                    fmt_g(tol, 10)
                );
                if f != 1.0 {
                    msg += &format!(" (model scaled by {})", fmt_g(f, 10));
                }
                msg
            }
            Err(e) => format!("Units: {e}"),
        }
    }

    fn units_apply(&mut self, units: u32, name: &str, scale: bool, _f: f64, tol: f64) -> String {
        match self.commit_units(units, scale, tol) {
            Ok(f) => {
                let mut msg = format!(
                    "Model units and tolerances modified. Model Units = {name}, \
                     absolute tolerance {}",
                    fmt_g(tol, 10)
                );
                if f != 1.0 {
                    msg += &format!(" (model scaled by {})", fmt_g(f, 10));
                }
                msg
            }
            Err(e) => format!("Units: {e}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{last, typed};
    use super::*;
    use crate::document::Document;
    use crate::render::Mode;
    use crate::Scene;

    fn app() -> App {
        App::new(
            Scene::new(Document::default(), 10.0, 10.0),
            Mode::Shaded,
            800,
        )
    }

    fn units(a: &App) -> (u32, f64) {
        a.history.authority.as_ref().unwrap().doc.units()
    }

    #[test]
    fn parser_matches_todays_aliases_and_errors() {
        assert_eq!(parse_unit("in").unwrap(), "Inches");
        assert_eq!(parse_unit("mm").unwrap(), "Millimeters");
        assert_eq!(parse_unit("Nautical mile").unwrap(), "NauticalMiles");
        assert!(parse_unit("me")
            .unwrap_err()
            .contains("is ambiguous: Meters, Megameters"));
        assert!(parse_unit("zz")
            .unwrap_err()
            .starts_with("unknown unit system 'zz'"));
    }

    #[test]
    fn typed_units_scale_question_yes_no_and_tolerance_only() {
        let mut a = app();
        typed(&mut a, "Box\n0,0,0\n10,10,0\n10\n");
        assert_eq!(units(&a).0, 2);
        let tol = units(&a).1;
        let before = a.scene.doc.objects.len();
        assert!(before > 0);
        // Asked on the command line, with today's question and default.
        typed(&mut a, "Units\nin\n");
        assert_eq!(
            last(&a),
            "Model units change from Millimeters to Inches, scale model by 0.03937007874? <Yes>:"
        );
        typed(&mut a, "\n");
        assert_eq!(units(&a).0, 8);
        assert!((units(&a).1 - tol / 25.4).abs() < 1e-15, "tolerance scaled");
        assert!(
            last(&a).ends_with("(model scaled by 0.03937007874)"),
            "{}",
            last(&a)
        );
        // One Undo step restores both.
        typed(&mut a, "Undo\n");
        assert_eq!(units(&a), (2, tol));
        // No keeps the numbers and the tolerance.
        typed(&mut a, "Units Feet No\n");
        assert_eq!(units(&a), (9, tol));
        assert!(!last(&a).contains("scaled"), "{}", last(&a));
        // Enter keeps the unit: a tolerance-only change; nothing at all: unchanged.
        typed(&mut a, "-Units AbsoluteTolerance=0.5\n\n");
        assert_eq!(units(&a), (9, 0.5));
        typed(&mut a, "Units ft\n");
        assert_eq!(last(&a), "Model Units = Feet (unchanged)");
        // Bad answers re-ask; Esc cancels.
        typed(&mut a, "Units zz\n");
        assert!(a.doc_prompt.is_some());
        typed(&mut a, "\u{1b}");
        assert_eq!(last(&a), "Units cancelled");
        assert_eq!(units(&a).0, 9);
    }

    fn custom(a: &App) -> (Option<f64>, Option<String>) {
        let d = &a.history.authority.as_ref().unwrap().doc;
        (d.custom_unit_scale().unwrap(), d.custom_unit_name())
    }

    #[test]
    fn typed_custom_units_scale_name_prompt_and_undo() {
        let mut a = app();
        typed(&mut a, "Box\n0,0,0\n10,10,0\n10\n");
        let tol = units(&a).1;
        // A Name with a fixed unit is refused and re-asks.
        typed(&mut a, "Units Name=cubit in\n");
        assert_eq!(last(&a), "Model units <Millimeters>: ( AbsoluteTolerance )");
        typed(&mut a, "\u{1b}");
        // Custom asks metres per unit (no default from a fixed unit), then the scale question.
        typed(&mut a, "Units Name cubit Custom\n");
        assert_eq!(last(&a), "Meters per custom unit:");
        typed(&mut a, "-2\n");
        assert_eq!(last(&a), "Meters per custom unit:", "a bad scale re-asks");
        typed(&mut a, "0.5\n");
        assert_eq!(
            last(&a),
            "Model units change from Millimeters to CustomUnits, scale model by 0.002? <Yes>:"
        );
        typed(&mut a, "\n");
        assert_eq!(units(&a).0, 11);
        assert_eq!(custom(&a), (Some(0.5), Some("cubit".into())));
        assert!((units(&a).1 - tol * 0.002).abs() < 1e-18);
        assert_eq!(
            last(&a),
            "Model units and tolerances modified. Model Units = cubit (0.5 m/unit), \
             absolute tolerance 2e-05 (model scaled by 0.002)"
        );
        // Enter keeps the current custom scale: unchanged.
        typed(&mut a, "Units Custom\n");
        assert_eq!(last(&a), "Meters per custom unit <0.5>:");
        typed(&mut a, "\n");
        assert_eq!(
            last(&a),
            "Model Units = CustomUnits (0.5 m/unit) (unchanged)"
        );
        // One Undo restores the fixed unit and drops the custom metadata.
        typed(&mut a, "Undo\n");
        assert_eq!(units(&a), (2, tol));
        assert_eq!(custom(&a), (None, None));
    }
}
