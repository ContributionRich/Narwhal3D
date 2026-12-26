//! Frozen schema parsing must reject repeated keys, including nested maps.
use serde::de::{self, Deserialize, Deserializer, MapAccess, SeqAccess, Visitor};
use serde_json::{Map, Value};
use std::fmt;
struct Unique(Value);
impl<'de> Deserialize<'de> for Unique {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = Unique;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("unique-key JSON")
            }
            fn visit_bool<E: de::Error>(self, v: bool) -> Result<Unique, E> {
                Ok(Unique(v.into()))
            }
            fn visit_i64<E: de::Error>(self, v: i64) -> Result<Unique, E> {
                Ok(Unique(v.into()))
            }
            fn visit_u64<E: de::Error>(self, v: u64) -> Result<Unique, E> {
                Ok(Unique(v.into()))
            }
            fn visit_f64<E: de::Error>(self, v: f64) -> Result<Unique, E> {
                serde_json::Number::from_f64(v)
                    .map(|v| Unique(Value::Number(v)))
                    .ok_or_else(|| E::custom("non-finite JSON number"))
            }
            fn visit_str<E: de::Error>(self, v: &str) -> Result<Unique, E> {
                Ok(Unique(v.into()))
            }
            fn visit_string<E: de::Error>(self, v: String) -> Result<Unique, E> {
                Ok(Unique(v.into()))
            }
            fn visit_unit<E: de::Error>(self) -> Result<Unique, E> {
                Ok(Unique(Value::Null))
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut a: A) -> Result<Unique, A::Error> {
                let mut out = Vec::new();
                while let Some(v) = a.next_element::<Unique>()? {
                    out.push(v.0)
                }
                Ok(Unique(out.into()))
            }
            fn visit_map<A: MapAccess<'de>>(self, mut a: A) -> Result<Unique, A::Error> {
                let mut out = Map::new();
                while let Some(k) = a.next_key::<String>()? {
                    if out.contains_key(&k) {
                        return Err(de::Error::custom("duplicate frozen DATA key"));
                    }
                    out.insert(k, a.next_value::<Unique>()?.0);
                }
                Ok(Unique(out.into()))
            }
        }
        d.deserialize_any(V)
    }
}
pub fn parse(data: &[u8]) -> Result<Value, serde_json::Error> {
    let mut d = serde_json::Deserializer::from_slice(data);
    let v = Unique::deserialize(&mut d)?;
    d.end()?;
    Ok(v.0)
}
/// `json-check FILE...`: every file must parse as one strict JSON value (no repeated keys,
/// no trailing data). Replaces `python3 -m json.tool` in CI. Returns the process exit code.
pub fn check_files_cli(args: &[String]) -> i32 {
    if args.is_empty() || args.iter().any(|a| a.starts_with('-')) {
        eprintln!("usage: json-check FILE...");
        return 2;
    }
    let mut code = 0;
    for f in args {
        let checked = std::fs::read(f)
            .map_err(|e| e.to_string())
            .and_then(|d| parse(&d).map(|_| ()).map_err(|e| e.to_string()));
        match checked {
            Ok(()) => println!("json-check: {f}: ok"),
            Err(e) => {
                eprintln!("json-check: {f}: {e}");
                code = 1
            }
        }
    }
    code
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn json_check_cli_accepts_valid_and_refuses_bad_files() {
        let d = std::env::temp_dir().join(format!("nw-json-check-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let good = d.join("g.json");
        let dup = d.join("d.json");
        let trail = d.join("t.json");
        std::fs::write(&good, br#"{"a":[1,{"b":2}]}"#).unwrap();
        std::fs::write(&dup, br#"{"a":1,"a":2}"#).unwrap();
        std::fs::write(&trail, br#"{"a":1} x"#).unwrap();
        let s = |p: &std::path::Path| p.display().to_string();
        assert_eq!(check_files_cli(&[s(&good)]), 0);
        assert_eq!(check_files_cli(&[s(&good), s(&dup)]), 1);
        assert_eq!(check_files_cli(&[s(&trail)]), 1);
        assert_eq!(check_files_cli(&[s(&d.join("missing.json"))]), 1);
        assert_eq!(check_files_cli(&[]), 2);
        let _ = std::fs::remove_dir_all(&d);
    }
    #[test]
    fn ci_workflows_need_no_python() {
        let wf = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.github/workflows");
        for e in std::fs::read_dir(&wf).unwrap() {
            let p = e.unwrap().path();
            let t = std::fs::read_to_string(&p).unwrap().to_lowercase();
            for bad in ["python", "json.tool"] {
                assert!(!t.contains(bad), "{} uses {bad}", p.display());
            }
        }
    }
    #[test]
    fn repeated_nested_key_refused() {
        assert!(parse(br#"{"a":{"v":1,"v":2}}"#)
            .unwrap_err()
            .to_string()
            .contains("duplicate frozen DATA key"));
        assert_eq!(parse(br#"{"a":[1,true,null]}"#).unwrap()["a"][0], 1);
    }
}
