//! Welcome-to-runtime request protocol (#218, blocker A6, third slice).
//!
//! The welcome window publishes one atomic, line-oriented request file that the runtime's
//! bootstrap bridge feeds to the application commands. This module owns the vocabulary:
//! which actions exist, which units `new` may carry, and the exact bytes written. The
//! bootstrap keeps no unit list of its own. It admits a unit only if it is named in
//! [`ENV_UNITS`], which [`crate::configure_runtime`] sets from [`NEW_UNITS`], and it
//! refuses by name when that variable is missing.

/// Units the welcome's New tab offers, in display order. These are the `-Units` command's
/// own names, so the bridge passes them through unchanged.
pub const NEW_UNITS: [&str; 5] = ["Millimeters", "Centimeters", "Meters", "Inches", "Feet"];
/// Comma-separated [`NEW_UNITS`], handed to the runtime for the bootstrap's admission check.
pub const ENV_UNITS: &str = "NARWHAL3D_WELCOME_UNITS";

/// The value of [`ENV_UNITS`].
pub fn units_value() -> String {
    NEW_UNITS.join(",")
}

/// One welcome request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Request<'a> {
    /// Open this recent model once the layout is ready.
    Open(&'a str),
    /// Run the `Open` command's file browser.
    OpenDialog,
    /// Start a new model in one of [`NEW_UNITS`].
    New(&'a str),
}

impl<'a> Request<'a> {
    /// Build a request from the welcome's action name and argument, refusing by name
    /// anything the bootstrap bridge could not carry out exactly.
    pub fn parse(action: &str, argument: Option<&'a str>) -> Result<Self, String> {
        match (action, argument) {
            ("open", None | Some("")) => {
                Err("welcome request refused: open needs a model path".into())
            }
            ("open", Some(path)) if path.contains(['\n', '\r']) => {
                Err("welcome request refused: a model path with a line break cannot be sent".into())
            }
            ("open", Some(path)) => Ok(Self::Open(path)),
            ("open-dialog", None) => Ok(Self::OpenDialog),
            ("open-dialog", Some(_)) => {
                Err("welcome request refused: open-dialog takes no argument".into())
            }
            ("new", Some(unit)) if NEW_UNITS.contains(&unit) => Ok(Self::New(unit)),
            ("new", Some(unit)) => Err(format!("welcome request refused: unknown unit {unit:?}")),
            ("new", None) => Err("welcome request refused: new needs a unit".into()),
            (other, _) => Err(format!("welcome request refused: unknown action {other:?}")),
        }
    }

    pub fn action(&self) -> &'static str {
        match self {
            Self::Open(_) => "open",
            Self::OpenDialog => "open-dialog",
            Self::New(_) => "new",
        }
    }

    /// The exact file contents: the action, then its argument, one per line.
    pub fn payload(&self) -> String {
        match self {
            Self::Open(argument) | Self::New(argument) => {
                format!("{}\n{argument}\n", self.action())
            }
            Self::OpenDialog => "open-dialog\n".into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn payloads_are_line_oriented_and_exact() {
        let payload = |action, argument| Request::parse(action, argument).unwrap().payload();
        assert_eq!(payload("new", Some("Inches")), "new\nInches\n");
        assert_eq!(payload("open-dialog", None), "open-dialog\n");
        assert_eq!(
            payload("open", Some("/models/Clock face.3dm")),
            "open\n/models/Clock face.3dm\n"
        );
    }

    #[test]
    fn every_offered_unit_is_admitted_and_nothing_else() {
        for unit in NEW_UNITS {
            assert_eq!(Request::parse("new", Some(unit)), Ok(Request::New(unit)));
        }
        assert_eq!(units_value(), "Millimeters,Centimeters,Meters,Inches,Feet");
        for unit in ["Furlongs", "millimeters", "", "Millimeters\nOpen"] {
            let error = Request::parse("new", Some(unit)).unwrap_err();
            assert!(error.contains("unknown unit"), "{error}");
        }
    }

    #[test]
    fn malformed_requests_are_refused_by_name() {
        let refused = |action, argument| Request::parse(action, argument).unwrap_err();
        assert!(refused("new", None).contains("new needs a unit"));
        assert!(refused("open", None).contains("open needs a model path"));
        assert!(refused("open", Some("")).contains("open needs a model path"));
        assert!(refused("open", Some("a\nnew")).contains("line break"));
        assert!(refused("open-dialog", Some("x")).contains("takes no argument"));
        assert!(refused("save", None).contains("unknown action \"save\""));
    }
}
