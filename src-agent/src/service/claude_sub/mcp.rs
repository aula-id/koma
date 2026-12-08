//! koma's tools served to the claude CLI as MCP server `koma`, and the parking of
//! `tools/call` until koma's own loop (deny list, TAC classifier, human approval,
//! modes) has produced the result.
//!
//! A hand-written newline-delimited JSON-RPC 2.0 server (not rmcp's server
//! feature): it must tolerate unknown methods and protocol versions.
//!
//! | message | behaviour |
//! |---|---|
//! | `initialize` | echo the client's protocol version; advertise `tools.listChanged` |
//! | `tools/list` | the current advertised set (wire names, normalised schemas) |
//! | `tools/call` | park on `_meta["claudecode/toolUseId"]` (FIFO on name+args without it) |
//! | `ping` | `{}` |
//! | any other request (`server/discover`, …) | error `-32601` |
//! | notifications | ignored |
//! | (server → client) `notifications/tools/list_changed` | when the tool set changes |
//!
//! `tools/call` may arrive before or after the stream's `message_stop`; results
//! may arrive before or after the call. Both orders are handled (`parked`,
//! `ready`, `unmatched`).

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;

use super::map::{Announced, TOOL_PREFIX};

/// Longest full tool name the API accepts.
pub const MAX_TOOL_NAME: usize = 64;

/// Longest wire name, so `mcp__koma__<wire>` fits [`MAX_TOOL_NAME`].
pub const MAX_WIRE_NAME: usize = MAX_TOOL_NAME - TOOL_PREFIX.len();

/// Cap on one JSON-RPC line from the client (tool args are ≤ 4 MB).
const LINE_CAP: usize = 8 * 1024 * 1024;

/// Cap on results held for calls that have not arrived yet.
const READY_CAP: usize = 256;

/// One tool as koma advertises it.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolSpec {
    /// koma's name (built-in, or `mcp__<server>__<tool>` for user MCP tools).
    pub name: String,
    pub description: String,
    pub schema: Value,
}

/// One content block of a tool result.
#[derive(Debug, Clone, PartialEq)]
pub enum Content {
    Text(String),
    /// (mime, base64 data)
    Image { mime: String, data: String },
}

/// The result koma hands back for one tool call.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolOutcome {
    pub content: Vec<Content>,
    pub is_error: bool,
}

impl ToolOutcome {
    #[allow(dead_code)] // Contract for U4/U5/U8.
    pub fn text(text: impl Into<String>) -> Self {
        Self {
            content: vec![Content::Text(text.into())],
            is_error: false,
        }
    }

    pub fn error(text: impl Into<String>) -> Self {
        Self {
            content: vec![Content::Text(text.into())],
            is_error: true,
        }
    }

    fn to_json(&self) -> Value {
        let content: Vec<Value> = self
            .content
            .iter()
            .map(|c| match c {
                Content::Text(t) => json!({"type": "text", "text": t}),
                Content::Image { mime, data } => {
                    json!({"type": "image", "data": data, "mimeType": mime})
                }
            })
            .collect();
        json!({"content": content, "isError": self.is_error})
    }
}

// ─── Name map ────────────────────────────────────────────────────────────────

fn fnv(s: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in s.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

fn valid_wire_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '-'
}

/// Bijective koma name ↔ wire name map. Names that fit and use only
/// `[A-Za-z0-9_-]` pass through; others are sanitised and shortened with a hash
/// suffix (review #4). Collisions get a further suffix.
#[derive(Debug, Default, Clone)]
pub struct NameMap {
    to_wire: HashMap<String, String>,
    to_koma: HashMap<String, String>,
}

impl NameMap {
    pub fn build<'a>(names: impl IntoIterator<Item = &'a str>) -> Self {
        let mut m = NameMap::default();
        for name in names {
            if m.to_wire.contains_key(name) {
                continue;
            }
            let mut wire = Self::candidate(name);
            let mut salt = 0u32;
            while m.to_koma.contains_key(&wire) {
                salt += 1;
                wire = Self::hashed(name, &format!("{name}#{salt}"));
            }
            m.to_wire.insert(name.to_string(), wire.clone());
            m.to_koma.insert(wire, name.to_string());
        }
        m
    }

    fn candidate(name: &str) -> String {
        if !name.is_empty() && name.len() <= MAX_WIRE_NAME && name.chars().all(valid_wire_char) {
            return name.to_string();
        }
        Self::hashed(name, name)
    }

    fn hashed(name: &str, seed: &str) -> String {
        let clean: String = name
            .chars()
            .map(|c| if valid_wire_char(c) { c } else { '_' })
            .collect();
        let suffix = format!("_{:08x}", fnv(seed) as u32);
        let keep = MAX_WIRE_NAME - suffix.len();
        let head: String = clean.chars().take(keep).collect();
        format!("{head}{suffix}")
    }

    pub fn wire(&self, koma: &str) -> Option<&str> {
        self.to_wire.get(koma).map(String::as_str)
    }

    pub fn koma(&self, wire: &str) -> Option<&str> {
        self.to_koma.get(wire).map(String::as_str)
    }
}

/// Make an MCP `inputSchema`: always an object schema with `properties`.
pub fn normalize_schema(schema: &Value) -> Value {
    let mut obj = match schema {
        Value::Object(m) => m.clone(),
        _ => serde_json::Map::new(),
    };
    let is_object = obj.get("type").and_then(Value::as_str) == Some("object");
    if !is_object {
        // A non-object root (or a missing type) is wrapped as an empty object.
        if obj.contains_key("type") || obj.is_empty() {
            obj = serde_json::Map::new();
        }
        obj.insert("type".into(), Value::String("object".into()));
    }
    if !obj.get("properties").is_some_and(Value::is_object) {
        obj.insert("properties".into(), json!({}));
    }
    Value::Object(obj)
}

/// Canonical JSON text (sorted keys) for FIFO matching on args.
fn canonical(args: &str) -> String {
    match serde_json::from_str::<Value>(args) {
        Ok(v) => canonical_value(&v),
        Err(_) => args.trim().to_string(),
    }
}

fn canonical_value(v: &Value) -> String {
    match v {
        Value::Object(m) => {
            let mut keys: Vec<&String> = m.keys().collect();
            keys.sort();
            let parts: Vec<String> = keys
                .into_iter()
                .map(|k| format!("{}:{}", Value::String(k.clone()), canonical_value(&m[k])))
                .collect();
            format!("{{{}}}", parts.join(","))
        }
        Value::Array(a) => format!(
            "[{}]",
            a.iter().map(canonical_value).collect::<Vec<_>>().join(",")
        ),
        other => other.to_string(),
    }
}

// ─── Bridge ──────────────────────────────────────────────────────────────────

#[derive(Debug)]
struct Pending {
    id: String,
    wire_name: String,
    args: String,
}

#[derive(Debug)]
struct Unmatched {
    rpc_id: Value,
    wire_name: String,
    args: String,
}

#[derive(Default)]
struct State {
    tools: Vec<ToolSpec>,
    names: NameMap,
    tools_hash: u64,
    /// Writer of the live connection (one per child).
    out: Option<mpsc::UnboundedSender<String>>,
    /// The client listed tools at least once (list_changed is only useful then).
    listed: bool,
    /// Announced by the stream, `tools/call` not seen yet.
    pending: VecDeque<Pending>,
    /// tool_use id → JSON-RPC id of the parked `tools/call`.
    parked: HashMap<String, Value>,
    /// Results that arrived before their `tools/call`.
    ready: HashMap<String, ToolOutcome>,
    /// `tools/call` without `_meta` that matched no announced call yet.
    unmatched: Vec<Unmatched>,
    /// Set once the child is gone: new calls fail at once.
    closed: Option<String>,
}

/// Per-child MCP bridge. Shared by the stream reader (announces calls), the
/// transport (delivers results, sets tools) and the JSON-RPC connection.
#[derive(Default)]
pub struct Bridge {
    st: Mutex<State>,
}

fn hash_tools(tools: &[ToolSpec]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for t in tools {
        for part in [t.name.as_str(), t.description.as_str(), &t.schema.to_string()] {
            h ^= fnv(part);
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    h
}

fn response(id: &Value, result: Value) -> String {
    json!({"jsonrpc": "2.0", "id": id, "result": result}).to_string()
}

fn error_response(id: &Value, code: i64, message: &str) -> String {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}}).to_string()
}

impl Bridge {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// Replace the advertised tool set. Sends `notifications/tools/list_changed`
    /// when it changed and the client already listed.
    pub fn set_tools(&self, tools: Vec<ToolSpec>) {
        let Ok(mut st) = self.st.lock() else { return };
        let h = hash_tools(&tools);
        if h == st.tools_hash && !st.tools.is_empty() {
            return;
        }
        let changed = st.tools_hash != 0 || !st.tools.is_empty();
        st.names = NameMap::build(tools.iter().map(|t| t.name.as_str()));
        st.tools = tools;
        st.tools_hash = h;
        if changed && st.listed {
            if let Some(out) = &st.out {
                let _ = out.send(
                    json!({"jsonrpc": "2.0", "method": "notifications/tools/list_changed"})
                        .to_string(),
                );
            }
        }
    }

    /// koma's name for a wire name (without prefix).
    pub fn koma_name(&self, wire: &str) -> Option<String> {
        self.st.lock().ok()?.names.koma(wire).map(str::to_string)
    }

    /// The wire name for a koma name.
    #[allow(dead_code)] // Contract for U4/U5/U8.
    pub fn wire_name(&self, koma: &str) -> Option<String> {
        self.st.lock().ok()?.names.wire(koma).map(str::to_string)
    }

    /// Announce the koma tool calls of a finished tool_use message.
    pub fn expect(&self, calls: &[Announced]) {
        let Ok(mut st) = self.st.lock() else { return };
        for c in calls {
            if st.parked.contains_key(&c.id) || st.pending.iter().any(|p| p.id == c.id) {
                continue;
            }
            // A `tools/call` without `_meta` may already be waiting for it.
            let canon = canonical(&c.args);
            if let Some(i) = st
                .unmatched
                .iter()
                .position(|u| u.wire_name == c.wire_name && canonical(&u.args) == canon)
            {
                let u = st.unmatched.remove(i);
                if let Some(outcome) = st.ready.remove(&c.id) {
                    Self::send(&st, response(&u.rpc_id, outcome.to_json()));
                } else {
                    st.parked.insert(c.id.clone(), u.rpc_id);
                }
                continue;
            }
            st.pending.push_back(Pending {
                id: c.id.clone(),
                wire_name: c.wire_name.clone(),
                args: c.args.clone(),
            });
        }
    }

    /// Whether `id` is a tool call this bridge is waiting to answer.
    pub fn knows(&self, id: &str) -> bool {
        let Ok(st) = self.st.lock() else { return false };
        st.parked.contains_key(id) || st.pending.iter().any(|p| p.id == id)
    }

    /// Ids still waiting for a result (announced or parked).
    pub fn open_ids(&self) -> Vec<String> {
        let Ok(st) = self.st.lock() else {
            return Vec::new();
        };
        let mut v: Vec<String> = st.parked.keys().cloned().collect();
        v.extend(
            st.pending
                .iter()
                .filter(|p| !st.ready.contains_key(&p.id))
                .map(|p| p.id.clone()),
        );
        v
    }

    /// Whether any call is parked or announced and unanswered.
    pub fn has_open_calls(&self) -> bool {
        let Ok(st) = self.st.lock() else { return false };
        !st.parked.is_empty() || !st.pending.is_empty() || !st.unmatched.is_empty()
    }

    fn send(st: &State, line: String) {
        if let Some(out) = &st.out {
            let _ = out.send(line);
        }
    }

    /// Deliver koma's result for tool call `id`. Answers the parked call, or keeps
    /// the result until the call arrives. Returns whether `id` was known.
    pub fn deliver(&self, id: &str, outcome: ToolOutcome) -> bool {
        let Ok(mut st) = self.st.lock() else {
            return false;
        };
        if let Some(rpc_id) = st.parked.remove(id) {
            Self::send(&st, response(&rpc_id, outcome.to_json()));
            return true;
        }
        let Some(i) = st.pending.iter().position(|p| p.id == id) else {
            return false;
        };
        let p = st.pending.remove(i);
        // A `tools/call` without `_meta` for this name+args may be waiting.
        let canon = p.as_ref().map(|p| canonical(&p.args));
        if let Some(p) = &p {
            if let Some(j) = st.unmatched.iter().position(|u| {
                u.wire_name == p.wire_name && Some(canonical(&u.args)) == canon
            }) {
                let u = st.unmatched.remove(j);
                Self::send(&st, response(&u.rpc_id, outcome.to_json()));
                return true;
            }
        }
        if st.ready.len() >= READY_CAP {
            if let Some(k) = st.ready.keys().next().cloned() {
                st.ready.remove(&k);
            }
        }
        st.ready.insert(id.to_string(), outcome);
        // Keep it announced so the call still matches by id.
        if let Some(p) = p {
            st.pending.push_front(p);
        }
        true
    }

    /// Answer every waiting call with an error and forget pending state. Later
    /// calls are answered at once with `reason` until [`Bridge::reopen`].
    pub fn fail_all(&self, reason: &str) {
        let Ok(mut st) = self.st.lock() else { return };
        let outcome = ToolOutcome::error(reason);
        let parked: Vec<Value> = st.parked.drain().map(|(_, v)| v).collect();
        let unmatched: Vec<Value> = st.unmatched.drain(..).map(|u| u.rpc_id).collect();
        for rpc_id in parked.iter().chain(unmatched.iter()) {
            Self::send(&st, response(rpc_id, outcome.to_json()));
        }
        st.pending.clear();
        st.ready.clear();
        st.closed = Some(reason.to_string());
    }

    /// Accept calls again after a [`Bridge::fail_all`] (a new round started).
    pub fn reopen(&self) {
        if let Ok(mut st) = self.st.lock() {
            st.closed = None;
        }
    }

    fn attach(&self, out: mpsc::UnboundedSender<String>) {
        if let Ok(mut st) = self.st.lock() {
            st.out = Some(out);
            st.listed = false;
        }
    }

    /// Attach a capture writer as if a client were connected (tests).
    #[cfg(test)]
    pub fn attach_for_test(&self, out: mpsc::UnboundedSender<String>) {
        self.attach(out);
    }

    fn detach(&self) {
        if let Ok(mut st) = self.st.lock() {
            st.out = None;
            // The client is gone: nothing parked can ever be answered on it.
            st.parked.clear();
            st.unmatched.clear();
        }
    }

    /// Handle one JSON-RPC message; returns the immediate reply, if any.
    pub fn handle(&self, msg: &Value) -> Option<String> {
        let method = msg.get("method").and_then(Value::as_str);
        let id = msg.get("id").cloned();
        let Some(id) = id.filter(|v| !v.is_null()) else {
            // Notifications (initialized, cancelled, …) and stray responses.
            return None;
        };
        match method {
            Some("initialize") => {
                let version = msg
                    .pointer("/params/protocolVersion")
                    .and_then(Value::as_str)
                    .unwrap_or("2025-06-18");
                Some(response(
                    &id,
                    json!({
                        "protocolVersion": version,
                        "capabilities": {"tools": {"listChanged": true}},
                        "serverInfo": {"name": "koma", "version": env!("CARGO_PKG_VERSION")},
                    }),
                ))
            }
            Some("ping") => Some(response(&id, json!({}))),
            Some("tools/list") => {
                let Ok(mut st) = self.st.lock() else {
                    return Some(error_response(&id, -32603, "internal error"));
                };
                st.listed = true;
                let tools: Vec<Value> = st
                    .tools
                    .iter()
                    .map(|t| {
                        json!({
                            "name": st.names.wire(&t.name).unwrap_or(&t.name),
                            "description": t.description,
                            "inputSchema": normalize_schema(&t.schema),
                        })
                    })
                    .collect();
                Some(response(&id, json!({"tools": tools})))
            }
            Some("tools/call") => self.on_call(id, msg),
            Some(_) | None => Some(error_response(&id, -32601, "method not found")),
        }
    }

    fn on_call(&self, rpc_id: Value, msg: &Value) -> Option<String> {
        let Ok(mut st) = self.st.lock() else {
            return Some(error_response(&rpc_id, -32603, "internal error"));
        };
        if let Some(reason) = &st.closed {
            return Some(response(&rpc_id, ToolOutcome::error(reason.clone()).to_json()));
        }
        let wire_name = msg
            .pointer("/params/name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let args = msg
            .pointer("/params/arguments")
            .map(Value::to_string)
            .unwrap_or_else(|| "{}".into());
        let use_id = msg
            .pointer("/params/_meta/claudecode~1toolUseId")
            .and_then(Value::as_str)
            .map(str::to_string)
            .or_else(|| {
                // FIFO fallback on (name, canonical args) against announced calls.
                let canon = canonical(&args);
                st.pending
                    .iter()
                    .find(|p| p.wire_name == wire_name && canonical(&p.args) == canon)
                    .map(|p| p.id.clone())
            });
        let Some(use_id) = use_id else {
            st.unmatched.push(Unmatched {
                rpc_id,
                wire_name,
                args,
            });
            return None;
        };
        st.pending.retain(|p| p.id != use_id);
        if let Some(outcome) = st.ready.remove(&use_id) {
            return Some(response(&rpc_id, outcome.to_json()));
        }
        st.parked.insert(use_id, rpc_id);
        None
    }
}

/// Serve one MCP client connection until EOF. Parked calls are answered from
/// [`Bridge::deliver`] / [`Bridge::fail_all`] through the same writer.
pub async fn serve<R, W>(reader: R, mut writer: W, bridge: Arc<Bridge>)
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin + Send + 'static,
{
    let (tx, mut rx) = mpsc::unbounded_channel::<String>();
    bridge.attach(tx.clone());
    let write_task = async move {
        while let Some(mut line) = rx.recv().await {
            line.push('\n');
            if writer.write_all(line.as_bytes()).await.is_err() {
                break;
            }
            if writer.flush().await.is_err() {
                break;
            }
        }
    };
    let read_task = async {
        let mut reader = BufReader::new(reader);
        let mut buf = Vec::new();
        loop {
            buf.clear();
            match read_capped_line(&mut reader, &mut buf, LINE_CAP).await {
                Ok(None) => break,
                Ok(Some(false)) => continue, // oversize: dropped
                Ok(Some(true)) => {}
                Err(_) => break,
            }
            let Ok(msg) = serde_json::from_slice::<Value>(&buf) else {
                continue;
            };
            if let Some(reply) = bridge.handle(&msg) {
                let _ = tx.send(reply);
            }
            if buf.capacity() > 256 * 1024 {
                buf = Vec::new();
            }
        }
        bridge.detach();
        drop(tx);
    };
    tokio::join!(read_task, write_task);
}

/// Read one `\n`-terminated line into `buf` (without the newline), keeping at
/// most `cap` bytes. `Ok(None)` = EOF, `Ok(Some(false))` = line over the cap
/// (discarded), `Ok(Some(true))` = a line.
pub async fn read_capped_line<R: tokio::io::AsyncBufRead + Unpin>(
    r: &mut R,
    buf: &mut Vec<u8>,
    cap: usize,
) -> std::io::Result<Option<bool>> {
    let mut over = false;
    let mut any = false;
    loop {
        let chunk = r.fill_buf().await?;
        if chunk.is_empty() {
            return Ok(if any { Some(!over) } else { None });
        }
        any = true;
        let (used, done) = match chunk.iter().position(|b| *b == b'\n') {
            Some(i) => (i + 1, true),
            None => (chunk.len(), false),
        };
        let data = if done { &chunk[..used - 1] } else { &chunk[..used] };
        if !over {
            if buf.len() + data.len() > cap {
                over = true;
                buf.clear();
                buf.shrink_to(64 * 1024);
            } else {
                buf.extend_from_slice(data);
            }
        }
        r.consume(used);
        if done {
            return Ok(Some(!over));
        }
    }
}
