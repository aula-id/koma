# Agent Client Protocol (ACP)

Koma can be driven from [Agent Client Protocol (ACP v1)](https://agentclientprotocol.com) clients—such as **T3 Code**, **Zed**, Neovim, Emacs, or JetBrains IDEs—through the community-maintained [`@koma-community/koma-acp`](https://github.com/koma-community/koma-acp) adapter.

The adapter runs on top of Koma's public Open SDK (`koma sdk serve`, protocol v1) via [`@koma-community/sdk`](https://github.com/koma-community/sdk) and requires no changes to Koma's daemon or private IPC.

## Architecture

```text
ACP Client (T3 Code / Zed / IDE)
       │  ACP v1 (newline-delimited JSON-RPC 2.0 over stdin/stdout)
       ▼
   koma-acp (@koma-community/koma-acp)
       │  @koma-community/sdk (JSONL protocol v1 over stdio)
       ▼
installed `koma sdk serve`
       │  Koma daemon IPC
       ▼
Koma coding session daemon (agent, tools, persistence)
```

## Prerequisites

- **Node.js 22 or newer**
- An installed, SDK-capable **`koma`** executable configured with at least one model provider (`koma --version` and `koma sdk --help` must succeed)

## Installation

Install globally from npm:

```sh
npm install -g @koma-community/koma-acp
koma-acp --version
```

Or install from source:

```sh
git clone https://github.com/koma-community/koma-acp.git
cd koma-acp
npm ci
npm run build
npm link
koma-acp --version
```

## Client Setup

### T3 Code

1. Locate the installed executable on the machine running the T3 Code server:
   ```sh
   command -v koma-acp
   ```
2. Open **Settings → Providers → Add provider → Show more → Local ACP command**.
3. Set the display name to **Koma**, enter `koma-acp` (or the absolute path printed above), and leave arguments empty.
4. Save the provider and select **Koma** when starting a new thread.

If T3 Code cannot find `koma` on `PATH`, pass `--koma` and the absolute path from `command -v koma` as two separate arguments.

### Zed

Open **Agent Settings → External Agents → Add Agent → Add Custom Agent**, or add this entry to `settings.json`:

```json
{
  "agent_servers": {
    "Koma": {
      "type": "custom",
      "command": "koma-acp",
      "args": []
    }
  }
}
```

If Zed cannot locate `koma-acp` or `koma`, set `"command"` to the full path of `koma-acp` and `"args"` to `["--koma", "/absolute/path/to/koma"]`.

> **Node version managers (`nvm`, `fnm`, etc.):** Editors and background servers often run with a non-interactive `PATH` that points to an older default `node`. Ensure Node.js 22+ is your default version or point the client to a wrapper script that invokes Node 22+.

## Protocol Mapping

### Session Lifecycle

| ACP method | Koma SDK backing | Notes |
| --- | --- | --- |
| `initialize` | `client.probe()` | Probes Koma capabilities and negotiates ACP v1 |
| `session/new` | `client.create()` | Starts a coding session with `plan: "forbid"` |
| `session/load` | `client.resume()` + `sessions.transcript` | Replays stored messages before returning |
| `session/resume` | `client.resume()` | Reattaches without replaying history |
| `session/list` | `sessions.list({ kind: "coding" })` | Lists coding sessions only (excludes rooms) |
| `session/close` | `session.interrupt()` + `session.detach()` | Cancels any active turn and detaches |
| `session/delete` | `sessions.stop` + `sessions.delete` | Detaches and stops the session before deleting |
| `session/prompt` | `session.submit()` + `session.events()` | Streams `output_append` and `state` updates |
| `session/cancel` | `session.interrupt(turn_id)` | Interrupts active turn and aborts pending approvals |

### Approval Modes & Configuration Options

- **Modes (`session/set_mode`):**
  - `ask` *(default)* — forwards Koma's external tool approval gates via ACP `session/request_permission` (`Allow once`, `Allow all in session`, `Reject`, `Reject all in session`).
  - `auto` — automatically approves tool gates for the rest of the session.
  - `reject` — denies approval-requiring tool gates.
- **Configuration options (`session/set_config_option`):**
  - `mode` — stays in sync with `session/set_mode`.
  - `model` — populated from `config.get` (`view: "session"`); switches user-owned provider Main models via `session.configure`.
  - `thought_level` — populated from `config.effort.get` and updated via `config.effort.set`.
  - `planner_model` — Planner role model (`category: "model_config"`); switches via `session.configure` or reverts to inheriting Main (`inherit_main`) via `config.roles.unassign`.
  - `compactor_model` — Compactor role model (`category: "model_config"`); switches via `session.configure` or reverts to inheriting Main (`inherit_main`) via `config.roles.unassign`.
  - `safeguard_model` — Safeguard (guardrails) classifier model (`category: "model_config"`); switches via `session.configure` or unassigns (`unassigned`) via `config.roles.unassign` (never inherits Main).
  - `awareness_model` — Awareness role model (`category: "model_config"`); switches via `session.configure` or reverts to inheriting Main (`inherit_main`) via `config.roles.unassign`.

### Content, Skills, and Metadata

- **Prompt content blocks:** supports `text`, base64 `image` (materialized as temporary `image_file` attachments and cleaned up after the turn), embedded `resource` (`pasted_text` or `image_file`), and `resource_link`.
- **Slash commands:** effective Koma skills from `skills.list` are advertised via `available_commands_update`.
- **Post-turn metadata:** emits `usage_update` (context tokens and cumulative cost) and `session_info_update` (session title) from `sessions.info`.

## CLI Options

| Flag | Environment variable | Default | Description |
| --- | --- | --- | --- |
| `--koma <path>` | `KOMA_EXECUTABLE` | `koma` | Path to the `koma` executable |
| `--mode <ask\|auto\|reject>` | `KOMA_ACP_MODE` | `ask` | Initial approval mode |
| `--model <model-id>` | `KOMA_ACP_MODEL` | *(Koma default)* | Default Main model ID for new sessions |
| `--planner-model <model>` | `KOMA_ACP_PLANNER_MODEL` | *(Koma config)* | Planner role model override for new sessions |
| `--compactor-model <model>` | `KOMA_ACP_COMPACTOR_MODEL` | *(Koma config)* | Compactor role model override for new sessions |
| `--safeguard-model <model>` | `KOMA_ACP_SAFEGUARD_MODEL` | *(Koma config)* | Safeguard (guardrails) model override for new sessions |
| `--awareness-model <model>` | `KOMA_ACP_AWARENESS_MODEL` | *(Koma config)* | Awareness role model override for new sessions |
| `--no-external-approvals` | — | `false` | Enforce daemon-level `approval: "reject"` with `external_approvals: false` |
| `--timeout-ms <ms>` | — | *(SDK default)* | Timeout for Koma SDK calls in milliseconds |
| `--debug` | `KOMA_ACP_DEBUG=1` | `false` | Write diagnostic logs to `stderr` |

`stdout` is reserved strictly for ACP JSON-RPC frames; all logs go to `stderr`.

## Boundaries

- `koma-acp` is an external adapter built strictly on the public SDK contract (`src-core-sdk/protocol/CONTRACT.md`).
- Plan and mission gates remain unsupported for external approval in SDK v1 and are surfaced as notices rather than auto-approved.
- Dynamic per-session MCP server registration and custom system prompt overrides are not advertised by the adapter.
