//! Exact bounds a completed validation worker measured, carried to the parent's Open.
//!
//! The worker publishes them only after every proof and canonical output succeeded. The
//! parent admits them only against the completion that supervised process reported (never
//! a manifest, a hint or a file it merely finds), for the identical runtime identity and
//! encoding, and only while every named output still has its published bytes. Anything
//! else is a miss and the bounds are measured again; nothing here refuses a document.
use crate::{
    admission::{Fact, hex, is_digest, open_private, read_private},
    runtime_hash::digest_open,
};
use serde::{
    Deserialize, Deserializer, Serialize,
    de::{Error, MapAccess, Visitor},
};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, path::Path};

const FILE: &str = "bounds-facts.json";
const ALGORITHM: &str = "occt-tight-bounds-v1";
const DOCUMENT: &str = "document.3dm";
const MAX_FACTS: usize = 256;
const MAX_JSON: u64 = 256 * 1024;
const MAX_OUTPUTS: usize = 257;
const MAX_OUTPUT: u64 = 512 * 1024 * 1024;
const MAX_SHAPE: i64 = 256 * 1024 * 1024;
const WRAPPERS: [&str; 9] = [
    "TopoDS_Shape",
    "TopoDS_Compound",
    "TopoDS_CompSolid",
    "TopoDS_Solid",
    "TopoDS_Shell",
    "TopoDS_Face",
    "TopoDS_Wire",
    "TopoDS_Edge",
    "TopoDS_Vertex",
];

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Body {
    algorithm: String,
    encoding: i64,
    facts: Vec<Fact>,
    identity: String,
    #[serde(deserialize_with = "unique")]
    outputs: BTreeMap<String, String>,
}
fn unique<'de, D: Deserializer<'de>>(input: D) -> Result<BTreeMap<String, String>, D::Error> {
    struct Unique;
    impl<'de> Visitor<'de> for Unique {
        type Value = BTreeMap<String, String>;
        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("distinct output names")
        }
        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            let mut result = BTreeMap::new();
            while let Some((name, digest)) = map.next_entry()? {
                if result.insert(name, digest).is_some() {
                    return Err(A::Error::custom("duplicate output"));
                }
            }
            Ok(result)
        }
    }
    input.deserialize_map(Unique)
}

/// What the worker reports over its supervised completion channel.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Completion {
    sha256: String,
    bytes: u64,
    identity: String,
}

fn digest(path: &Path) -> Option<String> {
    let file = open_private(path).ok()?;
    let size = file.metadata().ok()?.len();
    let hash = (1..=MAX_OUTPUT)
        .contains(&size)
        .then(|| digest_open(&file, size));
    Some(hex(&hash?.ok()?))
}
fn is_fact(fact: &Fact) -> bool {
    let ((wrapper, shape_enum, size, sha256), [low, high]) = fact;
    WRAPPERS.contains(&wrapper.as_str())
        && (0..=7).contains(shape_enum)
        && (1..=MAX_SHAPE).contains(size)
        && is_digest(sha256)
        && low
            .iter()
            .zip(high)
            .all(|(a, b)| a.is_finite() && b.is_finite() && a <= b)
}
/// `document.3dm` or a canonical `<object uuid>.brep`; never another path.
fn is_output(name: &str) -> bool {
    name == DOCUMENT
        || name.strip_suffix(".brep").is_some_and(|id| {
            id.len() == 36
                && id.bytes().enumerate().all(|(i, c)| match i {
                    8 | 13 | 18 | 23 => c == b'-',
                    _ => c.is_ascii_digit() || (b'a'..=b'f').contains(&c),
                })
        })
}

/// Called only after every worker proof and canonical output has succeeded.
pub(crate) fn publish(
    output: &Path,
    identity: String,
    encoding: i64,
    members: &[String],
    facts: Vec<Fact>,
) -> Option<Completion> {
    if facts.is_empty() || members.is_empty() || members.len() > MAX_OUTPUTS {
        return None;
    }
    let outputs = members
        .iter()
        .map(|name| Some((name.clone(), digest(&output.join(name))?)))
        .collect::<Option<_>>()?;
    let data = serde_json::to_vec(&Body {
        algorithm: ALGORITHM.into(),
        encoding,
        facts,
        identity: identity.clone(),
        outputs,
    })
    .ok()
    .filter(|data| data.len() as u64 <= MAX_JSON)?;
    std::fs::write(output.join(FILE), &data).ok()?;
    Some(Completion {
        sha256: hex(&Sha256::digest(&data)),
        bytes: data.len() as u64,
        identity,
    })
}

/// The facts of exactly this completed worker and runtime, or None.
pub(crate) fn accept(
    output: &Path,
    identity: &str,
    encoding: i64,
    completion: &Completion,
) -> Option<Vec<Fact>> {
    let data = read_private(&output.join(FILE), MAX_JSON).ok()?;
    if data.len() as u64 != completion.bytes || hex(&Sha256::digest(&data)) != completion.sha256 {
        return None;
    }
    let body: Body = serde_json::from_slice(&data).ok()?;
    let mut keys = std::collections::HashSet::new();
    let valid = body.algorithm == ALGORITHM
        && body.identity == identity
        && completion.identity == identity
        && body.encoding == encoding
        && body.outputs.contains_key(DOCUMENT)
        && body.outputs.len() <= MAX_OUTPUTS
        && (1..=MAX_FACTS).contains(&body.facts.len())
        && body
            .facts
            .iter()
            .all(|fact| is_fact(fact) && keys.insert(&fact.0))
        && body.outputs.iter().all(|(name, hash)| {
            is_output(name) && digest(&output.join(name)).as_ref() == Some(hash)
        });
    drop(keys);
    valid.then_some(body.facts)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use std::path::PathBuf;

    const MEMBER: &str = "00000000-0000-0000-0000-00000000000a.brep";
    fn folder(name: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!("nw-bounds-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        path
    }
    fn fact(size: i64) -> Fact {
        let key = ("TopoDS_Solid".into(), 2, size, "a".repeat(64));
        (key, [[-1.0, 0.0, 1e-7], [4.0, 0.0, 0.1]])
    }
    fn bundle(root: &Path) -> Completion {
        std::fs::write(root.join(DOCUMENT), b"metadata").unwrap();
        std::fs::write(root.join(MEMBER), b"master").unwrap();
        let members = [DOCUMENT.to_owned(), MEMBER.to_owned()];
        publish(root, "runtime".into(), 4, &members, vec![fact(5), fact(6)]).unwrap()
    }
    /// Accept `data` as if the completed worker itself had reported it.
    fn resigned(root: &Path, data: &[u8]) -> Option<Vec<Fact>> {
        std::fs::write(root.join(FILE), data).unwrap();
        let completion = Completion {
            sha256: hex(&Sha256::digest(data)),
            bytes: data.len() as u64,
            identity: "runtime".into(),
        };
        accept(root, "runtime", 4, &completion)
    }

    #[test]
    fn only_the_reported_completion_of_this_runtime_is_admitted() {
        let root = folder("completion");
        let mut completion = bundle(&root);
        let accepted = accept(&root, "runtime", 4, &completion);
        assert_eq!(accepted, Some(vec![fact(5), fact(6)]));
        assert_eq!(accept(&root, "other runtime", 4, &completion), None);
        assert_eq!(accept(&root, "runtime", 5, &completion), None);
        completion.identity = "other runtime".into();
        assert_eq!(accept(&root, "runtime", 4, &completion), None);
        completion.identity = "runtime".into();
        let data = std::fs::read_to_string(root.join(FILE)).unwrap();
        std::fs::write(root.join(FILE), data.replace("4.0", "9.0")).unwrap();
        assert_eq!(accept(&root, "runtime", 4, &completion), None);
        assert!(resigned(&root, data.as_bytes()).is_some());
        for name in [MEMBER, DOCUMENT] {
            bundle(&root);
            std::fs::write(root.join(name), b"tampered").unwrap();
            assert_eq!(accept(&root, "runtime", 4, &completion), None, "{name}");
        }
        #[cfg(unix)]
        {
            bundle(&root);
            std::fs::rename(root.join(FILE), root.join("elsewhere")).unwrap();
            std::os::unix::fs::symlink(root.join("elsewhere"), root.join(FILE)).unwrap();
            assert_eq!(accept(&root, "runtime", 4, &completion), None);
        }
    }

    #[test]
    fn every_malformed_body_is_a_miss() {
        let root = folder("malformed");
        bundle(&root);
        let body: Value = serde_json::from_slice(&std::fs::read(root.join(FILE)).unwrap()).unwrap();
        assert!(resigned(&root, body.to_string().as_bytes()).is_some());
        let edit = |change: &dyn Fn(&mut Value)| {
            let mut body = body.clone();
            change(&mut body);
            assert_eq!(resigned(&root, body.to_string().as_bytes()), None, "{body}");
        };
        edit(&|b| b["algorithm"] = json!("unknown"));
        edit(&|b| b["identity"] = json!("other"));
        edit(&|b| b["encoding"] = json!(3));
        edit(&|b| b["extra"] = json!(1));
        edit(&|b| b["facts"] = json!([]));
        edit(&|b| b["facts"][1] = b["facts"][0].clone());
        edit(&|b| b["facts"] = (0..257).map(|i| json!(fact(i + 1))).collect());
        edit(&|b| b["facts"][0][0][0] = json!("InventedShape"));
        for value in [json!(true), json!(8), json!(-1)] {
            edit(&|b| b["facts"][0][0][1] = value.clone());
        }
        for value in [json!(0), json!(MAX_SHAPE + 1)] {
            edit(&|b| b["facts"][0][0][2] = value.clone());
        }
        edit(&|b| b["facts"][0][0][3] = json!("not a digest"));
        for value in [json!(9.0), json!(true), json!(null)] {
            edit(&|b| b["facts"][0][1][0][0] = value.clone());
        }
        for name in [
            "../escape.brep",
            "A0000000-0000-0000-0000-000000000000.brep",
            "other.3dm",
        ] {
            let _ = std::fs::write(root.join(name), b"metadata");
            edit(&|b| b["outputs"][name] = b["outputs"][DOCUMENT].clone());
            let _ = std::fs::remove_file(root.join(name));
        }
        edit(&|b| {
            b["outputs"].as_object_mut().unwrap().remove(DOCUMENT);
        });
        let twice = body.to_string().replace(
            "\"outputs\":{",
            &format!("\"outputs\":{{\"{DOCUMENT}\":\"x\","),
        );
        for text in [twice, "{bad json".into(), " ".repeat(MAX_JSON as usize + 1)] {
            assert_eq!(resigned(&root, text.as_bytes()), None);
        }
    }

    #[test]
    fn nothing_is_published_without_facts_or_every_output() {
        let root = folder("publish");
        let members = [DOCUMENT.to_owned()];
        let publish = |members: &[String], facts| publish(&root, "r".into(), 4, members, facts);
        assert!(
            publish(&members, vec![fact(1)]).is_none(),
            "a missing output"
        );
        std::fs::write(root.join(DOCUMENT), b"").unwrap();
        assert!(
            publish(&members, vec![fact(1)]).is_none(),
            "an empty output"
        );
        std::fs::write(root.join(DOCUMENT), b"metadata").unwrap();
        assert!(publish(&members, vec![]).is_none());
        assert!(publish(&[], vec![fact(1)]).is_none());
        assert!(publish(&vec![DOCUMENT.to_owned(); MAX_OUTPUTS + 1], vec![fact(1)]).is_none());
        assert!(!root.join(FILE).exists());
        assert!(publish(&members, vec![fact(1)]).is_some());
    }
}
