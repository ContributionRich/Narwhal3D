// SPDX-License-Identifier: GPL-3.0-or-later
//! The per-user `.3dm` association, and taking it back out.
//!
//! Install registers the program id `Narwhal3D.3dm` under `HKCU\Software\Classes`, lists it
//! in `.3dm\OpenWithProgids` (the "Open with" list), and makes it the `.3dm` default only
//! when no other program already is. Uninstall removes exactly that: the program id, our
//! "Open with" entry, the default only if it is still ours, and the `.3dm` key only if
//! nothing else is left in it. Another program's association is never touched.

/// A registry value is `(key, name)`; `None` names the key's default value. Keys are
/// relative to `HKEY_CURRENT_USER`.
pub trait Registry {
    fn get(&self, key: &str, name: Option<&str>) -> Option<String>;
    fn set(&mut self, key: &str, name: Option<&str>, value: &str) -> Result<(), String>;
    fn delete_value(&mut self, key: &str, name: Option<&str>);
    /// The key and everything below it.
    fn delete_tree(&mut self, key: &str);
    /// Deletes the key only if it has no values and no subkeys.
    fn delete_if_empty(&mut self, key: &str);
}

pub const PROGID: &str = "Narwhal3D.3dm";
const CLASSES: &str = r"Software\Classes";

fn ext() -> String {
    format!(r"{CLASSES}\.3dm")
}
fn progid() -> String {
    format!(r"{CLASSES}\{PROGID}")
}
fn open_with() -> String {
    format!(r"{}\OpenWithProgids", ext())
}

/// `exe` is the program (its icon); `command` the full `shell\open\command` value.
pub fn install(reg: &mut dyn Registry, exe: &str, command: &str) -> Result<(), String> {
    let p = progid();
    reg.set(&p, None, "Narwhal3D model")?;
    reg.set(&format!(r"{p}\DefaultIcon"), None, &format!("\"{exe}\",0"))?;
    reg.set(&format!(r"{p}\shell\open\command"), None, command)?;
    reg.set(&open_with(), Some(PROGID), "")?;
    if reg.get(&ext(), None).is_none_or(|v| v.is_empty()) {
        reg.set(&ext(), None, PROGID)?;
    }
    Ok(())
}

pub fn uninstall(reg: &mut dyn Registry) {
    reg.delete_tree(&progid());
    reg.delete_value(&open_with(), Some(PROGID));
    reg.delete_if_empty(&open_with());
    if reg.get(&ext(), None).as_deref() == Some(PROGID) {
        reg.delete_value(&ext(), None);
    }
    reg.delete_if_empty(&ext());
}

#[cfg(test)]
pub mod memory {
    use std::collections::{BTreeMap, BTreeSet};

    /// An in-memory registry: keys, and values keyed by (key, name).
    #[derive(Clone, Debug, Default, PartialEq)]
    pub struct Memory {
        pub keys: BTreeSet<String>,
        pub values: BTreeMap<(String, String), String>,
    }
    fn name(n: Option<&str>) -> String {
        n.unwrap_or("@").to_string()
    }
    impl super::Registry for Memory {
        fn get(&self, key: &str, n: Option<&str>) -> Option<String> {
            self.values.get(&(key.to_string(), name(n))).cloned()
        }
        fn set(&mut self, key: &str, n: Option<&str>, value: &str) -> Result<(), String> {
            let mut k = key.to_string();
            loop {
                self.keys.insert(k.clone());
                match k.rfind('\\') {
                    Some(i) => k.truncate(i),
                    None => break,
                }
            }
            self.values
                .insert((key.to_string(), name(n)), value.to_string());
            Ok(())
        }
        fn delete_value(&mut self, key: &str, n: Option<&str>) {
            self.values.remove(&(key.to_string(), name(n)));
        }
        fn delete_tree(&mut self, key: &str) {
            let below = format!("{key}\\");
            let inside = |k: &String| k == key || k.starts_with(&below);
            self.keys.retain(|k| !inside(k));
            self.values.retain(|(k, _), _| !inside(k));
        }
        fn delete_if_empty(&mut self, key: &str) {
            let below = format!("{key}\\");
            let empty = !self.values.keys().any(|(k, _)| k == key)
                && !self.keys.iter().any(|k| k.starts_with(&below));
            if empty {
                self.keys.remove(key);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::memory::Memory;
    use super::*;

    const EXE: &str = r"C:\Users\u\AppData\Local\Programs\Narwhal3D\narwhal-host.exe";

    fn base() -> Memory {
        let mut m = Memory::default();
        m.set(r"Software\Classes\.txt", None, "txtfile").unwrap();
        m
    }

    #[test]
    fn a_fresh_association_opens_with_us_and_uninstalls_to_nothing() {
        let before = base();
        let mut reg = before.clone();
        install(&mut reg, EXE, &format!("\"{EXE}\" \"%1\"")).unwrap();
        assert_eq!(
            reg.get(r"Software\Classes\.3dm", None).as_deref(),
            Some(PROGID)
        );
        assert_eq!(
            reg.get(r"Software\Classes\Narwhal3D.3dm\shell\open\command", None),
            Some(format!("\"{EXE}\" \"%1\""))
        );
        uninstall(&mut reg);
        assert_eq!(reg, before);
    }

    #[test]
    fn another_programs_association_is_kept_and_restored_exactly() {
        let mut before = base();
        before
            .set(r"Software\Classes\.3dm", None, "Other.3dm")
            .unwrap();
        before
            .set(
                r"Software\Classes\.3dm\OpenWithProgids",
                Some("Other.3dm"),
                "",
            )
            .unwrap();
        let mut reg = before.clone();
        install(&mut reg, EXE, &format!("\"{EXE}\" \"%1\"")).unwrap();
        assert_eq!(
            reg.get(r"Software\Classes\.3dm", None).as_deref(),
            Some("Other.3dm")
        );
        assert_eq!(
            reg.get(r"Software\Classes\.3dm\OpenWithProgids", Some(PROGID))
                .as_deref(),
            Some("")
        );
        uninstall(&mut reg);
        assert_eq!(reg, before);
        // A second uninstall (already removed) changes nothing.
        uninstall(&mut reg);
        assert_eq!(reg, before);
    }
}
