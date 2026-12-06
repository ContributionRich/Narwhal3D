//! OURS: Platform-specific bridge transport between the Rust MCP server and the
//! local Narwhal host application.
//!
//! - Unix (`#[cfg(unix)]`): preserves the inherited `AF_UNIX` `SOCK_STREAM`
//!   descriptor passed via `NARWHAL_AUTOMATION_FD` and duplicated with
//!   `F_DUPFD_CLOEXEC`. No listener or network socket is created.
//! - Windows (`#[cfg(windows)]`): private IPv4 loopback TCP strictly bound to
//!   `127.0.0.1:0` (or connecting strictly to `127.0.0.1:<port>`) with a
//!   per-session 256-bit CSPRNG hex bearer token passed ONLY via the inherited
//!   `NARWHAL_AUTOMATION_TOKEN` environment variable (never command-line args),
//!   verified with constant-time comparison, single-peer acceptance, and
//!   immediate teardown on disconnect or auth refusal.

#[cfg(any(windows, test))]
use std::net::{Ipv4Addr, SocketAddrV4};
use std::time::Duration;

#[cfg(any(windows, test))]
pub const AUTH_PREFIX: &str = "narwhal-automation-auth-v1 ";
#[cfg(any(windows, test))]
pub const AUTH_OK_PREFIX: &str = "narwhal-automation-auth-ok-v1 ";
#[cfg(any(windows, test))]
pub const LISTEN_PREFIX: &str = "narwhal-automation-listen-v1 ";
#[cfg(any(windows, test))]
pub const TOKEN_HEX_LEN: usize = 64;
#[cfg(any(windows, test))]
pub const MAX_AUTH_LINE: usize = 128;

#[cfg(unix)]
pub type BridgeStream = tokio::net::UnixStream;

#[cfg(windows)]
pub type BridgeStream = tokio::net::TcpStream;

/// Validate a 32-char lowercase hex session nonce.
pub fn validate_session(session: &str) -> Result<(), &'static str> {
    if session.len() != 32
        || !session
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err("invalid_session");
    }
    Ok(())
}

/// OURS: Validate a 64-char (256-bit) lowercase hex bearer token.
#[cfg(any(windows, test))]
pub fn validate_token(token: &str) -> Result<(), &'static str> {
    if token.len() != TOKEN_HEX_LEN
        || !token
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err("invalid_token");
    }
    Ok(())
}

/// OURS: Constant-time byte-slice comparison for bearer token verification.
#[cfg(any(windows, test))]
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// OURS: Strictly parse a loopback IPv4 endpoint (`127.0.0.1:<nonzero-port>`).
/// Refuses non-loopback IPv4, IPv6, hostnames, whitespace, and port 0.
#[cfg(any(windows, test))]
pub fn parse_loopback_addr(raw: &str) -> Result<SocketAddrV4, &'static str> {
    if raw.is_empty() || raw.bytes().any(|b| b.is_ascii_whitespace()) {
        return Err("non_loopback_addr");
    }
    let addr: SocketAddrV4 = raw.parse().map_err(|_| "non_loopback_addr")?;
    if *addr.ip() != Ipv4Addr::LOCALHOST || addr.port() == 0 {
        return Err("non_loopback_addr");
    }
    Ok(addr)
}

/// Format a bearer auth line (`prefix` + `token` + `\n`).
#[cfg(any(windows, test))]
pub fn format_auth_line(prefix: &str, token: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(prefix.len() + token.len() + 1);
    out.extend_from_slice(prefix.as_bytes());
    out.extend_from_slice(token.as_bytes());
    out.push(b'\n');
    out
}

/// Parse and constant-time verify an incoming bearer auth line (without trailing `\n`).
#[cfg(any(windows, test))]
pub fn verify_auth_line(line: &str, expected_prefix: &str, expected_token: &str) -> bool {
    let Some(candidate) = line.strip_prefix(expected_prefix) else {
        return false;
    };
    if validate_token(candidate).is_err() {
        return false;
    }
    constant_time_eq(candidate.as_bytes(), expected_token.as_bytes())
}

#[cfg(unix)]
pub async fn connect_bridge(_deadline: Duration) -> Result<(BridgeStream, String), &'static str> {
    use std::os::fd::{FromRawFd, OwnedFd};

    let fd: i32 = std::env::var("NARWHAL_AUTOMATION_FD")
        .ok()
        .and_then(|s| s.parse().ok())
        .filter(|fd| *fd >= 3)
        .ok_or("inherited_bridge_required")?;
    let session = std::env::var("NARWHAL_AUTOMATION_SESSION").map_err(|_| "session_required")?;
    validate_session(&session)?;
    // Ownership is explicitly transferred by the trusted launcher via pass_fds.
    // No path lookup, listening socket, arbitrary process launch or network access.
    // fcntl validates the descriptor without borrowing an invalid Rust FD.
    let duplicate = unsafe { libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, 3) };
    if duplicate < 0 {
        return Err("invalid_bridge");
    }
    let owned = unsafe { OwnedFd::from_raw_fd(duplicate) };
    // The launcher transfers this descriptor, so retain no second copy.
    unsafe {
        libc::close(fd);
    }
    let socket = std::os::unix::net::UnixStream::from(owned);
    socket.peer_addr().map_err(|_| "invalid_bridge")?;
    socket.set_nonblocking(true).map_err(|_| "invalid_bridge")?;
    let socket = tokio::net::UnixStream::from_std(socket).map_err(|_| "invalid_bridge")?;
    Ok((socket, session))
}

#[cfg(windows)]
async fn read_bounded_auth_line(
    stream: &mut tokio::net::TcpStream,
) -> Result<String, &'static str> {
    use tokio::io::AsyncReadExt;

    let mut buf = Vec::with_capacity(MAX_AUTH_LINE);
    let mut byte = [0u8; 1];
    loop {
        let n = stream
            .read(&mut byte)
            .await
            .map_err(|_| "bridge_auth_failed")?;
        if n == 0 {
            return Err("bridge_auth_failed");
        }
        if byte[0] == b'\n' {
            break;
        }
        if buf.len() >= MAX_AUTH_LINE {
            return Err("bridge_auth_failed");
        }
        buf.push(byte[0]);
    }
    String::from_utf8(buf).map_err(|_| "bridge_auth_failed")
}

/// OURS: Connect to a launcher/host loopback listener and mutually authenticate
/// with the per-session CSPRNG bearer token.
#[cfg(windows)]
pub async fn connect_loopback_peer(
    addr: SocketAddrV4,
    token: &str,
    deadline: Duration,
) -> Result<tokio::net::TcpStream, &'static str> {
    use tokio::io::AsyncWriteExt;

    validate_token(token)?;
    if *addr.ip() != Ipv4Addr::LOCALHOST || addr.port() == 0 {
        return Err("non_loopback_addr");
    }
    let result = tokio::time::timeout(deadline, async {
        let mut stream = tokio::net::TcpStream::connect(addr)
            .await
            .map_err(|_| "invalid_bridge")?;
        let peer = stream.peer_addr().map_err(|_| "invalid_bridge")?;
        if peer.ip() != Ipv4Addr::LOCALHOST {
            return Err("non_loopback_addr");
        }
        let _ = stream.set_nodelay(true);
        let auth = format_auth_line(AUTH_PREFIX, token);
        stream
            .write_all(&auth)
            .await
            .map_err(|_| "bridge_auth_failed")?;
        stream.flush().await.map_err(|_| "bridge_auth_failed")?;
        let reply = read_bounded_auth_line(&mut stream).await?;
        if !verify_auth_line(&reply, AUTH_OK_PREFIX, token) {
            return Err("bridge_auth_failed");
        }
        Ok(stream)
    })
    .await;
    match result {
        Ok(inner) => inner,
        Err(_) => Err("bridge_auth_timeout"),
    }
}

/// OURS: Bind strictly to `127.0.0.1:0` and accept exactly ONE loopback peer
/// that presents the matching per-session CSPRNG bearer token in constant time.
/// Drops the listener immediately after the single acceptance attempt (fail-closed).
#[cfg(windows)]
pub async fn accept_single_loopback_peer(
    listener: tokio::net::TcpListener,
    token: &str,
    deadline: Duration,
) -> Result<tokio::net::TcpStream, &'static str> {
    use tokio::io::AsyncWriteExt;

    validate_token(token)?;
    let local = listener.local_addr().map_err(|_| "invalid_bridge")?;
    if local.ip() != Ipv4Addr::LOCALHOST {
        return Err("non_loopback_addr");
    }
    let result = tokio::time::timeout(deadline, async {
        let (mut stream, peer) = listener.accept().await.map_err(|_| "invalid_bridge")?;
        // Single-peer acceptance: drop listener immediately so no second peer can connect.
        drop(listener);
        if peer.ip() != Ipv4Addr::LOCALHOST {
            return Err("non_loopback_addr");
        }
        let _ = stream.set_nodelay(true);
        let line = read_bounded_auth_line(&mut stream).await?;
        if !verify_auth_line(&line, AUTH_PREFIX, token) {
            return Err("bridge_auth_failed");
        }
        let ack = format_auth_line(AUTH_OK_PREFIX, token);
        stream
            .write_all(&ack)
            .await
            .map_err(|_| "bridge_auth_failed")?;
        stream.flush().await.map_err(|_| "bridge_auth_failed")?;
        Ok(stream)
    })
    .await;
    match result {
        Ok(inner) => inner,
        Err(_) => Err("bridge_auth_timeout"),
    }
}

#[cfg(windows)]
pub async fn connect_bridge(deadline: Duration) -> Result<(BridgeStream, String), &'static str> {
    let session = std::env::var("NARWHAL_AUTOMATION_SESSION").map_err(|_| "session_required")?;
    validate_session(&session)?;
    let token = std::env::var("NARWHAL_AUTOMATION_TOKEN").map_err(|_| "token_required")?;
    validate_token(&token)?;

    if let Ok(raw_addr) = std::env::var("NARWHAL_AUTOMATION_ADDR") {
        let addr = parse_loopback_addr(&raw_addr)?;
        let stream = connect_loopback_peer(addr, &token, deadline).await?;
        return Ok((stream, session));
    }
    if std::env::var("NARWHAL_AUTOMATION_LISTEN").as_deref() == Ok("1") {
        let listener = tokio::net::TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0))
            .await
            .map_err(|_| "invalid_bridge")?;
        let local = listener.local_addr().map_err(|_| "invalid_bridge")?;
        // Announce the ephemeral loopback endpoint on stderr (stdout is MCP-only).
        eprintln!("{LISTEN_PREFIX}{local}");
        let stream = accept_single_loopback_peer(listener, &token, deadline).await?;
        return Ok((stream, session));
    }
    Err("loopback_bridge_required")
}

#[cfg(unix)]
pub struct TerminateSignal(tokio::signal::unix::Signal);

#[cfg(unix)]
impl TerminateSignal {
    pub fn new() -> Result<Self, &'static str> {
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .map(Self)
            .map_err(|_| "signal_setup_failed")
    }

    pub async fn recv(&mut self) {
        let _ = self.0.recv().await;
    }
}

#[cfg(windows)]
pub struct TerminateSignal;

#[cfg(windows)]
impl TerminateSignal {
    pub fn new() -> Result<Self, &'static str> {
        Ok(Self)
    }

    pub async fn recv(&mut self) {
        std::future::pending::<()>().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const VALID_TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    #[test]
    fn loopback_addr_parser_accepts_only_ipv4_loopback_nonzero_port() {
        let addr = parse_loopback_addr("127.0.0.1:45678").unwrap();
        assert_eq!(*addr.ip(), Ipv4Addr::LOCALHOST);
        assert_eq!(addr.port(), 45678);

        for bad in [
            "",
            "127.0.0.1:0",
            "0.0.0.0:12345",
            "127.0.0.2:12345",
            "192.168.1.10:12345",
            "10.0.0.1:12345",
            "[::1]:12345",
            "localhost:12345",
            " 127.0.0.1:12345",
            "127.0.0.1:12345\n",
            "127.0.0.1:99999",
        ] {
            assert_eq!(
                parse_loopback_addr(bad),
                Err("non_loopback_addr"),
                "expected refusal for {bad:?}"
            );
        }
    }

    #[test]
    fn token_validation_and_constant_time_verify() {
        assert!(validate_token(VALID_TOKEN).is_ok());
        for bad in [
            "",
            "short",
            "0123456789ABCDEF0123456789ABCDEF0123456789ABCDEF0123456789ABCDEF",
            "g123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
            &format!("{VALID_TOKEN}0"),
        ] {
            assert_eq!(validate_token(bad), Err("invalid_token"), "{bad:?}");
        }

        assert!(constant_time_eq(b"abcdef", b"abcdef"));
        assert!(!constant_time_eq(b"abcdef", b"abcdeg"));
        assert!(!constant_time_eq(b"abcdef", b"abcde"));

        let good_line = format!("{AUTH_PREFIX}{VALID_TOKEN}");
        assert!(verify_auth_line(&good_line, AUTH_PREFIX, VALID_TOKEN));
        assert!(!verify_auth_line(&good_line, AUTH_OK_PREFIX, VALID_TOKEN));
        let wrong_token = "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210";
        assert!(!verify_auth_line(
            &format!("{AUTH_PREFIX}{wrong_token}"),
            AUTH_PREFIX,
            VALID_TOKEN
        ));
        assert!(!verify_auth_line("", AUTH_PREFIX, VALID_TOKEN));
        assert!(!verify_auth_line(AUTH_PREFIX, AUTH_PREFIX, VALID_TOKEN));
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn windows_loopback_listener_accepts_single_authenticated_peer_and_refuses_bad_token() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        // Valid mutual auth + single-peer closure.
        let listener = tokio::net::TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let addr = match listener.local_addr().unwrap() {
            std::net::SocketAddr::V4(v4) => v4,
            _ => panic!("expected ipv4"),
        };
        let server_task = tokio::spawn(accept_single_loopback_peer(
            listener,
            VALID_TOKEN,
            Duration::from_secs(3),
        ));
        let mut client = connect_loopback_peer(addr, VALID_TOKEN, Duration::from_secs(3))
            .await
            .unwrap();
        let mut server = server_task.await.unwrap().unwrap();
        // Listener must be closed immediately after single-peer acceptance.
        assert!(tokio::net::TcpStream::connect(addr).await.is_err());
        client.write_all(b"ping\n").await.unwrap();
        let mut buf = [0u8; 5];
        server.read_exact(&mut buf).await.unwrap();
        assert_eq!(&buf, b"ping\n");

        // Wrong bearer token must be refused immediately.
        let listener2 = tokio::net::TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let addr2 = match listener2.local_addr().unwrap() {
            std::net::SocketAddr::V4(v4) => v4,
            _ => panic!("expected ipv4"),
        };
        let bad_task = tokio::spawn(accept_single_loopback_peer(
            listener2,
            VALID_TOKEN,
            Duration::from_secs(3),
        ));
        let wrong_token = "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210";
        let err = connect_loopback_peer(addr2, wrong_token, Duration::from_secs(3))
            .await
            .unwrap_err();
        assert_eq!(err, "bridge_auth_failed");
        assert_eq!(bad_task.await.unwrap().unwrap_err(), "bridge_auth_failed");
    }
}
