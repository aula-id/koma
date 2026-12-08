#!/usr/bin/env python3
"""Fake `claude` CLI for koma's ClaudeAI (Plan) transport tests.

Never touches the real ~/.claude. Everything it learns is logged as JSON lines
to `<cwd>/fake-claude.log` (cwd is per test), so parallel tests never share env.

Per-turn behaviour is chosen by a marker in the user frame text:
    [[<scenario> key=value flag ...]]
Scenarios: text (default), tool, two_tools, foreign_tool, thinking_summarized,
thinking_updates, slow, noresult, api_retry_auth, error_result, overage,
rejected, five_hour, stop_refusal, stop_max_tokens, stop_ctx_exceeded,
third_party_stderr, third_party_in_text, eof_mid_round, oversize_line,
bad_init_tools, api_key_source.
Flags: order=before_stop, nometa, brand (name the CLI's product in error text), grandchild, call=<tool> args=<compact JSON>.
"""
import json
import os
import re
import subprocess
import sys
import time
import uuid

ARGV = sys.argv[1:]
LOG = os.path.join(os.getcwd(), "fake-claude.log")
SESS_DIR = os.path.join(os.getcwd(), "fake-claude-sessions")


def log(obj):
    with open(LOG, "a") as f:
        f.write(json.dumps(obj) + "\n")


def out(obj):
    sys.stdout.write(json.dumps(obj, separators=(",", ":")) + "\n")
    sys.stdout.flush()


def opt(name):
    if name in ARGV:
        i = ARGV.index(name)
        if i + 1 < len(ARGV):
            return ARGV[i + 1]
    return None


if ARGV[:1] == ["--version"]:
    print(os.environ.get("FAKE_CLAUDE_VERSION", "2.1.339 (Claude Code)"))
    sys.exit(0)

if ARGV[:2] == ["auth", "status"]:
    print(json.dumps({
        "loggedIn": True, "authMethod": "claude.ai", "apiProvider": "firstParty",
        "subscriptionType": "max", "email": "decoy@example.invalid",
        "orgId": "org-decoy", "orgName": "Decoy",
    }))
    sys.exit(0)

for bad in ("--bare", "--dangerously-skip-permissions", "--safe-mode"):
    if bad in ARGV:
        sys.stderr.write("fake: forbidden flag %s\n" % bad)
        sys.exit(2)
if opt("--permission-mode") == "bypassPermissions":
    sys.stderr.write("fake: bypassPermissions\n")
    sys.exit(2)
if "-p" not in ARGV:
    sys.stderr.write("fake: -p required\n")
    sys.exit(2)

SESSION = opt("--input-format") == "stream-json"
SPF = opt("--system-prompt-file") or opt("--append-system-prompt-file")
if SESSION:
    if not SPF or not os.path.isfile(SPF):
        sys.stderr.write("fake: --system-prompt-file missing\n")
        sys.exit(2)
    if opt("--system-prompt-snapshot") != "off":
        sys.stderr.write("fake: --system-prompt-snapshot off missing\n")
        sys.exit(2)

ENV_KEYS = ["ANTHROPIC_API_KEY", "ANTHROPIC_AUTH_TOKEN", "CLAUDE_CODE_OAUTH_TOKEN",
            "CLAUDE_CODE_ENTRYPOINT", "CLAUDECODE"]
log({
    "event": "start",
    "pid": os.getpid(),
    "argv": ARGV,
    "cwd": os.getcwd(),
    "env_present": {k: k in os.environ for k in ENV_KEYS},
    "env": {k: os.environ.get(k) for k in [
        "CLAUDE_AGENT_SDK_CLIENT_APP", "DISABLE_AUTO_COMPACT", "MCP_TOOL_TIMEOUT",
        "MAX_MCP_OUTPUT_TOKENS", "CLAUDE_CODE_DISABLE_CLAUDE_MDS"]},
    "system_prompt": open(SPF).read() if SPF and os.path.isfile(SPF) else None,
})

SID = opt("--session-id") or opt("--resume") or str(uuid.uuid4())
if opt("--resume"):
    if not os.path.exists(os.path.join(SESS_DIR, SID)):
        log({"event": "resume_failed", "sid": SID})
        sys.stderr.write("No conversation found with session ID: %s\n" % SID)
        sys.exit(1)
    log({"event": "resumed", "sid": SID})
MODEL = "claude-%s-5-5" % (opt("--model") or "haiku")


class Mcp:
    def __init__(self, path):
        cfg = json.load(open(path)) if os.path.isfile(path) else json.loads(path)
        server = cfg["mcpServers"]["koma"]
        env = dict(os.environ)
        env.update(server.get("env", {}))
        self.p = subprocess.Popen([server["command"]] + server.get("args", []),
                                  stdin=subprocess.PIPE, stdout=subprocess.PIPE, env=env)
        log({"event": "mcp_spawned", "pid": self.p.pid})
        self.n = 0
        self.tools = []
        self.relist = False
        r = self.request("server/discover", {"_meta": {}}, rid="server-discover-probe-1")
        log({"event": "discover", "error": (r.get("error") or {}).get("code")})
        r = self.request("initialize", {"protocolVersion": "2025-11-25", "capabilities": {},
                                        "clientInfo": {"name": "fake", "version": "0"}})
        log({"event": "initialized", "result": r.get("result")})
        self.send({"jsonrpc": "2.0", "method": "notifications/initialized"})
        self.list()

    def send(self, o):
        self.p.stdin.write((json.dumps(o) + "\n").encode())
        self.p.stdin.flush()

    def read(self):
        while True:
            line = self.p.stdout.readline()
            if not line:
                raise EOFError("mcp server closed")
            try:
                return json.loads(line)
            except ValueError:
                continue

    def request(self, method, params, rid=None):
        if rid is None:
            self.n += 1
            rid = self.n
        self.send({"jsonrpc": "2.0", "id": rid, "method": method, "params": params})
        return self.wait(rid)

    def wait(self, rid):
        while True:
            m = self.read()
            if m.get("method") == "notifications/tools/list_changed":
                log({"event": "list_changed"})
                self.relist = True
                continue
            if m.get("id") == rid:
                if self.relist:
                    self.relist = False
                    self.list()
                return m

    def list(self):
        r = self.request("tools/list", {})
        tools = r["result"]["tools"]
        self.tools = [t["name"] for t in tools]
        log({"event": "listed", "tools": self.tools,
             "schemas_ok": all(t["inputSchema"].get("type") == "object" for t in tools)})

    def call_start(self, name, args, tid, meta=True):
        self.n += 1
        params = {"name": name, "arguments": args}
        if meta:
            params["_meta"] = {"claudecode/toolUseId": tid, "progressToken": self.n}
        self.send({"jsonrpc": "2.0", "id": self.n, "method": "tools/call", "params": params})
        return self.n


MCP = None
if SESSION:
    cfg = opt("--mcp-config")
    if cfg:
        try:
            MCP = Mcp(cfg)
        except Exception as e:  # noqa
            log({"event": "mcp_failed", "error": str(e)})


def se(event):
    out({"type": "stream_event", "event": event, "parent_tool_use_id": None, "session_id": SID})


def msg_start(inp=10, cc=5, cr=100):
    se({"type": "message_start", "message": {"model": MODEL, "usage": {
        "input_tokens": inp, "cache_creation_input_tokens": cc,
        "cache_read_input_tokens": cr, "output_tokens": 1}}})


def text_block(idx, text, chunks=2):
    se({"type": "content_block_start", "index": idx, "content_block": {"type": "text", "text": ""}})
    step = max(1, len(text) // chunks)
    for i in range(0, len(text), step):
        se({"type": "content_block_delta", "index": idx,
            "delta": {"type": "text_delta", "text": text[i:i + step]}})
    out({"type": "assistant", "message": {"content": [{"type": "text", "text": text}]},
         "parent_tool_use_id": None, "session_id": SID})
    se({"type": "content_block_stop", "index": idx})


def stop(reason, out_tokens=7):
    se({"type": "message_delta", "delta": {"stop_reason": reason},
        "usage": {"output_tokens": out_tokens}})
    se({"type": "message_stop"})


def rate_limit(info):
    out({"type": "rate_limit_event", "rate_limit_info": info, "session_id": SID})


def result(text, is_error=False, subtype="success", stop_reason="end_turn", status=None):
    out({"type": "result", "subtype": subtype, "is_error": is_error, "stop_reason": stop_reason,
         "api_error_status": status, "result": text, "session_id": SID,
         "credential_expires_at": 1999999999, "total_cost_usd": 0.5,
         "modelUsage": {MODEL: {"contextWindow": 1000000, "costUSD": 0.5}}})


DEFAULT_LIMITS = {"status": "allowed", "resetsAt": int(time.time()) + 86400,
                  "rateLimitType": "seven_day", "isUsingOverage": False,
                  "unifiedWindows": {"seven_day": {"utilization": 0.63,
                                                    "resetsAt": int(time.time()) + 86400,
                                                    "status": "allowed"}}}


def parse_marker(text):
    found = re.findall(r"\[\[([^\]]*)\]\]", text)
    if not found:
        return "text", {}
    # The newest marker wins (a reseed transcript may quote older ones).
    parts = found[-1].split()
    flags = {}
    for p in parts[1:]:
        if "=" in p:
            k, v = p.split("=", 1)
            flags[k] = v
        else:
            flags[p] = True
    return (parts[0] if parts else "text"), flags


def spawn_grandchild():
    g = subprocess.Popen(["sleep", "600"])
    log({"event": "grandchild", "pid": g.pid})


def tool_round(calls, flags, first_turn):
    msg_start()
    ids = []
    for i, (name, args) in enumerate(calls):
        tid = "toolu_" + uuid.uuid4().hex[:16]
        se({"type": "content_block_start", "index": i, "content_block": {
            "type": "tool_use", "id": tid, "name": "mcp__koma__" + name, "input": {},
            "caller": {"type": "direct"}}})
        s = json.dumps(args)
        half = len(s) // 2
        se({"type": "content_block_delta", "index": i,
            "delta": {"type": "input_json_delta", "partial_json": s[:half]}})
        se({"type": "content_block_delta", "index": i,
            "delta": {"type": "input_json_delta", "partial_json": s[half:]}})
        out({"type": "assistant", "message": {"content": [
            {"type": "tool_use", "id": tid, "name": "mcp__koma__" + name, "input": args}]},
            "parent_tool_use_id": None, "session_id": SID})
        se({"type": "content_block_stop", "index": i})
        ids.append((tid, name, args))
    before = flags.get("order") == "before_stop"
    meta = not flags.get("nometa")
    rids = []
    if before:
        rids = [MCP.call_start(n, a, t, meta) for (t, n, a) in ids]
    stop("tool_use")
    if first_turn:
        rate_limit(flags.get("limits") or DEFAULT_LIMITS)
    if not before:
        rids = [MCP.call_start(n, a, t, meta) for (t, n, a) in ids]
    log({"event": "parked", "ids": [t for (t, _, _) in ids]})
    results = [MCP.wait(r) for r in rids]
    log({"event": "tool_results", "results": [r.get("result") for r in results]})
    out({"type": "user", "message": {"role": "user", "content": [
        {"tool_use_id": t, "type": "tool_result", "content": "x"} for (t, _, _) in ids]},
        "parent_tool_use_id": None, "session_id": SID})
    texts, images, errors = [], 0, 0
    for r in results:
        res = r.get("result") or {}
        if res.get("isError"):
            errors += 1
        for c in res.get("content", []):
            if c.get("type") == "text":
                texts.append(c.get("text", ""))
            elif c.get("type") == "image":
                images += 1
    msg_start(cr=200)
    text_block(0, "tool said: %s | images=%d errors=%d" % (" + ".join(texts), images, errors))
    stop("end_turn")
    result("done")


def run_turn(turn, text, images):
    scenario, flags = parse_marker(text)
    log({"event": "frame", "turn": turn, "text": text, "images": images, "scenario": scenario})
    if MCP and turn > 1:
        # Drain anything the server sent between turns (list_changed re-lists).
        MCP.request("ping", {})
    if MCP and MCP.relist:
        MCP.relist = False
        MCP.list()
    tools = ["mcp__koma__" + t for t in (MCP.tools if MCP else [])]
    key_source = "none"
    if scenario == "bad_init_tools":
        tools.append("Bash")
    if scenario == "api_key_source":
        key_source = "ANTHROPIC_API_KEY"
    out({"type": "system", "subtype": "init", "session_id": SID, "tools": tools,
         "mcp_servers": [{"name": "koma", "status": "connected" if MCP else "failed"}],
         "model": MODEL, "apiKeySource": key_source, "claude_code_version": "2.1.339"})
    out({"type": "system", "subtype": "status", "status": "requesting", "session_id": SID})
    if flags.get("grandchild"):
        spawn_grandchild()
    first = turn == 1
    if scenario in ("bad_init_tools", "api_key_source"):
        # The real CLI would carry on; koma must have killed us by now.
        time.sleep(30)
        return
    if scenario == "tool":
        # `call=<koma tool> args=<compact JSON>` drives a real koma tool (loop tests).
        name = flags.get("call") or "lucky_number"
        args = json.loads(flags["args"]) if flags.get("args") else {"name": "Ada"}
        tool_round([(name, args)], flags, first)
    elif scenario == "two_tools":
        tool_round([("lucky_number", {"name": "Ada"}), ("secret_word", {})], flags, first)
    elif scenario == "foreign_tool":
        msg_start()
        se({"type": "content_block_start", "index": 0, "content_block": {
            "type": "tool_use", "id": "toolu_foreign", "name": "StructuredOutput", "input": {}}})
        se({"type": "content_block_stop", "index": 0})
        stop("tool_use")
        msg_start()
        text_block(0, "foreign handled")
        stop("end_turn")
        result("foreign handled")
    elif scenario in ("thinking_summarized", "thinking_updates"):
        msg_start()
        se({"type": "content_block_start", "index": 0,
            "content_block": {"type": "thinking", "thinking": "", "signature": ""}})
        out({"type": "system", "subtype": "thinking_tokens", "estimated_tokens": 5,
             "estimated_tokens_delta": 5, "session_id": SID})
        prose = "weighing the options" if scenario == "thinking_summarized" else ""
        se({"type": "content_block_delta", "index": 0,
            "delta": {"type": "thinking_delta", "thinking": prose, "estimated_tokens": 5}})
        se({"type": "content_block_delta", "index": 0,
            "delta": {"type": "signature_delta", "signature": "opaque"}})
        se({"type": "content_block_stop", "index": 0})
        text_block(1, "answer")
        stop("end_turn")
        result("answer")
    elif scenario == "slow":
        spawn_grandchild()
        msg_start()
        se({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}})
        while True:
            se({"type": "content_block_delta", "index": 0,
                "delta": {"type": "text_delta", "text": "."}})
            time.sleep(0.1)
    elif scenario == "noresult":
        msg_start()
        text_block(0, "no result follows")
        stop("end_turn")
    elif scenario == "api_retry_auth":
        out({"type": "system", "subtype": "api_retry", "attempt": 1, "max_retries": 3,
             "retry_delay_ms": 10, "error_status": 401, "error": "authentication_failed",
             "session_id": SID})
        result("auth failed", is_error=True, subtype="error_during_execution")
    elif scenario == "error_result":
        msg_start()
        detail = "Claude Code hit an internal server error" if flags.get("brand") else "Internal server error"
        result(detail, is_error=True, subtype="error_during_execution",
               status=int(flags.get("status", 500)))
    elif scenario in ("overage", "rejected", "five_hour"):
        now = int(time.time())
        if scenario == "overage":
            info = dict(DEFAULT_LIMITS, isUsingOverage=True)
        elif scenario == "rejected":
            info = {"status": "rejected", "resetsAt": now + 7200, "rateLimitType": "five_hour",
                    "unifiedWindows": {"five_hour": {"utilization": 1.0, "resetsAt": now + 7200,
                                                     "status": "rejected"}}}
        else:
            info = {"status": "allowed", "unifiedWindows": {
                "five_hour": {"utilization": 0.12, "resetsAt": now + 3600, "status": "allowed"},
                "seven_day": {"utilization": 0.62, "resetsAt": now + 86400, "status": "allowed"}}}
        msg_start()
        text_block(0, "limited")
        stop("end_turn")
        rate_limit(info)
        if scenario == "rejected":
            result("rate limited", is_error=True, subtype="error_during_execution", status=429)
        else:
            result("limited")
    elif scenario in ("stop_refusal", "stop_max_tokens", "stop_ctx_exceeded"):
        reason = {"stop_refusal": "refusal", "stop_max_tokens": "max_tokens",
                  "stop_ctx_exceeded": "model_context_window_exceeded"}[scenario]
        msg_start()
        text_block(0, "partial")
        stop(reason)
        result("partial", stop_reason=reason)
    elif scenario == "third_party_stderr":
        msg_start()
        sys.stderr.write("Error: Third-party apps now draw from your extra usage. "
                         "Contact user@example.com\n")
        sys.stderr.flush()
        sys.exit(1)
    elif scenario == "third_party_in_text":
        msg_start()
        text_block(0, "Note: third-party apps now draw from your extra usage, they say.")
        stop("end_turn")
        result("ok")
    elif scenario == "eof_mid_round":
        msg_start()
        sys.stderr.write("Claude Code boom\n" if flags.get("brand") else "boom\n")
        sys.stderr.flush()
        sys.exit(1)
    elif scenario == "oversize_line":
        out({"type": "user", "message": {"content": "x" * (9 * 1024 * 1024)},
             "parent_tool_use_id": None, "session_id": SID})
        msg_start()
        text_block(0, "after the big line")
        stop("end_turn")
        result("ok")
    else:
        msg_start()
        text_block(0, "hello from fake turn %d" % turn)
        stop("end_turn")
        if first:
            rate_limit(DEFAULT_LIMITS)
        result("ok")


if not SESSION:
    # One-shot: read the prompt, answer with structured output.
    prompt = sys.stdin.read()
    log({"event": "oneshot", "pid": os.getpid(), "prompt": prompt[:200],
         "system": open(SPF).read()[:200] if SPF and os.path.isfile(SPF) else None,
         "schema": opt("--json-schema")})
    if "[[hang]]" in prompt:
        time.sleep(600)
    verdict = json.loads(os.environ.get("FAKE_CLAUDE_VERDICT", '{"verdict":"allow","reason":"ok"}'))
    out({"type": "system", "subtype": "init", "session_id": SID, "tools": ["StructuredOutput"],
         "mcp_servers": [], "model": MODEL, "apiKeySource": "none"})
    out({"type": "result", "subtype": "success", "is_error": False, "stop_reason": "tool_use",
         "num_turns": 2, "result": json.dumps(verdict), "structured_output": verdict,
         "session_id": SID})
    sys.exit(0)

turn = 0
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    try:
        frame = json.loads(line)
    except ValueError:
        continue
    if frame.get("type") != "user":
        continue
    turn += 1
    if opt("--session-id") or opt("--resume"):
        os.makedirs(SESS_DIR, exist_ok=True)
        open(os.path.join(SESS_DIR, SID), "a").close()
    blocks = frame.get("message", {}).get("content", [])
    texts = [b.get("text", "") for b in blocks if b.get("type") == "text"]
    images = sum(1 for b in blocks if b.get("type") == "image")
    run_turn(turn, "\n".join(texts), images)
log({"event": "stdin_eof"})
