import { useRef } from "react"
import { useTerminalDimensions } from "@opentui/react"
import { select, replaceField } from "./actions.ts"
import type { MenuData } from "./data.ts"
import type { Theme } from "../theme.ts"
import { Action, Document, InputField, Lines, Note, OVERLAY_BODY, Panel, Paragraphs, sendKey, useBodyHeight, type Line } from "./bits.tsx"
import { editorFrom, TextEditor } from "./editor.tsx"
import { clip, flag, num, rec, rows, str, strings, type Rec } from "./read.ts"
import { UsageBoard } from "./usage.tsx"

export function helpView(body: MenuData["Help"] & Rec, theme: Theme, onMove: (index: number) => void) {
  const all = rows(body.all)
  const filtered = Array.isArray(body.filtered_idx) ? body.filtered_idx.map(num) : all.map((_, index) => index)
  const lines: Line[] = filtered.map((index) => {
    const row = all[index] ?? {}
    return { label: str(row.key), detail: str(row.desc), dim: str(row.kind) === "keybinding", aligned: true }
  })
  const update = Array.isArray(body.update) ? body.update : null
  return {
    title: "Help",
    hint: "Search (type) · Select (↑↓) · Back (esc)",
    children: (
      <box flexDirection="column" flexGrow={1} flexBasis={0} minHeight={0}>
        <InputField field="query" label="Search commands and shortcuts" value={str(body.query)} placeholder="Search help" active theme={theme} />
        {update ? <Note text={`update ${str(update[0])}`} theme={theme} color={theme.success} /> : null}
        <Panel title={`Help · ${lines.length}`} hot={false} theme={theme}><Lines rows={lines} selected={num(body.selected)} theme={theme} onPress={onMove} /></Panel>
      </box>
    ),
  }
}

export function effortView(body: MenuData["Effort"] & Rec, theme: Theme, onMove: (index: number) => void) {
  const lines: Line[] = strings(body.options).map((label) => ({ label }))
  const note = str(body.note)
  return {
    title: "effort",
    hint: "Select (↑↓) · Set (enter) · Cancel (esc)",
    children: (
      <box flexDirection="column" flexGrow={1} flexBasis={0} minHeight={0}>
        <Lines rows={lines} selected={num(body.selected)} visible={OVERLAY_BODY - (note ? 1 : 0)} theme={theme} onPress={onMove} />
        {note ? <Note text={note} theme={theme} /> : null}
      </box>
    ),
  }
}

export function modelView(body: Rec, theme: Theme, onMove: (index: number) => void, send: (request: unknown) => void) {
  const sub = str(body.sub) || "model"
  if (sub === "help") {
    return {
      title: "model",
      hint: "Back (esc)",
      children: <Paragraphs lines={strings(body.lines).slice(0, 16)} theme={theme} />,
    }
  }
  const options = Array.isArray(body.options) ? body.options : []
  const indices = Array.isArray(body.filtered_indices) ? body.filtered_indices.map(num) : options.map((_, index) => index)
  const searchable = sub === "role_pick" || sub === "agent_pick"
  const lines: Line[] = indices.map(index => options[index]).map((row) => {
    if (Array.isArray(row)) return { label: str(row[1] ?? row[0]) }
    return { label: str(row) }
  })
  const empty = searchable && lines.length === 0
  const title = sub === "roles" ? "model · roles" : sub === "role_pick" ? `model · ${str(body.role)}` : sub === "agent_pick" ? `model · ${str(body.agent_name)}` : sub.replaceAll("_", " ")
  const base = sub === "roles" ? "Select role (↑↓) · Open (enter) · Close (esc)" : `${str(body.note)} · Set (enter) · Back (esc)`.replace(/^ · /, "")
  return {
    title,
    // Letters belong to the search box once a model list is open, so the settings shortcuts go.
    hint: searchable ? (empty ? "Search (type) · Back (esc)" : "Search (type) · Select (↑↓) · Set (enter) · Back (esc)") : <ShortcutHint base={base} title={title} theme={theme} />,
    corner: searchable ? undefined : <SettingsShortcuts title={title} theme={theme} send={send} />,
    children: <box flexGrow={1} flexBasis={0} minHeight={0} flexDirection="column">
      {searchable ? <box flexShrink={0} paddingLeft={1} paddingRight={1}><InputField key={`${sub}:${str(body.role) || str(body.agent_name)}`} field="query" label="Search models" value={str(body.query)} placeholder="Name, model ID, or provider" active theme={theme} onChange={value => replaceField(send, "query", value)} /></box> : null}
      {searchable && str(body.query) && !lines.length ? <text fg={theme.dim}>{` No models match "${str(body.query)}"`}</text> : <Lines rows={lines} selected={num(body.cursor)} theme={theme} visible={OVERLAY_BODY - (searchable ? 3 : 0)} onPress={visibleIndex => {
        const index=indices[visibleIndex]
        if(index == null) return
        const row=options[index]
        const id=Array.isArray(row) ? row[0] == null ? "__inherit__" : str(row[0]) : undefined
        select(send, index, "models", id)
        send({SendKey:{code:"Enter",mods:0}})
      }} />}
    </box>,
  }
}

export function todoView(body: Rec, theme: Theme, wide: boolean, onMove: (index: number) => void) {
  const items = rows(body.items)
  const selected = num(body.selected)
  const lines: Line[] = items.map((row) => ({
    label: str(row.content) || "task",
    split: true,
    badge: { text: str(row.status), role: statusRole(str(row.status)) },
    dim: str(row.status) === "completed" || str(row.status) === "cancelled",
  }))
  const current = items[selected]
  return {
    title: "todo",
    hint: "↑↓ or j k · enter toggle · esc close",
    children: side(wide, theme, lines, selected, onMove, current ? [str(current.content), str(current.status), str(current.priority)] : ["no tasks"]),
  }
}

export function bashView(body: Rec, theme: Theme, wide: boolean, onMove: (index: number) => void) {
  const jobs = rows(body.jobs)
  const selected = num(body.selected)
  const lines: Line[] = jobs.map((row) => ({
    label: str(row.command) || "job",
    split: true,
    badge: { text: shortStatus(str(row.status)), role: statusRole(str(row.status)) },
    dim: !flag(row.running),
  }))
  const current = jobs[selected]
  const tail = str(current?.output_tail).split("\n").slice(-6)
  const detail = current
    ? [str(current.command), str(current.status), `${str(current.elapsed_secs)}s`, ...tail]
    : ["no jobs"]
  return {
    title: "bash",
    hint: "↑↓ · ctrl+x kill · any other key closes",
    children: side(wide, theme, lines, selected, onMove, detail, true),
  }
}

export function skillView(body: Rec, theme: Theme, onMove: (index: number) => void) {
  const all = rows(body.all)
  const filtered = Array.isArray(body.filtered_idx) ? body.filtered_idx.map(num) : all.map((_, index) => index)
  const lines: Line[] = filtered.map((index) => {
    const row = all[index] ?? {}
    return { label: str(row.name), toggle: flag(row.is_active), toggleLayout: "before" as const, detail: clip(str(row.description), 40) }
  })
  const chip = str(body.chip) || "all"
  const chips = ["all", "active"]
  if (!chips.includes(chip)) chips.push(chip)
  return {
    title: "skills",
    hint: "type search · ←→ filter · enter · esc",
    children: (
      <box flexDirection="column" flexGrow={1} flexBasis={0} minHeight={0}>
        <box height={1} flexShrink={0} paddingLeft={1}><text wrapMode="none"><span fg={theme.dim}>Search: </span><span fg={theme.fg}>{str(body.query)}</span><span fg={theme.accent}>▮</span></text></box>
        <box height={1} flexShrink={0} paddingLeft={1} flexDirection="row">
          {chips.map((name) => <box key={name} height={1} flexShrink={0} paddingRight={1}><text wrapMode="none" fg={name === chip ? theme.accent : theme.dim}>{name === chip ? `[${name}]` : name}</text></box>)}
        </box>
        <Lines rows={lines} selected={num(body.selected)} theme={theme} visible={OVERLAY_BODY - 2} onPress={onMove} />
      </box>
    ),
  }
}

export function attachmentsView(body: Rec, theme: Theme, onMove: (index: number) => void) {
  const editor = editorFrom(body.editor)
  if (editor && body.editor) {
    return {
      title: "paste",
      hint: "arrows · enter newline · esc back",
      children: <TextEditor body={editor} theme={theme} />,
    }
  }
  const items = rows(body.items)
  const lines: Line[] = items.map((row) => ({
    label: str(row.kind) === "pasted_text" ? `paste #${str(row.marker_n)}` : `image #${str(row.marker_n)}`,
    detail: str(row.rel_path),
  }))
  return {
    title: "attachments",
    hint: "↑↓ · enter open · d remove · esc",
    children: <Lines rows={lines} selected={num(body.selected)} theme={theme} visible={OVERLAY_BODY} onPress={onMove} />,
  }
}

/** Jumps from `/model` into Settings, in display order. The key is the one in brackets. */
const SETTINGS_SHORTCUTS = [["Providers", "p"], ["OAuth", "o"], ["Models", "m"]] as const
const SHORTCUT_TEXT = SETTINGS_SHORTCUTS.map(([label, key]) => `${label} (${key})`).join(" · ")

/**
 * True when the shortcuts fit in the top border next to `title`. The overlay is
 * `columns - 4` wide; the border keeps its corners, the title's padding, and a gap.
 */
export function shortcutsFitCorner(columns: number, title: string): boolean {
  const overlay = columns - 4
  const used = 3 + [...title].length + 1 + 2 + 1 + [...SHORTCUT_TEXT].length + 1 + 2 + 1
  return used <= overlay
}

/** Overlay hint for the role list. With no room in the corner the shortcuts join it and drop first. */
export function shortcutHintText(base: string, cornerFits: boolean, inner: number): string {
  const segments = base.split(" · ")
  const close = segments.pop() ?? ""
  let extras = cornerFits ? [] : SETTINGS_SHORTCUTS.map(([label, key]) => `${label} (${key})`)
  const join = () => [...segments, ...extras, close].filter(Boolean).join(" · ")
  while (extras.length && [...join()].length > inner) extras = extras.slice(0, -1)
  while (segments.length && [...join()].length > inner) segments.pop()
  return join()
}

function ShortcutHint({ base, title, theme }: { base: string; title: string; theme: Theme }) {
  const { width: columns } = useTerminalDimensions()
  const { ref, width } = useBodyHeight(1)
  return <box ref={ref} height={1} flexShrink={0} paddingLeft={1}><text fg={theme.dim} wrapMode="none">{shortcutHintText(base, shortcutsFitCorner(columns, title), Math.max(1, width - 1))}</text></box>
}

/** Top-right jump from `/model` into settings, drawn as `Action (key)`. Hidden when it would cover the title. */
function SettingsShortcuts({ title, theme, send }: { title: string; theme: Theme; send: (request: unknown) => void }) {
  const { width: columns } = useTerminalDimensions()
  // The corner slot still paints one cell; draw the border there so the frame stays whole.
  if (!shortcutsFitCorner(columns, title)) return <text fg={theme.dim}>─</text>
  return (
    <box height={1} flexDirection="row" flexShrink={0} backgroundColor={theme.bg}>
      <text fg={theme.dim}> </text>
      {SETTINGS_SHORTCUTS.map(([label, key], index) => (
        <box key={key} height={1} flexDirection="row" flexShrink={0} onMouseDown={() => sendKey(send, { Char: key })}>
          {index > 0 ? <text fg={theme.dim}>{" · "}</text> : null}
          <text wrapMode="none"><span fg={theme.fg}>{label}</span><span fg={theme.dim}>{` (${key})`}</span></text>
        </box>
      ))}
      <text fg={theme.dim}> </text>
    </box>
  )
}

function notificationTime(value: unknown): string {
  const date = new Date(typeof value === "number" ? value : str(value))
  return Number.isNaN(date.getTime()) ? str(value) : date.toLocaleString()
}

/** Short stamp such as `12/8, 12:13 AM`, for borders with little room. */
function shortStamp(value: unknown): string {
  const date = new Date(typeof value === "number" ? value : str(value))
  return Number.isNaN(date.getTime()) ? str(value) : date.toLocaleString(undefined, { month: "numeric", day: "numeric", hour: "numeric", minute: "2-digit" })
}

/** Detail border title that always fits `room` columns: full stamp, then short stamp, with the source clipped. */
export function detailTitle(timestamp: unknown, source: string, room: number): string {
  const fits = (text: string) => [...text].length <= room
  const stamps = [notificationTime(timestamp), shortStamp(timestamp)]
  for (const stamp of stamps) {
    const full = [stamp, source].filter(Boolean).join(" · ")
    if (fits(full)) return full || "Details"
  }
  for (const stamp of stamps) {
    const left = room - [...stamp].length - 3
    if (source && left >= 8) return `${stamp} · ${clip(source, left)}`
  }
  const stamp = shortStamp(timestamp)
  const left = room - 3 - [...relativeTime(timestamp)].length
  const age = relativeTime(timestamp)
  if (source && left >= 4) return `${age} · ${clip(source, left)}`
  return clip(source || stamp || "Details", Math.max(1, room))
}

/** Short age such as `now`, `4m`, `3h`, `2d`. Unparseable stamps show nothing. */
export function relativeTime(value: unknown, now = Date.now()): string {
  const at = new Date(typeof value === "number" ? value : str(value)).getTime()
  if (Number.isNaN(at)) return ""
  const seconds = Math.max(0, Math.floor((now - at) / 1000))
  if (seconds < 60) return "now"
  if (seconds < 3600) return `${Math.floor(seconds / 60)}m`
  if (seconds < 86400) return `${Math.floor(seconds / 3600)}h`
  return `${Math.floor(seconds / 86400)}d`
}

function severityRole(severity: string): "error" | "warn" | "success" | "info" {
  return severity === "error" ? "error" : severity === "warn" ? "warn" : severity === "success" ? "success" : "info"
}

function shortStatus(status: string): string {
  return status.startsWith("error") ? "error" : status
}

function statusRole(status: string): "success" | "warn" | "error" | "info" | "dim" {
  if (status === "exit 0") return "success"
  if (/^exit \d+$/.test(status) || status.startsWith("error:")) return "error"
  if (status === "completed" || status === "done") return "success"
  if (status === "in_progress" || status === "running") return "info"
  if (status === "failed" || status === "error") return "error"
  return "dim"
}

export function notificationsView(body: MenuData["Notifications"] & Rec, theme: Theme, onMove: (index: number) => void, send: (request: unknown) => void) {
  return {
    title: body.app ? "notifications · app" : "notifications",
    hint: body.confirm_clear ? "y clear permanently · esc cancel" : "tab scope · enter details · ctrl+r mark all read · ctrl+x clear · esc back",
    children: <NotificationsBody body={body} theme={theme} onMove={onMove} send={send} />,
  }
}

function NotificationsBody({ body, theme, onMove, send }: { body: Rec; theme: Theme; onMove: (index: number) => void; send: (request: unknown) => void }) {
  const { height: terminalRows } = useTerminalDimensions()
  const { ref, width } = useBodyHeight(1)
  const query = str(body.query).toLowerCase()
  const all = rows(body.entries)
  const filtered = all.filter((row) => {
    if (body.severity && row.severity !== body.severity) return false
    if (!query) return true
    return `${str(row.message)} ${str(row.source)} ${str(row.severity)}`.toLowerCase().includes(query)
  })
  const lines: Line[] = filtered.map((row) => ({
    label: str(row.message).split("\n")[0] ?? "",
    split: true,
    detail: relativeTime(row.timestamp),
    badge: { text: `${flag(row.read) ? "read" : "unread"} · ${str(row.severity)}`, role: severityRole(str(row.severity)) },
    dim: flag(row.read),
  }))
  const selected = num(body.cursor)
  const current = filtered[selected]
  const expanded = !!current && str(body.expanded) === str(current.id)
  const unread = filtered.filter((row) => !flag(row.read)).length
  const filtering = !!query || !!body.severity
  const empty = filtering ? " No notifications match" : " No notifications yet"
  // Polls re-send loading=true every couple of seconds; only the first load is announced.
  const scope = body.app ? "app" : "session"
  const seen = useRef({ scope, settled: false })
  if (seen.current.scope !== scope) seen.current = { scope, settled: false }
  if (!body.loading) seen.current.settled = true
  const refreshing = !!body.loading && !seen.current.settled && all.length === 0
  const compact = terminalRows < 22
  return (
    <box ref={ref} flexDirection="column" flexGrow={1} flexBasis={0} minHeight={0}>
      {body.confirm_clear
        ? <box height={3} flexShrink={0} border borderStyle="rounded" borderColor={theme.warn} flexDirection="column"><box height={1} paddingLeft={1}><text fg={theme.warn} wrapMode="none">Clear this scope permanently?</text></box></box>
        : <InputField field="query" label="Search notifications" value={str(body.query)} placeholder="Search messages, sources, or severity" active theme={theme} />}
      {str(body.error) ? <Note text={str(body.error)} theme={theme} color={theme.error} /> : null}
      {expanded && compact ? null : (
        <box flexDirection="row" flexShrink={0} flexWrap="wrap">
          <Action label={body.app ? "App (tab)" : "Session (tab)"} theme={theme} onPress={()=>send({SendKey:{code:"Tab",mods:0}})} />
          <Action label={`Severity: ${str(body.severity) || "all"} (ctrl+f)`} theme={theme} onPress={()=>send({SendKey:{code:{Char:"f"},mods:2}})} />
        </box>
      )}
      <Panel title={`Notifications · ${lines.length} · ${unread} unread`} hot={false} maxLines={expanded ? Math.min(3, Math.max(1, lines.length)) : undefined} status={refreshing ? "Refreshing…" : undefined} theme={theme}>
        {!lines.length ? <text fg={theme.dim}>{refreshing ? " Loading …" : empty}</text> : <Lines rows={lines} selected={selected} theme={theme} onPress={onMove} />}
      </Panel>
      {expanded && current ? (
        <Panel title={detailTitle(current.timestamp, str(current.source), Math.max(8, width - 6))} hot={false} theme={theme}>
          <Document theme={theme}><text fg={theme.fg} selectable>{str(current.message)}</text></Document>
        </Panel>
      ) : null}
    </box>
  )
}

export function usageView(body: MenuData["Usage"] & Rec, theme: Theme, _wide: boolean, send: (request: unknown) => void) {
  const session = body.view === "session"
  return {
    title: `Usage / ${session ? "Session / lifetime" : `Global / ${str(body.range) || "today"}`}`,
    hint: <UsageHint theme={theme} />,
    children: <UsageBoard body={body} theme={theme} send={send} />,
  }
}

/**
 * Keys with no on-screen action. Scope, range, metric, refresh, and back are already
 * buttons in the board, so they are not repeated. First/last drops first, Scroll stays.
 */
export function usageHintText(inner: number): string {
  let parts = ["Select (←→)", "Scroll (pgup/pgdn)", "First/last (home/end)"]
  for (const name of ["First/last (home/end)", "Select (←→)"]) {
    if ([...parts.join(" · ")].length <= inner) break
    parts = parts.filter((part) => part !== name)
  }
  return parts.join(" · ")
}

function UsageHint({ theme }: { theme: Theme }) {
  const { ref, width } = useBodyHeight(1)
  return <box ref={ref} height={1} flexShrink={0} paddingLeft={1}><text fg={theme.dim} wrapMode="none">{usageHintText(Math.max(1, width - 1))}</text></box>
}

function side(_wide: boolean, theme: Theme, lines: Line[], selected: number, onMove: (index: number) => void, detail: string[], rail = false) {
  return <Side theme={theme} lines={lines} selected={selected} onMove={onMove} detail={detail} rail={rail} />
}

function Side({ theme, lines, selected, onMove, detail, rail }: { theme: Theme; lines: Line[]; selected: number; onMove: (index: number) => void; detail: string[]; rail: boolean }) {
  const { ref, width: measured } = useBodyHeight(1)
  const { width: terminal } = useTerminalDimensions()
  // Before the first measurement the hook reports 80; the terminal bounds it so a narrow overlay never flashes the detail column.
  const width = Math.min(measured, Math.max(1, terminal - 4))
  const showDetail = width >= 60
  const listWidth = Math.max(18, Math.min(60, Math.round(width * 0.45)))
  return (
    <box ref={ref} flexDirection="row" flexGrow={1} minHeight={0}>
      <box width={showDetail ? listWidth : undefined} flexGrow={showDetail ? 0 : 1} flexShrink={0} minHeight={0} flexDirection="column">
        <Lines rows={lines} selected={selected} theme={theme} visible={OVERLAY_BODY} rail={rail} onPress={onMove} />
      </box>
      {showDetail ? (
        <box flexGrow={1} flexBasis={0} minWidth={0} paddingLeft={1}>
          <Paragraphs lines={detail.slice(0, OVERLAY_BODY).map((line) => clip(line, 80))} theme={theme} />
        </box>
      ) : null}
    </box>
  )
}
