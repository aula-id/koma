//! `koma plan-mcp --sock <path>`: the stdio MCP server process the claude CLI
//! starts (named in the child's 0600 `--mcp-config` file). It skips all app init,
//! connects to the daemon's dedicated 0600 Plan socket, sends a one-line hello
//! with the one-time token (from `KOMA_PLAN_MCP_TOKEN`, set in that config file,
//! never argv) and the protocol/version, then copies bytes both ways until either
//! side closes.
//!
//! The protocol number, not the koma version, decides compatibility: after
//! `koma update` the shim binary may be newer than the running daemon, and a
//! byte relay stays compatible.

use serde::{Deserialize, Serialize};

/// Hidden subcommand name.
pub const SUBCOMMAND: &str = "plan-mcp";

/// Env var carrying the one-time token (set via the mcp-config `env` map).
pub const TOKEN_ENV: &str = "KOMA_PLAN_MCP_TOKEN";

/// Handshake protocol. Bump on any incompatible change to the hello or relay.
pub const PROTO: u32 = 1;

/// The shim's first line.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Hello {
    pub koma_plan_mcp: u32,
    pub token: String,
    pub version: String,
}

/// The daemon's reply line.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HelloReply {
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Parse `--sock <path>` from the args after the subcommand.
pub fn parse_sock(args: &[String]) -> Option<std::path::PathBuf> {
    args.windows(2)
        .find(|w| w[0] == "--sock")
        .map(|w| std::path::PathBuf::from(&w[1]))
}

/// Entry point from `main` (before any app init).
pub fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().skip(2).collect();
    let Some(sock) = parse_sock(&args) else {
        anyhow::bail!("usage: koma plan-mcp --sock <path>");
    };
    let token = std::env::var(TOKEN_ENV).unwrap_or_default();
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        run(&sock, &token, std::io::stdin(), std::io::stdout().lock())
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = (sock, token);
        anyhow::bail!("{}", super::UNSUPPORTED_OS)
    }
}

/// Connect, hand-shake, and relay `input` → socket and socket → `output` until
/// the socket closes (the daemon side ends the session) or `input` ends.
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub fn run<I, O>(sock: &std::path::Path, token: &str, input: I, output: O) -> anyhow::Result<()>
where
    I: std::io::Read + Send + 'static,
    O: std::io::Write,
{
    use std::io::{BufRead, BufReader, Read, Write};
    use std::os::unix::net::UnixStream;

    let mut stream = UnixStream::connect(sock)?;
    let hello = Hello {
        koma_plan_mcp: PROTO,
        token: token.to_string(),
        version: env!("CARGO_PKG_VERSION").to_string(),
    };
    let mut line = serde_json::to_vec(&hello)?;
    line.push(b'\n');
    stream.write_all(&line)?;
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut reply = String::new();
    // The reply is one short line; cap what we accept.
    let n = (&mut reader).take(4096).read_line(&mut reply)?;
    if n == 0 {
        anyhow::bail!("koma closed the plan-mcp socket during the handshake");
    }
    let reply: HelloReply = serde_json::from_str(reply.trim())?;
    if !reply.ok {
        anyhow::bail!(
            "koma refused the plan-mcp connection: {}",
            reply.error.unwrap_or_default()
        );
    }
    let mut to_sock = stream.try_clone()?;
    // Detached: std's stdin read cannot be interrupted, so the process exits when
    // the socket side ends rather than waiting for the CLI to close our stdin.
    std::thread::spawn(move || {
        let mut input = input;
        let _ = std::io::copy(&mut input, &mut to_sock);
        let _ = to_sock.shutdown(std::net::Shutdown::Write);
    });
    let mut output = output;
    // Anything already buffered after the reply line goes out first.
    let pending = reader.buffer().to_vec();
    if !pending.is_empty() {
        output.write_all(&pending)?;
        output.flush()?;
    }
    let mut raw = reader.into_inner();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        match std::io::Read::read(&mut raw, &mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                if output.write_all(&buf[..n]).is_err() || output.flush().is_err() {
                    break;
                }
            }
        }
    }
    let _ = stream.shutdown(std::net::Shutdown::Both);
    Ok(())
}

/// Daemon side: validate a hello line against the expected token lookup.
/// Returns the token on success, or the refusal message.
pub fn check_hello(line: &[u8]) -> Result<String, String> {
    let hello: Hello =
        serde_json::from_slice(line).map_err(|_| "malformed plan-mcp hello".to_string())?;
    if hello.koma_plan_mcp != PROTO {
        return Err(format!(
            "plan-mcp protocol {} does not match this koma ({PROTO}); restart the koma session",
            hello.koma_plan_mcp
        ));
    }
    if hello.token.is_empty() {
        return Err("missing plan-mcp token".into());
    }
    Ok(hello.token)
}

/// Constant-time token comparison.
pub fn token_eq(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}
