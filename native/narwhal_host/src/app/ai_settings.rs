// SPDX-License-Identifier: GPL-3.0-or-later
//! P-G3: the AI settings' model discovery, the reasoning / insecure-HTTP drafts and
//! the Build switch (Python `ai_settings_popup` + `ai_transport.discover_models` +
//! `NARWHAL_OT_ai_modeling_mode`).
//!
//! Discovery runs on a thread; its result is accepted only while the draft's
//! connection (provider, endpoint, key variable, insecure opt-in) is unchanged
//! (Python `set_discovery`). The key's VALUE is read from the environment for the
//! request only and never stored.

use super::{App, Changed};
use serde_json::Value;
use std::io::{Read, Write};
use std::sync::mpsc::Receiver;
use std::sync::Arc;
use std::time::Duration;

/// Python `MAX_MODELS`.
const MAX_MODELS: usize = 500;
const MAX_RESPONSE: usize = 4 << 20;

/// A pending discovery: the draft connection it was started for, and its result.
pub struct Discovery {
    key: Vec<String>,
    rx: Receiver<Result<Vec<String>, String>>,
}

fn redraw() -> Changed {
    Changed {
        redraw: true,
        ..Default::default()
    }
}

/// Python `discover_models` filtering: chat-capable ids (no embeddings), trimmed,
/// at most 200 chars, no control characters, de-duplicated, at most 500.
pub fn parse_models(body: &Value) -> Result<Vec<String>, String> {
    let data = body
        .get("data")
        .and_then(Value::as_array)
        .ok_or("provider returned an invalid models response")?;
    let mut out: Vec<String> = Vec::new();
    for item in data {
        let Some(id) = item.get("id").and_then(Value::as_str).map(str::trim) else {
            continue;
        };
        if id.is_empty() || id.chars().count() > 200 || id.chars().any(|c| (c as u32) < 32) {
            continue;
        }
        let kind = item
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_lowercase();
        if kind == "embedding" || kind == "embeddings" || out.iter().any(|m| m == id) {
            continue;
        }
        out.push(id.to_string());
        if out.len() >= MAX_MODELS {
            break;
        }
    }
    Ok(out)
}

/// GET `<endpoint>/models` (`/v1/models` for Anthropic) over HTTP or HTTPS, like the
/// Python `discover_models`. HTTPS uses rustls with the bundled Mozilla root set
/// (webpki-roots), so no host TLS library or CA store is needed.
pub fn discover(provider: &str, endpoint: &str, key_var: &str) -> Result<Vec<String>, String> {
    let ep = endpoint.trim();
    let (tls, rest) = if let Some(r) = ep.strip_prefix("https://") {
        (true, r)
    } else if let Some(r) = ep.strip_prefix("http://") {
        (false, r)
    } else {
        return Err("AI endpoint must be an http:// or https:// URL".into());
    };
    let (authority, base) = match rest.find('/') {
        Some(i) => (&rest[..i], rest[i..].trim_end_matches('/')),
        None => (rest, ""),
    };
    let suffix = if provider == "anthropic" {
        "/v1/models"
    } else {
        "/models"
    };
    let key = std::env::var(key_var).unwrap_or_default();
    let mut headers = String::from("Accept: application/json\r\n");
    match provider {
        "anthropic" => {
            if key.is_empty() {
                return Err(format!("set {key_var} before connecting"));
            }
            headers += &format!("x-api-key: {key}\r\nanthropic-version: 2023-06-01\r\n");
        }
        "openai" | "openai_responses" if key.is_empty() => {
            return Err(format!("set {key_var} before connecting"));
        }
        _ if !key.is_empty() => headers += &format!("Authorization: Bearer {key}\r\n"),
        _ => {}
    }
    let has_port = authority
        .rsplit_once(':')
        .is_some_and(|(_, p)| p.parse::<u16>().is_ok())
        && !authority.ends_with(']');
    let addr = if has_port {
        authority.to_string()
    } else {
        format!("{authority}:{}", if tls { 443 } else { 80 })
    };
    let host = addr[..addr.rfind(':').unwrap_or(addr.len())]
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_string();
    use std::net::ToSocketAddrs;
    let sock = addr
        .to_socket_addrs()
        .map_err(|_| "provider connection failed: address".to_string())?
        .next()
        .ok_or("provider connection failed: address")?;
    let tcp = std::net::TcpStream::connect_timeout(&sock, Duration::from_secs(5))
        .map_err(|e| format!("provider connection failed: {:?}", e.kind()))?;
    tcp.set_read_timeout(Some(Duration::from_secs(15))).ok();
    tcp.set_write_timeout(Some(Duration::from_secs(15))).ok();
    let req = format!(
        "GET {base}{suffix} HTTP/1.1\r\nHost: {authority}\r\n{headers}Connection: close\r\n\r\n"
    );
    let raw = if tls {
        let conn = rustls::ClientConnection::new(tls_config(), tls_name(&host)?)
            .map_err(|e| format!("provider TLS failed: {e}"))?;
        exchange(rustls::StreamOwned::new(conn, tcp), &req)?
    } else {
        exchange(tcp, &req)?
    };
    if raw.len() > MAX_RESPONSE {
        return Err("provider response exceeded the size limit".into());
    }
    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or("provider returned invalid model JSON")?;
    let head = String::from_utf8_lossy(&raw[..split]).to_string();
    let status: u16 = head
        .split_whitespace()
        .nth(1)
        .and_then(|c| c.parse().ok())
        .unwrap_or(0);
    if status != 200 {
        return Err(format!("provider models HTTP error {status}"));
    }
    let mut body = raw[split + 4..].to_vec();
    if head
        .to_ascii_lowercase()
        .contains("transfer-encoding: chunked")
    {
        body = dechunk(&body).ok_or("provider returned invalid model JSON")?;
    }
    let v: Value =
        serde_json::from_slice(&body).map_err(|_| "provider returned invalid model JSON")?;
    parse_models(&v)
}

/// One TLS client configuration per process: bundled roots, ring provider.
fn tls_config() -> Arc<rustls::ClientConfig> {
    static CFG: std::sync::OnceLock<Arc<rustls::ClientConfig>> = std::sync::OnceLock::new();
    CFG.get_or_init(|| {
        let roots = rustls::RootCertStore {
            roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
        };
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        Arc::new(
            rustls::ClientConfig::builder_with_provider(provider)
                .with_safe_default_protocol_versions()
                .expect("ring supports the default TLS versions")
                .with_root_certificates(roots)
                .with_no_client_auth(),
        )
    })
    .clone()
}

fn tls_name(host: &str) -> Result<rustls::pki_types::ServerName<'static>, String> {
    rustls::pki_types::ServerName::try_from(host.to_string())
        .map_err(|_| "provider connection failed: address".to_string())
}

/// Send the request and read the whole (bounded) response.
fn exchange(mut s: impl Read + Write, req: &str) -> Result<Vec<u8>, String> {
    s.write_all(req.as_bytes())
        .and_then(|_| s.flush())
        .map_err(|e| format!("provider connection failed: {:?}", e.kind()))?;
    let mut raw = Vec::new();
    match s.take(MAX_RESPONSE as u64 + 1).read_to_end(&mut raw) {
        Ok(_) => {}
        // Servers often close TLS without close_notify after Connection: close.
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof && !raw.is_empty() => {}
        Err(e) => return Err(format!("provider connection failed: {:?}", e.kind())),
    }
    Ok(raw)
}

fn dechunk(mut b: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let eol = b.windows(2).position(|w| w == b"\r\n")?;
        let n = usize::from_str_radix(std::str::from_utf8(&b[..eol]).ok()?.trim(), 16).ok()?;
        if n == 0 {
            return Some(out);
        }
        out.extend_from_slice(b.get(eol + 2..eol + 2 + n)?);
        b = b.get(eol + 4 + n..)?;
    }
}

impl App {
    /// The draft connection discovery results must match.
    fn ai_draft_key(&self) -> Vec<String> {
        let p = &self.hud.chrome_state.ai;
        vec![
            p.providers
                .get(p.provider)
                .map_or(String::new(), |(id, _)| id.clone()),
            p.endpoint.trim().to_string(),
            p.credential_env.trim().to_string(),
            p.allow_insecure.to_string(),
        ]
    }

    /// Refresh models: validate the draft, then discover on a thread.
    pub(super) fn ai_refresh_models(&mut self) -> Changed {
        let key = self.ai_draft_key();
        if self.ai_discovery.as_ref().is_some_and(|d| d.key == key) {
            return redraw();
        }
        let c = crate::ai::AiConfig {
            provider_id: key[0].clone(),
            model: "discovery".into(),
            endpoint: key[1].clone(),
            credential_env: key[2].clone(),
            allow_insecure_remote: self.hud.chrome_state.ai.allow_insecure,
            ..Default::default()
        };
        let p = &mut self.hud.chrome_state.ai;
        if let Err((_, m)) = crate::ai::validate_settings(&c) {
            p.discovery = m;
            return redraw();
        }
        p.discovering = true;
        p.discovery = "Discovering models\u{2026}".into();
        let (tx, rx) = std::sync::mpsc::channel();
        let discover = self.ai_discover.clone();
        let (prov, end, var) = (key[0].clone(), key[1].clone(), key[2].clone());
        std::thread::spawn(move || {
            let r = match discover {
                Some(f) => f(&prov, &end, &var),
                None => discover_impl(&prov, &end, &var),
            };
            let _ = tx.send(r);
        });
        self.ai_discovery = Some(Discovery { key, rx });
        redraw()
    }

    /// Takes a finished discovery; a result for a connection the draft no longer
    /// names is dropped (Python `set_discovery`). Some: something changed.
    pub(super) fn ai_poll_discovery(&mut self) -> Option<Changed> {
        let d = self.ai_discovery.as_ref()?;
        let r = match d.rx.try_recv() {
            Ok(r) => r,
            Err(std::sync::mpsc::TryRecvError::Empty) => return None,
            Err(_) => Err(
                "Discovery did not finish. Try Refresh again; manual entry is available.".into(),
            ),
        };
        let d = self.ai_discovery.take()?;
        let current = self.ai_draft_key();
        let p = &mut self.hud.chrome_state.ai;
        p.discovering = false;
        if d.key != current {
            p.models.clear();
            p.discovery = "Connection changed; refresh models.".into();
            return Some(redraw());
        }
        match r {
            Ok(models) => {
                p.discovery = match models.len() {
                    0 => "No models discovered \u{2014} enter an ID below".into(),
                    1 => "1 model discovered".into(),
                    n => format!("{n} models discovered"),
                };
                p.models = models;
            }
            Err(e) => {
                p.models.clear();
                p.discovery = format!("{e}. Manual entry is available.");
            }
        }
        Some(redraw())
    }

    pub fn ai_discovering(&self) -> bool {
        self.ai_discovery.is_some()
    }

    /// Row `k` of the discovered-models list: the model id.
    pub(super) fn ai_pick_model(&mut self, k: usize) -> Changed {
        let p = &mut self.hud.chrome_state.ai;
        if let Some(m) = p.models.get(k) {
            p.model = m.clone();
        }
        redraw()
    }

    /// Build on/off (Python `ai_modeling_mode`): refused while a turn or review is in
    /// flight; saved as `ai_build_mode`; a failed save leaves Build off.
    pub(super) fn ai_toggle_build(&mut self) -> Changed {
        let p = &mut self.hud.chrome_state.ai;
        if p.busy || p.review.is_some() {
            p.status = "Finish or cancel the current request before switching Build".into();
            return redraw();
        }
        let on = !p.building;
        p.building = on;
        if let Some(path) = self.prefs_path.clone() {
            let written = narwhal_application_core::user_settings::update_preferences(&path, |d| {
                d.insert("ai_build_mode".into(), on.into());
            });
            if written.is_err() {
                let p = &mut self.hud.chrome_state.ai;
                p.building = false;
                p.status = "Build is off for this session; the preference could not be saved. \
                            Check settings-file permissions before restarting."
                    .into();
            }
        }
        redraw()
    }
}

fn discover_impl(provider: &str, endpoint: &str, key_var: &str) -> Result<Vec<String>, String> {
    discover(provider, endpoint, key_var)
}

/// A replacement discovery (tests: no network).
pub type DiscoverFn =
    std::sync::Arc<dyn Fn(&str, &str, &str) -> Result<Vec<String>, String> + Send + Sync>;

#[cfg(test)]
mod tests {
    use super::super::tests::app;
    use super::*;
    use narwhal_host_chrome::Action as A;
    use serde_json::json;

    #[test]
    fn parse_models_filters_like_the_python_discovery() {
        let v = json!({"data":[{"id":" gpt-x "},{"id":"emb","type":"embedding"},
            {"id":"gpt-x"},{"id":"bad\u{1}"},{"id":""},{"nope":1},{"id":"qwen"}]});
        assert_eq!(parse_models(&v).unwrap(), ["gpt-x", "qwen"]);
        assert!(parse_models(&json!({"x":1})).is_err());
    }

    #[test]
    fn https_discovery_uses_tls_with_bundled_roots() {
        // A plain-HTTP listener on the https:// port: the client must start a TLS
        // handshake (ClientHello, record type 0x16), never send a cleartext GET.
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let seen = std::thread::spawn(move || {
            let (mut c, _) = l.accept().unwrap();
            let mut b = [0u8; 5];
            c.read_exact(&mut b).unwrap();
            c.write_all(b"HTTP/1.1 200 OK\r\n\r\n{}").ok();
            b
        });
        let e = discover(
            "openai_compatible",
            &format!("https://127.0.0.1:{port}/v1"),
            "NW_NO_KEY",
        )
        .unwrap_err();
        let head = seen.join().unwrap();
        assert_eq!(head[0], 0x16, "TLS handshake record, got {head:?}");
        assert!(!e.contains("not available"), "{e}");
        // The bundled root set is not empty (no host CA store is consulted).
        assert!(!tls_config().crypto_provider().cipher_suites.is_empty());
        assert!(webpki_roots::TLS_SERVER_ROOTS.len() > 100);
    }

    /// Two mocked models: Refresh, choose one; an endpoint change while discovery
    /// is in flight drops the stale result; Build toggles and refuses mid-review.
    #[test]
    fn refresh_choose_and_reject_stale_discovery() {
        let mut a = app();
        a.ai_discover = Some(std::sync::Arc::new(|_: &str, _: &str, _: &str| {
            Ok(vec!["llama-3".to_string(), "qwen-2".to_string()])
        }));
        a.ai_action(&A::AiToggleSettings);
        a.hud.chrome_state.ai.endpoint = "http://127.0.0.1:1234/v1".into();
        a.ai_action(&A::AiRefreshModels);
        assert!(a.hud.chrome_state.ai.discovering);
        let wait = |a: &mut App| {
            for _ in 0..200 {
                if a.ai_poll_discovery().is_some() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            panic!("discovery never finished");
        };
        wait(&mut a);
        assert_eq!(a.hud.chrome_state.ai.models, ["llama-3", "qwen-2"]);
        a.ai_pick_model(1);
        assert_eq!(a.hud.chrome_state.ai.model, "qwen-2");
        // Stale: the endpoint changes before the result is taken.
        a.ai_action(&A::AiRefreshModels);
        a.hud.chrome_state.ai.endpoint = "http://127.0.0.1:9999/v1".into();
        wait(&mut a);
        assert!(
            a.hud.chrome_state.ai.models.is_empty(),
            "stale result dropped"
        );
        assert_eq!(
            a.hud.chrome_state.ai.discovery,
            "Connection changed; refresh models."
        );
        // A malformed endpoint is refused before any request.
        a.hud.chrome_state.ai.endpoint = "ftp://x".into();
        a.ai_action(&A::AiRefreshModels);
        assert!(!a.hud.chrome_state.ai.discovering);
        // Build on/off; refused while a review waits.
        a.ai_action(&A::AiToggleBuild);
        assert!(a.hud.chrome_state.ai.building);
        a.hud.chrome_state.ai.review = Some("Approve AI change".into());
        a.ai_action(&A::AiToggleBuild);
        assert!(a.hud.chrome_state.ai.building, "not switched mid-review");
    }

    /// Save keeps the insecure and shorter-reasoning drafts; Cancel discards them; only
    /// the key's variable NAME is written.
    #[test]
    fn save_persists_drafts_and_cancel_discards() {
        let dir = std::env::temp_dir().join(format!("nw-ai-set-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let prefs = dir.join("prefs.json");
        let _ = std::fs::remove_file(&prefs);
        let mut a = app();
        a.prefs_path = Some(prefs.clone());
        a.ai_action(&A::AiToggleSettings);
        let p = &mut a.hud.chrome_state.ai;
        p.model = "m".into();
        p.endpoint = "http://10.0.0.2:8080/v1".into();
        a.ai_action(&A::AiSaveSettings);
        assert!(
            a.hud.chrome_state.ai.status.contains("not saved"),
            "remote http refused"
        );
        a.ai_action(&A::AiToggleInsecure);
        a.ai_action(&A::AiToggleReasoning);
        a.ai_action(&A::AiSaveSettings);
        assert_eq!(a.hud.chrome_state.ai.status, "Settings saved");
        assert!(a.ai_config.allow_insecure_remote && a.ai_config.short_reasoning);
        let text = std::fs::read_to_string(&prefs).unwrap();
        assert!(
            text.contains("\"ai_compatible_short_reasoning\": true")
                || text.contains("\"ai_compatible_short_reasoning\":true"),
            "{text}"
        );
        a.ai_action(&A::AiToggleSettings);
        a.ai_action(&A::AiToggleInsecure);
        a.ai_action(&A::AiCancelSettings);
        assert!(
            a.hud.chrome_state.ai.allow_insecure,
            "Cancel restored the saved value"
        );
        std::fs::remove_dir_all(dir).ok();
    }
}
