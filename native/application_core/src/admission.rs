//! Receipts for exact document admission (BH-0017): what a completed validation of one
//! unchanged master/proxy pair proved, so a repeat Open or Save need not prove it again.
//!
//! Receipts are issued only after a supervised worker accepted a COMPLETE candidate. They
//! persist in the app's data folder, bound to the exact runtime `contract` and
//! authenticated with a per-installation random key that never leaves that folder: a
//! project file, or a copied or edited store, can never add one. Every problem here means
//! "no receipt", and so full validation; nothing in this module admits geometry.
use crate::{
    MAX_OUTPUT_CAPACITY, MIN_OUTPUT_CAPACITY,
    bounds_facts::{self, Completion},
    contain, error,
    runtime_images::{self, Failure, Images},
    validation_shards::{self, Shards},
    worker_lease::{self, Contained},
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
};

const MAX_REQUEST_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_RECEIPTS: usize = 256;
const MAX_HINT_BYTES: u64 = 1024 * 1024;
/// Exact bounds measured while issuing a receipt (at most this many rows per token).
const MAX_FACT_ROWS: usize = 8;
const MAX_WORKER_IMAGES: usize = 16;
const MAX_WORKER_IMAGES_BYTES: usize = 65536;
const STORE: &str = "admission-receipts.json";
const STORE_KEY: &str = "admission-receipts.key";
const STORE_VERSION: &str = "narwhal-admission-store-v1";

pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}
pub(crate) fn is_digest(text: &str) -> bool {
    text.len() == 64
        && text
            .bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}

/// `[[wrapper, shape enum, byte length, sha256], [[x, y, z], [x, y, z]]]`
pub(crate) type Fact = ((String, i64, i64, String), [[f64; 3]; 2]);

/// The identity flag only lets Open TRY the recipe replay, which it still compares byte
/// for byte.
#[derive(Clone, Debug, Default, PartialEq)]
struct Proof {
    facts: Vec<Fact>,
    identity: bool,
}
fn fact_rows(value: Option<&Value>) -> Vec<Fact> {
    value
        .and_then(|value| Vec::<Fact>::deserialize(value).ok())
        .filter(|rows| rows.len() <= MAX_FACT_ROWS && rows.iter().all(|row| row.0.3.len() == 64))
        .unwrap_or_default()
}

/// Receipts from a bare token list or `{"tokens", "facts", "identity"}`, oldest first.
fn parse(value: &Value) -> Vec<(String, Proof)> {
    let tokens = if value.is_object() {
        &value["tokens"]
    } else {
        value
    };
    let Some(tokens) = tokens.as_array().filter(|list| list.len() <= MAX_RECEIPTS) else {
        return Vec::new();
    };
    let mut receipts: Vec<(String, Proof)> = Vec::new();
    for token in tokens.iter().filter_map(Value::as_str) {
        if is_digest(token) && !receipts.iter().any(|(known, _)| known == token) {
            let identity = value["identity"]
                .as_array()
                .is_some_and(|list| list.iter().any(|item| item == token));
            let facts = fact_rows(value["facts"].get(token));
            receipts.push((token.to_owned(), Proof { facts, identity }));
        }
    }
    receipts
}
fn encode(receipts: &[(String, Proof)]) -> Value {
    let facts: Map<String, Value> = receipts
        .iter()
        .filter(|(_, proof)| !proof.facts.is_empty())
        .map(|(token, proof)| (token.clone(), json!(proof.facts)))
        .collect();
    let identity = receipts.iter().filter(|(_, proof)| proof.identity);
    json!({
        "tokens": receipts.iter().map(|(token, _)| token).collect::<Vec<_>>(),
        "facts": facts,
        "identity": identity.map(|(token, _)| token).collect::<Vec<_>>(),
    })
}

/// A regular file opened without following a symlink or waiting on a pipe.
pub(crate) fn open_private(path: &Path) -> io::Result<File> {
    let mut options = File::options();
    options.read(true);
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        let no_follow = if cfg!(any(target_arch = "aarch64", target_arch = "arm")) {
            0o100_000
        } else {
            0o400_000
        };
        options.custom_flags(no_follow | 0o4_000);
    }
    #[cfg(not(target_os = "linux"))]
    if path.symlink_metadata()?.is_symlink() {
        return Err(io::Error::other("symlink"));
    }
    let file = options.open(path)?;
    if file.metadata()?.is_file() {
        Ok(file)
    } else {
        Err(io::Error::other("unsupported file"))
    }
}
/// The whole of such a file, of at most `limit` bytes.
pub(crate) fn read_private(path: &Path, limit: u64) -> io::Result<Vec<u8>> {
    let mut data = Vec::new();
    if open_private(path)?.take(limit + 1).read_to_end(&mut data)? as u64 > limit {
        return Err(io::Error::other("unsupported file"));
    }
    Ok(data)
}
fn read_json(path: &Path, limit: u64) -> Option<Value> {
    serde_json::from_slice(&read_private(path, limit).ok()?).ok()
}
/// Create `path` (never an existing file) readable only by this user.
fn write_private(path: &Path, data: &[u8]) -> io::Result<()> {
    let mut options = File::options();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)?.write_all(data)
}

#[cfg(unix)]
fn random(bytes: &mut [u8]) -> io::Result<()> {
    File::open("/dev/urandom")?.read_exact(bytes)
}
#[cfg(windows)]
fn random(bytes: &mut [u8]) -> io::Result<()> {
    #[link(name = "bcrypt")]
    unsafe extern "system" {
        fn BCryptGenRandom(
            algorithm: *mut std::ffi::c_void,
            buffer: *mut u8,
            size: u32,
            flags: u32,
        ) -> i32;
    }
    // SAFETY: `bytes` is writable for its length; flag 2 selects the system generator.
    match unsafe {
        BCryptGenRandom(
            std::ptr::null_mut(),
            bytes.as_mut_ptr(),
            bytes.len() as u32,
            2,
        )
    } {
        0 => Ok(()),
        status => Err(io::Error::other(format!("random generator {status:#x}"))),
    }
}

/// HMAC-SHA256 (RFC 2104) with a key of at most one block.
fn hmac(key: &[u8], message: &[u8]) -> [u8; 32] {
    let pad = |with: u8| {
        let mut block = [with; 64];
        block.iter_mut().zip(key).for_each(|(b, k)| *b ^= k);
        block
    };
    let inner = Sha256::new().chain_update(pad(0x36)).chain_update(message);
    let outer = Sha256::new().chain_update(pad(0x5c));
    outer.chain_update(inner.finalize()).finalize().into()
}
fn store_mac(key: &[u8], contract: &str, receipts: &Value) -> String {
    let body = json!([STORE_VERSION, contract, receipts]).to_string();
    hex(&hmac(key, body.as_bytes()))
}
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0, |d, (a, b)| d | (a ^ b)) == 0
}

fn store_key(folder: &Path, create: bool) -> Option<Vec<u8>> {
    let path = folder.join(STORE_KEY);
    match read_private(&path, 32) {
        Ok(key) => return (key.len() == 32).then_some(key),
        Err(e) if create && e.kind() == io::ErrorKind::NotFound => {}
        Err(_) => return None,
    }
    let mut key = vec![0; 32];
    std::fs::create_dir_all(folder).ok()?;
    random(&mut key).ok()?;
    match write_private(&path, &key) {
        Ok(()) => Some(key),
        // Another process of this installation created it first.
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => store_key(folder, false),
        Err(_) => None,
    }
}

#[derive(Default)]
struct State {
    receipts: Vec<(String, Proof)>,
    loaded: bool,
    images: Images,
    shards: Option<Shards>,
}
impl State {
    /// Merge this installation's authenticated receipts of THIS contract, once per
    /// process. Returns true when a store exists but the caller has yet to supply the
    /// (costly) contract that could authenticate it.
    fn load(&mut self, folder: &Path, contract: Option<&str>) -> bool {
        if self.loaded {
            return false;
        }
        let Some((key, stored)) = store_key(folder, false)
            .zip(read_json(&folder.join(STORE), MAX_HINT_BYTES * 2))
            .filter(|(_, stored)| stored.is_object())
        else {
            self.loaded = true;
            return false;
        };
        let Some(contract) = contract else {
            return true;
        };
        self.loaded = true;
        let mac = store_mac(&key, contract, &stored["receipts"]);
        if stored["contract"] != contract || !same(stored["mac"].as_str().unwrap_or(""), &mac) {
            return false; // Stale runtime, edited or foreign store: full validation.
        }
        let mut merged = parse(&stored["receipts"]);
        merged.retain(|(token, _)| !self.receipts.iter().any(|(known, _)| known == token));
        merged.append(&mut self.receipts);
        self.receipts = merged;
        self.trim();
        false
    }
    fn trim(&mut self) {
        let extra = self.receipts.len().saturating_sub(MAX_RECEIPTS);
        self.receipts.drain(..extra);
    }
    /// Called only after the supervised worker has accepted the COMPLETE candidate.
    fn remember(&mut self, path: &Path, folder: &Path, contract: &str) {
        let issued = read_json(path, MAX_HINT_BYTES).map_or_else(Vec::new, |value| parse(&value));
        if issued.is_empty() {
            return;
        }
        self.load(folder, Some(contract));
        for (token, mut proof) in issued {
            if let Some(at) = self.receipts.iter().position(|(known, _)| *known == token) {
                let old = self.receipts.remove(at).1;
                proof.identity |= old.identity;
                if proof.facts.is_empty() {
                    proof.facts = old.facts;
                }
            }
            self.receipts.push((token, proof));
        }
        self.trim();
        // An unwritable data folder only costs speed: full validation next time.
        let _ = self.persist(folder, contract);
    }
    fn persist(&self, folder: &Path, contract: &str) -> io::Result<()> {
        let key = store_key(folder, true).ok_or_else(|| io::Error::other("no store key"))?;
        let receipts = encode(&self.receipts);
        let mac = store_mac(&key, contract, &receipts);
        let data = json!({"contract": contract, "receipts": receipts, "mac": mac}).to_string();
        let mut name = [0; 8];
        random(&mut name)?;
        let staged = folder.join(format!(".admission-{}", hex(&name)));
        let result = write_private(&staged, data.as_bytes())
            .and_then(|()| std::fs::rename(&staged, folder.join(STORE)));
        if result.is_err() {
            let _ = std::fs::remove_file(&staged);
        }
        result
    }
}

/// Every binary whose replacement could change a decode, a proof or a replay. Positions
/// are part of the compared value; `geometry` is the actually selected helper.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Runtime {
    sdk_version: String,
    kernel_version: String,
    decoder: PathBuf,
    kernel_binding: PathBuf,
    core: PathBuf,
    sources: Vec<PathBuf>,
    geometry: Option<PathBuf>,
    candidates: Vec<PathBuf>,
}
fn runtime_identity(
    images: &mut Images,
    runtime: &Runtime,
    inventory: &[String],
) -> Result<String, Failure> {
    let mut libraries = std::collections::BTreeSet::new();
    for path in inventory
        .iter()
        .filter(|p| runtime_images::kernel_library(p))
    {
        libraries.insert(images.loaded(Path::new(path))?);
    }
    let mut sources = Vec::new();
    for path in &runtime.sources {
        sources.push(images.binary(path)?);
    }
    let mut candidates = Vec::new();
    for path in &runtime.candidates {
        // An absent default still counts: a new worker may find it installed.
        candidates.push(if path.is_file() {
            let (path, hash) = images.binary(path)?;
            (path, Some(hash))
        } else {
            (path.clone(), None)
        });
    }
    let geometry = match &runtime.geometry {
        Some(path) => Some(images.loaded(path)?),
        None => None,
    };
    Ok(json!([
        "document-runtime-v3",
        runtime.sdk_version,
        images.loaded(&runtime.decoder)?,
        runtime.kernel_version,
        images.loaded(&runtime.kernel_binding)?,
        images.loaded(&runtime.core)?,
        libraries,
        sources,
        geometry,
        candidates,
    ])
    .to_string())
}

/// The threading/allocator images the host loaded, for a worker to load identically.
fn worker_images(images: &mut Images, inventory: &[String]) -> Result<String, Failure> {
    let mut found = std::collections::BTreeMap::new();
    for path in inventory
        .iter()
        .filter(|p| runtime_images::threading_library(p))
    {
        let (path, loaded, current) = images.loaded(Path::new(path))?;
        if loaded != current {
            return Err(Failure::Changed(
                "loaded threading runtime changed on disk".into(),
            ));
        }
        found.insert(path, current);
    }
    if found.len() > MAX_WORKER_IMAGES {
        return Err(Failure::Changed(
            "threading runtime image inventory exceeds limit".into(),
        ));
    }
    Ok(json!(found.into_iter().collect::<Vec<_>>()).to_string())
}
/// Re-check, in the worker, each witnessed image BEFORE it is loaded.
fn qualified_images(images: &mut Images, encoded: &str) -> Result<Vec<String>, Failure> {
    let refuse = |why: &str| Failure::Changed(why.to_owned());
    if encoded.len() > MAX_WORKER_IMAGES_BYTES {
        return Err(refuse("runtime image inventory exceeds limit"));
    }
    let rows: Vec<(String, String)> = serde_json::from_str(encoded)
        .ok()
        .filter(|rows: &Vec<_>| rows.len() <= MAX_WORKER_IMAGES)
        .ok_or_else(|| refuse("invalid runtime image inventory"))?;
    let mut paths: Vec<String> = Vec::new();
    for (path, expected) in rows {
        if !Path::new(&path).is_absolute()
            || paths.contains(&path)
            || !runtime_images::threading_library(&path)
            || !is_digest(&expected)
        {
            return Err(refuse("invalid runtime image path/digest"));
        }
        if images.binary(Path::new(&path))?.1 != expected {
            return Err(refuse("runtime image changed before worker launch"));
        }
        paths.push(path);
    }
    Ok(paths)
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    Binary {
        path: PathBuf,
    },
    WorkerImages {},
    QualifyImages {
        encoded: String,
    },
    RuntimeIdentity {
        runtime: Runtime,
    },
    Contract {
        runtime: Runtime,
        sources: Vec<PathBuf>,
        executable: Option<PathBuf>,
    },
    Load {
        folder: PathBuf,
        contract: Option<String>,
    },
    WriteHints {
        path: PathBuf,
    },
    ReadHints {
        path: PathBuf,
    },
    Publish {
        path: PathBuf,
        tokens: Vec<Option<String>>,
        facts: Value,
        identity: Value,
    },
    Remember {
        path: PathBuf,
        folder: PathBuf,
        contract: String,
    },
    /// Drop this process's receipts, as a new process would start. Never admits anything.
    Forget {},
    Tokens {},
    PublishBounds {
        output: PathBuf,
        identity: String,
        encoding: i64,
        members: Vec<String>,
        facts: Vec<Fact>,
    },
    AcceptBounds {
        output: PathBuf,
        identity: String,
        encoding: i64,
        completion: Completion,
    },
    Claim {
        root: PathBuf,
        record: usize,
        shard: usize,
    },
    StartShards {
        root: PathBuf,
        command: Vec<String>,
        environment: Vec<(String, String)>,
        cores: usize,
        records: usize,
    },
    ShardOutcome {
        record: usize,
        object_id: String,
    },
    CloseShards {},
    /// Run one request directory in the leased exact-Cap worker: null, or the refusal.
    RunLeased {
        contained: Contained,
        request: String,
    },
    LeaseProcess {},
}

fn run(state: &mut State, request: Request) -> Result<Value, Failure> {
    Ok(match request {
        Request::Binary { path } => json!(state.images.binary(&path)?),
        Request::WorkerImages {} => json!(worker_images(
            &mut state.images,
            &runtime_images::loaded_library_paths()?
        )?),
        Request::QualifyImages { encoded } => json!(qualified_images(&mut state.images, &encoded)?),
        Request::RuntimeIdentity { runtime } => json!(runtime_identity(
            &mut state.images,
            &runtime,
            &runtime_images::loaded_library_paths()?
        )?),
        Request::Contract {
            runtime,
            sources,
            executable,
        } => {
            let mut digest = Sha256::new().chain_update(b"narwhal-exact-admission-v3\0");
            for path in sources {
                digest.update(state.images.binary(&path)?.1);
            }
            let inventory = runtime_images::loaded_library_paths()?;
            digest.update(runtime_identity(&mut state.images, &runtime, &inventory)?);
            let executable = executable
                .map(|path| state.images.binary(&path))
                .transpose()?;
            digest.update(json!(executable).to_string());
            json!(hex(&digest.finalize()))
        }
        Request::Load { folder, contract } => json!(state.load(&folder, contract.as_deref())),
        Request::WriteHints { path } => {
            if !state.receipts.is_empty() {
                write_private(&path, encode(&state.receipts).to_string().as_bytes())
                    .map_err(|e| Failure::Io(e.to_string()))?;
            }
            json!(state.receipts.len())
        }
        Request::ReadHints { path } => {
            let receipts = read_json(&path, MAX_HINT_BYTES).map_or_else(Vec::new, |v| parse(&v));
            let rows = receipts
                .into_iter()
                .map(|(token, proof)| (token, json!([proof.facts, proof.identity])));
            Value::Object(rows.collect())
        }
        Request::Publish {
            path,
            tokens,
            facts,
            identity,
        } => {
            let mut unique: Vec<String> = Vec::new();
            for token in tokens.into_iter().flatten() {
                if unique.len() < MAX_RECEIPTS && !unique.contains(&token) {
                    unique.push(token);
                }
            }
            let receipts = parse(&json!({"tokens": unique, "facts": facts, "identity": identity}));
            std::fs::write(path, encode(&receipts).to_string())
                .map_err(|e| Failure::Io(e.to_string()))?;
            Value::Null
        }
        Request::Remember {
            path,
            folder,
            contract,
        } => {
            state.remember(&path, &folder, &contract);
            Value::Null
        }
        Request::Forget {} => {
            state.receipts.clear();
            state.loaded = false;
            Value::Null
        }
        Request::Tokens {} => {
            json!(
                state
                    .receipts
                    .iter()
                    .map(|(token, _)| token)
                    .collect::<Vec<_>>()
            )
        }
        Request::PublishBounds {
            output,
            identity,
            encoding,
            members,
            facts,
        } => json!(bounds_facts::publish(
            &output, identity, encoding, &members, facts
        )),
        Request::AcceptBounds {
            output,
            identity,
            encoding,
            completion,
        } => json!(bounds_facts::accept(
            &output,
            &identity,
            encoding,
            &completion
        )),
        Request::Claim {
            root,
            record,
            shard,
        } => json!(
            validation_shards::claim(&root, record, shard)
                .map_err(|e| Failure::Io(e.to_string()))?
        ),
        Request::StartShards {
            root,
            command,
            environment,
            cores,
            records,
        } => {
            let count = validation_shards::plan(cores, records, &command);
            if count > 0 {
                let shards = Shards::start(root, count, &command, &environment)
                    .map_err(|e| Failure::Io(format!("validation shard: {e}")))?;
                state.shards = Some(shards);
            }
            json!(count)
        }
        Request::ShardOutcome { record, object_id } => match &mut state.shards {
            Some(shards) => shards.outcome(record, &object_id),
            None => json!({"error": "no validation shards are running"}),
        },
        Request::CloseShards {} => {
            state.shards = None;
            Value::Null
        }
        Request::RunLeased { .. } | Request::LeaseProcess {} => {
            unreachable!("leases are dispatched without the receipts lock")
        }
    })
}

#[derive(Serialize)]
struct Success {
    status: &'static str,
    value: Value,
}
fn dispatch(input: &[u8], state: &Mutex<State>) -> Vec<u8> {
    let Ok(request) = serde_json::from_slice::<Request>(input) else {
        return error("invalid_request");
    };
    let outcome = match request {
        // Never under the receipts lock: a contained request may take its whole deadline.
        Request::RunLeased { contained, request } => {
            Ok(json!(worker_lease::request(&contained, &request).err()))
        }
        Request::LeaseProcess {} => Ok(json!(worker_lease::process())),
        request => match state.lock() {
            Ok(mut state) => run(&mut state, request),
            Err(_) => return error("poisoned"),
        },
    };
    let (code, detail) = match outcome {
        Ok(value) => {
            return serde_json::to_vec(&Success {
                status: "ok",
                value,
            })
            .expect("a JSON value serializes");
        }
        Err(Failure::Io(detail)) => ("io", detail),
        Err(Failure::Changed(detail)) => ("changed", detail),
    };
    json!({"status": "error", "code": code, "detail": detail})
        .to_string()
        .into_bytes()
}

#[unsafe(no_mangle)]
pub extern "C" fn narwhal_admission_abi() -> u32 {
    1
}

/// Submit one UTF-8 JSON admission request; the reply is `{"status":"ok","value":...}` or
/// `{"status":"error","code","detail"}`. Requests execute exactly once: a reply longer
/// than `capacity` is kept, and a following call with `length` 0 copies it.
///
/// # Safety
/// Non-null `input` addresses `length` readable bytes and `output` addresses `capacity`
/// writable bytes, both held for this call. No pointer is retained.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn narwhal_admission_json(
    input: *const u8,
    length: usize,
    output: *mut u8,
    capacity: usize,
) -> isize {
    static STATE: OnceLock<Mutex<State>> = OnceLock::new();
    thread_local!(static PENDING: std::cell::RefCell<Vec<u8>> = const { std::cell::RefCell::new(Vec::new()) });
    if output.is_null() || !(MIN_OUTPUT_CAPACITY..=MAX_OUTPUT_CAPACITY).contains(&capacity) {
        return -1;
    }
    let bytes = if length == 0 {
        PENDING.take()
    } else if input.is_null() || length > MAX_REQUEST_BYTES {
        error("request_size")
    } else {
        // SAFETY: the caller's contract plus the checks above.
        let request = unsafe { std::slice::from_raw_parts(input, length) };
        contain(|| dispatch(request, STATE.get_or_init(Mutex::default)))
    };
    let required = bytes.len();
    if required <= capacity {
        // SAFETY: `output` is writable for `capacity` >= `required` bytes.
        unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), output, required) };
    } else {
        PENDING.set(bytes);
    }
    required as isize
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!("nw-admission-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        path.canonicalize().unwrap()
    }
    fn token(i: usize) -> String {
        format!("{i:064x}")
    }
    fn row(low: f64) -> Value {
        json!([
            ["TopoDS_Solid", 2, 5, token(9)],
            [[low, 0.0, 0.0], [10.0, 1e-7, 0.1]]
        ])
    }
    fn tokens(state: &State) -> Vec<String> {
        state
            .receipts
            .iter()
            .map(|(token, _)| token.clone())
            .collect()
    }
    /// A state that remembered one completed worker's published receipts.
    fn issued(folder: &Path, value: &Value) -> State {
        let path = folder.join("admission.json");
        std::fs::write(&path, value.to_string()).unwrap();
        let mut state = State::default();
        state.remember(&path, folder, "contract-a");
        state
    }
    fn reloaded(folder: &Path, contract: &str) -> Vec<String> {
        let mut state = State::default();
        state.load(folder, Some(contract));
        tokens(&state)
    }

    #[test]
    fn hmac_matches_rfc_4231() {
        let cases: [(&[u8], &[u8], &str); 2] = [
            (
                &[0x0b; 20],
                b"Hi There",
                "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7",
            ),
            (
                b"Jefe",
                b"what do ya want for nothing?",
                "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843",
            ),
        ];
        for (key, message, expected) in cases {
            assert_eq!(hex(&hmac(key, message)), expected);
        }
    }

    #[test]
    fn a_new_process_reuses_only_an_authentic_store_of_this_contract() {
        let root = folder("store");
        let value = json!({"tokens": [token(1), token(2)], "facts": {token(1): [row(-1.0)]},
                           "identity": [token(2)]});
        let state = issued(&root, &value);
        let mut fresh = State::default();
        assert!(
            fresh.load(&root, None),
            "an existing store needs the contract"
        );
        assert!(!fresh.load(&root, Some("contract-a")));
        assert_eq!(fresh.receipts, state.receipts);
        assert_eq!(encode(&fresh.receipts), value);
        #[cfg(unix)]
        for name in [STORE, STORE_KEY] {
            use std::os::unix::fs::PermissionsExt;
            let mode = root.join(name).metadata().unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600, "{name}");
        }
        assert!(reloaded(&root, "contract-b").is_empty());

        let pristine = std::fs::read_to_string(root.join(STORE)).unwrap();
        let forged = [
            pristine.replace(&token(2), &token(3)),
            pristine.replace("-1.0", "-2.0"),
            pristine.replace("\"mac\":\"", "\"mac\":\"0"),
            pristine.replace("contract-a", "contract-b"),
            "[]".into(),
            "not json".into(),
        ];
        for text in forged {
            assert_ne!(text, pristine);
            std::fs::write(root.join(STORE), &text).unwrap();
            for contract in ["contract-a", "contract-b"] {
                assert!(reloaded(&root, contract).is_empty(), "{text}");
            }
        }
        std::fs::write(root.join(STORE), &pristine).unwrap();
        assert_eq!(reloaded(&root, "contract-a").len(), 2);
        let key = std::fs::read(root.join(STORE_KEY)).unwrap();
        for other in [vec![0; 32], key[..31].to_vec()] {
            std::fs::write(root.join(STORE_KEY), other).unwrap();
            assert!(reloaded(&root, "contract-a").is_empty());
        }
        #[cfg(unix)]
        {
            let elsewhere = root.join("elsewhere");
            std::fs::write(&elsewhere, &key).unwrap();
            std::fs::remove_file(root.join(STORE_KEY)).unwrap();
            std::os::unix::fs::symlink(&elsewhere, root.join(STORE_KEY)).unwrap();
            assert!(
                reloaded(&root, "contract-a").is_empty(),
                "a linked key is refused"
            );
        }
        let names = std::fs::read_dir(&root).unwrap();
        let staged = names.filter(|e| {
            e.as_ref()
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with('.')
        });
        assert_eq!(staged.count(), 0);
    }

    #[test]
    fn installations_never_share_a_key() {
        let (a, b) = (folder("key-a"), folder("key-b"));
        let (a, b) = (store_key(&a, true).unwrap(), store_key(&b, true).unwrap());
        assert!(a.len() == 32 && a != b && a != [0; 32]);
    }

    #[test]
    fn retention_is_bounded_and_keeps_the_newest() {
        let root = folder("bound");
        let mut state = State {
            receipts: (0..MAX_RECEIPTS + 10)
                .map(|i| (token(i), Proof::default()))
                .collect(),
            ..State::default()
        };
        let path = root.join("admission.json");
        std::fs::write(&path, json!([token(9999), token(40)]).to_string()).unwrap();
        state.remember(&path, &root, "contract-a");
        let kept = tokens(&state);
        assert_eq!(kept.len(), MAX_RECEIPTS);
        assert_eq!(kept[MAX_RECEIPTS - 2..], [token(9999), token(40)]);
        assert_eq!(kept[0], token(11), "the oldest are dropped first");
    }

    #[test]
    fn remembering_merges_proofs_and_never_loses_stored_receipts() {
        let root = folder("merge");
        issued(
            &root,
            &json!({"tokens": [token(1)], "facts": {token(1): [row(0.0)]}}),
        );
        let state = issued(
            &root,
            &json!({"tokens": [token(2), token(1)], "identity": [token(1)]}),
        );
        assert_eq!(tokens(&state), [token(2), token(1)]);
        assert!(state.receipts[1].1.identity && state.receipts[1].1.facts.len() == 1);
        assert_eq!(reloaded(&root, "contract-a"), [token(2), token(1)]);
        // Proved once for exactly these bytes: a later bare receipt does not unprove it.
        let state = issued(&root, &json!([token(1)]));
        assert!(state.receipts[1].1.identity && state.receipts[1].1.facts.len() == 1);
    }

    #[test]
    fn an_empty_key_never_authenticates() {
        let root = folder("empty-key");
        let receipts = encode(&[(token(1), Proof::default())]);
        let mac = store_mac(b"", "contract-a", &receipts);
        let body = json!({"contract": "contract-a", "receipts": receipts, "mac": mac});
        std::fs::write(root.join(STORE), body.to_string()).unwrap();
        std::fs::write(root.join(STORE_KEY), b"").unwrap();
        assert!(reloaded(&root, "contract-a").is_empty());
    }

    #[test]
    fn malformed_hints_are_no_receipt() {
        let many: Vec<_> = (0..=MAX_RECEIPTS).map(token).collect();
        for value in [
            json!(null),
            json!(many),
            json!({"tokens": token(1)}),
            json!(["A".repeat(64), "0".repeat(63), 7]),
        ] {
            assert!(parse(&value).is_empty(), "{value}");
        }
        let mut short = row(0.0);
        short[0][3] = json!("ab");
        let mut text = row(0.0);
        text[1][0][0] = json!("0");
        for rows in [
            json!([short]),
            json!([text]),
            json!(vec![row(0.0); 9]),
            json!([[1]]),
        ] {
            let parsed = parse(&json!({"tokens": [token(1)], "facts": {token(1): rows}}));
            assert_eq!(parsed, [(token(1), Proof::default())]);
        }
    }

    fn runtime(root: &Path) -> Runtime {
        let file = |name: &str| {
            let path = root.join(name);
            std::fs::write(&path, b"original").unwrap();
            path
        };
        Runtime {
            sdk_version: "8".into(),
            kernel_version: "7".into(),
            decoder: file("_rhino3dm.so"),
            kernel_binding: file("OCP.so"),
            core: file("core.so"),
            sources: vec![file("source.py")],
            geometry: Some(file("geometry.so")),
            candidates: vec![file("candidate.so"), root.join("absent.so")],
        }
    }

    #[test]
    fn every_runtime_binary_changes_the_identity() {
        let root = folder("identity");
        let mut runtime = runtime(&root);
        let library = root.join("libTKBRep.so");
        std::fs::write(&library, b"original").unwrap();
        let unrelated = root.join("unrelated.so");
        std::fs::write(&unrelated, b"original").unwrap();
        let inventory = [&library, &unrelated].map(|p| p.to_str().unwrap().to_owned());
        let identity = |runtime: &Runtime| {
            runtime_identity(&mut Images::default(), runtime, &inventory).unwrap()
        };
        let before = identity(&runtime);
        std::fs::write(&unrelated, b"changed").unwrap();
        assert_eq!(identity(&runtime), before);
        for name in [
            "_rhino3dm.so",
            "OCP.so",
            "core.so",
            "source.py",
            "geometry.so",
            "candidate.so",
            "absent.so",
            "libTKBRep.so",
        ] {
            let path = root.join(name);
            let old = std::fs::read(&path).ok();
            std::fs::write(&path, b"replaced").unwrap();
            assert_ne!(identity(&runtime), before, "{name}");
            match old {
                Some(bytes) => std::fs::write(&path, bytes).unwrap(),
                None => std::fs::remove_file(&path).unwrap(),
            }
            assert_eq!(identity(&runtime), before, "{name}");
        }
        // An old mapping is reported beside the new bytes, never relabelled as them.
        let mut stale = Images::default();
        runtime_identity(&mut stale, &runtime, &inventory).unwrap();
        std::fs::write(&library, b"replaced!").unwrap();
        let old_process = runtime_identity(&mut stale, &runtime, &inventory).unwrap();
        assert_ne!(old_process, before);
        assert_ne!(old_process, identity(&runtime));
        runtime.geometry = None;
        assert_ne!(identity(&runtime), before);
        std::fs::remove_file(&runtime.decoder).unwrap();
        assert!(matches!(
            runtime_identity(&mut Images::default(), &runtime, &inventory),
            Err(Failure::Io(_))
        ));
    }

    #[test]
    fn a_worker_loads_only_the_witnessed_threading_images() {
        let root = folder("threading");
        let path = root.join("libtbb.so.12");
        std::fs::write(&path, b"abc").unwrap();
        let name = path.to_str().unwrap().to_owned();
        let other = root.join("libTKBRep.so").to_str().unwrap().to_owned();
        std::fs::write(&other, b"abc").unwrap();
        let mut images = Images::default();
        let encoded = worker_images(&mut images, &[name.clone(), other.clone()]).unwrap();
        // SHA256 of b"abc", FIPS 180-2 appendix B.1.
        let digest = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert_eq!(encoded, json!([[name, digest]]).to_string());
        assert_eq!(
            qualified_images(&mut images, &encoded),
            Ok(vec![name.clone()])
        );
        for bad in [
            json!([[name, token(0)]]),
            json!([[other, digest]]),
            json!([["libtbb.so.12", digest]]),
            json!([[name, digest], [name, digest]]),
            json!(vec![[&name, digest]; 17]),
            json!({}),
        ] {
            let result = qualified_images(&mut images, &bad.to_string());
            assert!(matches!(result, Err(Failure::Changed(_))), "{bad}");
        }
        std::fs::write(&path, b"replaced").unwrap();
        assert!(matches!(
            worker_images(&mut images, std::slice::from_ref(&name)),
            Err(Failure::Changed(_))
        ));
    }

    #[test]
    fn a_long_reply_is_returned_once_without_running_twice() {
        let root = folder("abi");
        let path = root.join("hints.json");
        let all: Vec<_> = (0..MAX_RECEIPTS).map(token).collect();
        std::fs::write(&path, json!(all).to_string()).unwrap();
        let request = json!({"op": "read_hints", "path": path}).to_string();
        let mut output = vec![0u8; MIN_OUTPUT_CAPACITY];
        let call = |input: &[u8], output: &mut [u8]| unsafe {
            narwhal_admission_json(
                input.as_ptr(),
                input.len(),
                output.as_mut_ptr(),
                output.len(),
            )
        };
        let size = call(request.as_bytes(), &mut output);
        assert!(size > output.len() as isize);
        std::fs::remove_file(&path).unwrap();
        let mut output = vec![0u8; size as usize];
        assert_eq!(call(b"", &mut output), size);
        let reply: Value = serde_json::from_slice(&output).unwrap();
        assert_eq!(reply["value"].as_object().unwrap().len(), MAX_RECEIPTS);
        assert_eq!(call(b"", &mut output), 0);
        let size = call(b"{\"op\":\"unknown\"}", &mut output) as usize;
        assert_eq!(
            &output[..size],
            b"{\"status\":\"error\",\"code\":\"invalid_request\"}"
        );
        assert_eq!(call(b"x", &mut [0; 8]), -1);
    }
}
