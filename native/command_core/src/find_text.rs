//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! `FindText` (#1227): the prompt, its two options and the match rule. The host reads the
//! texts (text objects, leaders and dimensions as they are shown, and the values attached
//! to block instances) and selects the objects with a match.

use crate::protocol::strip;

/// FindText's options.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FindText {
    pub case_sensitive: bool,
    pub whole_word: bool,
}

/// What one typed line did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FindStep {
    /// Ask again with these options; `Some` is a refusal to print.
    Ask(FindText, Option<String>),
    /// Look for this text.
    Find(String),
}

fn word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

impl FindText {
    pub fn prompt(self) -> String {
        let yes_no = |on| if on { "Yes" } else { "No" };
        format!(
            "Text to find ( CaseSensitive={}  WholeWord={} ):",
            yes_no(self.case_sensitive),
            yes_no(self.whole_word)
        )
    }

    /// One non-empty line at the prompt. An option is taken only by its whole name, alone
    /// (which flips it, as a click does) or with `=Yes` / `=No`, so every shorter word can
    /// be looked for. Text in double quotes is always looked for, spaces included.
    pub fn step(self, line: &str) -> FindStep {
        let line = strip(line);
        if line.len() > 2 && line.starts_with('"') && line.ends_with('"') {
            return FindStep::Find(line[1..line.len() - 1].to_string());
        }
        let (name, value) = match line.split_once('=') {
            Some((n, v)) => (strip(n), Some(strip(v).to_ascii_lowercase())),
            None => (line, None),
        };
        let mut next = self;
        let option = if name.eq_ignore_ascii_case("CaseSensitive") {
            &mut next.case_sensitive
        } else if name.eq_ignore_ascii_case("WholeWord") {
            &mut next.whole_word
        } else {
            return FindStep::Find(line.to_string());
        };
        *option = match value.as_deref() {
            None => !*option,
            Some("yes" | "y" | "true") => true,
            Some("no" | "n" | "false") => false,
            Some(_) => return FindStep::Ask(self, Some(format!("{name} takes Yes or No."))),
        };
        FindStep::Ask(next, None)
    }

    /// Whether `text` holds `wanted`. A whole word has no letter, digit or underscore
    /// directly before or after it.
    pub fn matches(self, text: &str, wanted: &str) -> bool {
        let read = |s: &str| -> Vec<char> {
            if self.case_sensitive {
                s.chars().collect()
            } else {
                s.chars().flat_map(char::to_lowercase).collect()
            }
        };
        let (text, wanted) = (read(text), read(wanted));
        let (Some(&first), Some(&last)) = (wanted.first(), wanted.last()) else {
            return false;
        };
        text.windows(wanted.len()).enumerate().any(|(at, part)| {
            let before = at.checked_sub(1).map(|i| text[i]);
            let after = text.get(at + wanted.len()).copied();
            let joined = |edge: char, next: Option<char>| word(edge) && next.is_some_and(word);
            part == wanted && !(self.whole_word && (joined(first, before) || joined(last, after)))
        })
    }

    /// The report line for `count` matching objects.
    pub fn report(wanted: &str, count: usize) -> String {
        let wanted = crate::text::repr(wanted);
        match count {
            0 => format!("FindText: 0 objects with {wanted}; the selection is unchanged"),
            1 => format!("FindText: 1 object with {wanted} selected"),
            n => format!("FindText: {n} objects with {wanted} selected"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ANY: FindText = FindText {
        case_sensitive: false,
        whole_word: false,
    };
    const CASE: FindText = FindText {
        case_sensitive: true,
        ..ANY
    };
    const WORD: FindText = FindText {
        whole_word: true,
        ..ANY
    };

    #[test]
    fn case_counts_only_when_asked() {
        assert!(ANY.matches("North WALL", "wall"));
        assert!(ANY.matches("north wall", "Wall"));
        assert!(ANY.matches("STÜTZE", "stütze"));
        assert!(!CASE.matches("North WALL", "wall"));
        assert!(CASE.matches("North WALL", "WALL"));
        assert!(!ANY.matches("North", "wall"));
        assert!(!ANY.matches("wal", "wall"));
        assert!(!ANY.matches("wall", ""));
    }

    #[test]
    fn a_whole_word_stands_alone() {
        assert!(ANY.matches("walls", "wall"));
        for part in ["walls", "drywall", "wall_2", "wall2"] {
            assert!(!WORD.matches(part, "wall"), "{part}");
        }
        for whole in [
            "wall",
            "a wall.",
            "(Wall)",
            "drywall wall",
            "two\nwall\nlines",
        ] {
            assert!(WORD.matches(whole, "wall"), "{whole}");
        }
        assert!(WORD.matches("the long wall here", "long wall"));
        // Only a letter, digit or underscore can be cut apart.
        assert!(WORD.matches("R-30", "-30"));
        assert!(!WORD.matches("R-300", "-30"));
    }

    #[test]
    fn the_prompt_takes_options_by_their_whole_name() {
        assert_eq!(
            CASE.prompt(),
            "Text to find ( CaseSensitive=Yes  WholeWord=No ):"
        );
        assert_eq!(ANY.step("CaseSensitive"), FindStep::Ask(CASE, None));
        assert_eq!(CASE.step("casesensitive"), FindStep::Ask(ANY, None));
        assert_eq!(ANY.step("WholeWord=Yes"), FindStep::Ask(WORD, None));
        assert_eq!(WORD.step("WholeWord = yes"), FindStep::Ask(WORD, None));
        assert_eq!(WORD.step("wholeword=no"), FindStep::Ask(ANY, None));
        assert_eq!(
            ANY.step("WholeWord=maybe"),
            FindStep::Ask(ANY, Some("WholeWord takes Yes or No.".into()))
        );
        for text in ["Case", "W", "10", "a=b", "\""] {
            assert_eq!(ANY.step(text), FindStep::Find(text.into()));
        }
        assert_eq!(
            ANY.step("\"WholeWord\""),
            FindStep::Find("WholeWord".into())
        );
        assert_eq!(ANY.step("\" a \""), FindStep::Find(" a ".into()));
    }
}
