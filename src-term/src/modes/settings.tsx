import type { MenuData } from "./data.ts"
import { button, menuControls, select } from "./actions.ts"
import type { ReactNode } from "react"
import { useTerminalDimensions } from "@opentui/react"
import { PALETTE_NAMES, type Theme } from "../theme.ts"
import { Action, Controls, FieldList, InputField, Lines, Note, Panel, Paragraphs, fitAsideText, nudge, sendKey, useBodyHeight, useFullscreen, type Line } from "./bits.tsx"
import { flag, join, num, onOff, rec, rows, str, strings, type Rec } from "./read.ts"

const GENERAL: { label: string; kind: "edit" | "paths" | "toggle" | "cycle" | "search"; value: (body: Rec) => string; raw?: (body: Rec) => string }[] = [
  { label: "Session name", kind: "edit", value: (body) => str(body.name) || "—", raw: (body) => str(body.name) },
  { label: "Workdir", kind: "paths", value: (body) => join(body.workdir) },
  { label: "Awareness", kind: "toggle", value: (body) => onOff(body.awareness_enabled) },
  { label: "Harness", kind: "toggle", value: (body) => onOff(body.classifier_enabled) },
  { label: "Allowed dirs", kind: "paths", value: (body) => join(body.allowed_folders) },
  { label: "Short-send", kind: "toggle", value: (body) => onOff(body.short_send_enabled) },
  { label: "Bash shorts", kind: "toggle", value: (body) => onOff(body.bash_saving) },
  { label: "Coding autosave", kind: "toggle", value: (body) => onOff(body.coding_autosave) },
  { label: "Internet mode", kind: "cycle", value: (body) => str(body.internet_mode) || "—", raw: (body) => str(body.internet_mode) },
  { label: "Web search", kind: "search", value: (body) => labelProvider(searchName(body.web_search)) },
  { label: "Mouse capture", kind: "cycle", value: (body) => str(body.mouse_capture) || "auto" },
  { label: "Max turns", kind: "edit", value: (body) => str(body.subagent_max_turns) },
  { label: "Max out tokens", kind: "edit", value: (body) => str(body.max_output_tokens) },
  { label: "Build slots", kind: "edit", value: (body) => num(body.heavy_slots) > 0 ? str(body.heavy_slots) : "auto", raw: (body) => num(body.heavy_slots) > 0 ? str(body.heavy_slots) : "auto" },
]

const ROLES = ["main", "awareness", "safeguard", "compactor", "planner"]

/** Rows the mode surface keeps for itself around a settings body (tabs, spacing, footer, padding). */
const SURFACE_CHROME = 6

const TABS = ["1 quick", "2 providers", "3 oauth", "4 models"]

export function settingsView(
  body: MenuData["Settings"] & Rec,
  theme: Theme,
  wide: boolean,
  _onMove: (index: number) => void,
  send: (request: unknown) => void,
) {
  const page = str(body.page) || "quick"
  if (body.search_editor) return pageOf(tabs(0, theme), <Controls actions={menuControls("Settings", body)} theme={theme} send={send} />, searchEditor(body, theme, send))
  if (body.picker) return pageOf(tabs(tabIndex(page), theme), <Controls actions={menuControls("Settings", body)} theme={theme} send={send} />, pathPicker(rec(body.picker), theme, _onMove))
  if (page === "provider_form") return pageOf(tabs(1, theme), providerFormHint(body, theme, send), providerForm(body, theme, _onMove, send))
  if (page === "model_form") return pageOf(tabs(3, theme), modelFormHint(body, theme, send), <ModelForm body={body} theme={theme} send={send} />)
  if (page === "oauth" && str(rec(body.oauth_flow).kind) && str(rec(body.oauth_flow).kind) !== "idle") {
    const flow = rec(body.oauth_flow)
    return pageOf(tabs(2, theme), oauthFormHint(flow, theme, send), oauthFlow(flow, theme, (index) => nudge(send, num(flow.cursor), index), send))
  }
  if (page === "appearance") return pageOf("Appearance", <Controls actions={menuControls("Settings", body)} theme={theme} send={send} />, <Panel title="Theme" hot theme={theme}><Lines rows={PALETTE_NAMES.map((label) => ({ label, radio: label === body.palette }))} selected={num(body.palette_sel)} theme={theme} onPress={_onMove} /></Panel>)
  if (page === "general") return pageOf("General", quickFooter(body, theme, send), <Panel title="General" hot theme={theme}><GeneralFields body={body} theme={theme} focused send={send} /></Panel>)
  if (page === "menu") return pageOf("Settings", keyBar(theme, send, [{ key: "enter", action: "open" }, { key: "esc", action: "back" }]), <Lines rows={["Appearance", "General", "Providers", "OAuth", "Models"].map((label) => ({ label }))} selected={num(body.menu_sel)} theme={theme} onPress={_onMove} />)
  if (page === "providers" || page === "oauth" || page === "models") {
    return pageOf(tabs(tabIndex(page), theme, send), keyBar(theme, send, listParts(body, page)), page === "providers" ? providerDash(body, theme, wide, send) : page === "oauth" ? oauthDash(body, theme, wide, send) : modelDash(body, theme, wide, send))
  }
  return pageOf(tabs(0, theme, body.editing || body.list_editing ? undefined : send), quickFooter(body, theme, send), <QuickDash body={body} theme={theme} wide={wide} send={send} />)
}

/** Footer parts for the Providers, OAuth and Models lists: what Enter and Ctrl+X do for the current selection. */
export function listParts(body: Rec, page: string): { key: string; action: string }[] {
  let onRow: boolean
  let armed: boolean
  let add = "Add"
  if (page === "providers") {
    onRow = num(body.prov_sel) < rows(body.providers).length
    armed = Boolean(body.prov_delete_armed)
  } else if (page === "oauth") {
    onRow = num(body.oauth_sel) < rows(body.oauth_drafts).length
    armed = body.oauth_armed != null && body.oauth_armed !== false
    add = "Connect"
  } else {
    const sel = num(body.model_sel)
    onRow = sel >= 5
    armed = Boolean(body.model_delete_armed)
    if (sel >= 2 && sel <= 4) add = "Show"
  }
  if (armed && onRow) return [{ key: "ctrl+x", action: "Confirm" }, { key: "esc", action: "Cancel" }]
  return [
    ...(page === "models" ? [{ key: "↑↓", action: "Move" }] : []),
    onRow ? { key: "enter", action: page === "oauth" ? "Connect" : "Edit" } : { key: "enter", action: add },
    ...(onRow ? [{ key: "ctrl+x", action: "Delete" }] : []),
    { key: "esc", action: "Back" },
  ]
}

function tabs(active: number, theme: Theme, send?: (request: unknown) => void) {
  return <box flexDirection="row" flexWrap="wrap" columnGap={1} rowGap={0}>
    {TABS.map((tab, index) => <Action key={tab} label={tab} primary={index === active} disabled={!send && index !== active} theme={theme} onPress={() => { if (send) sendKey(send, { Char: String(index + 1) }) }} />)}
  </box>
}


function tabIndex(page: string): number {
  if (page === "providers" || page === "provider_form") return 1
  if (page === "oauth") return 2
  if (page === "models" || page === "model_form") return 3
  return 0
}

function QuickDash({ body, theme, wide, send }: { body: Rec; theme: Theme; wide: boolean; send: (request: unknown) => void }) {
  const { height: terminalRows, width: terminalColumns } = useTerminalDimensions()
  // Seed with the room the terminal leaves after the surface chrome (tabs, padding and the possibly wrapped footer).
  const { ref, height } = useBodyHeight(Math.max(4, terminalRows - SURFACE_CHROME - footerRows(body, terminalColumns - 4) + 1))
  const editing = Boolean(body.editing)
  const generalRows = (body.list_editing ? Math.max(1, strings(num(body.field) === 4 ? body.allowed_folders : body.workdir).length) : GENERAL.length) + (editing ? 3 : 0)
  const roles = roleLines(body)
  // Size the summary row to the roles it lists (title borders add two rows), so none hides behind a scrollbar.
  const infoRows = Math.max(3, Math.min(ROLES.length, roles.length) + 2)
  const plain = !editing && !body.list_editing
  const summaries = wide && height >= infoRows + 16 && plain
  const oneLine = !summaries && plain && height >= 14
  const focus = str(body.quick_focus) || "appearance"
  const listTitle = num(body.field) === 4 ? "Allowed dirs" : "Workdir"
  const listCount = strings(num(body.field) === 4 ? body.allowed_folders : body.workdir).length
  // Split the body the way the flex layout below does, so the first frame already shows the settled window.
  const avail = summaries ? height - infoRows - 1 : oneLine ? height - 2 : height
  const generalMax = generalRows + 2
  const appearanceMax = PALETTE_NAMES.length + 2
  let appearanceRows: number
  let generalBoxRows: number
  if (wide) {
    const row = Math.max(2, Math.min(avail, generalMax))
    appearanceRows = Math.min(row, appearanceMax)
    generalBoxRows = row
  } else {
    const free = Math.max(2, Math.min(avail, appearanceMax + generalRows + 5)) - 1
    if (free * 2 / 3 > generalMax) { generalBoxRows = generalMax; appearanceRows = Math.min(appearanceMax, free - generalMax) }
    else if (free / 3 > appearanceMax) { appearanceRows = appearanceMax; generalBoxRows = Math.min(generalMax, free - appearanceMax) }
    else { appearanceRows = Math.round(free / 3); generalBoxRows = free - appearanceRows }
  }
  const inputRows = editing && focus === "general" && !body.list_editing ? 3 : 0
  const appearanceVisible = Math.max(1, Math.min(PALETTE_NAMES.length, appearanceRows - 2))
  const generalVisible = Math.max(1, Math.min(generalRows, generalBoxRows - 2 - inputRows))
  const appearanceBox = (
    <Panel title="Appearance" hot={focus === "appearance"} theme={theme}>
      <Lines
        rows={PALETTE_NAMES.map((name) => ({ label: name, radio: name === (str(body.palette) || "dark") }))}
        selected={focus === "appearance" ? num(body.palette_sel) : -1}
        theme={theme}
        visible={appearanceVisible}
        onPress={(index) => {
          if (body.editing || body.list_editing) return
          select(send, index, "appearance")
        }}
      />
    </Panel>
  )
  const generalBox = (
    <Panel title={body.list_editing ? `${listTitle} · ${listCount}` : "General"} hot={focus === "general" || Boolean(body.list_editing)} theme={theme}>
      <GeneralFields body={body} theme={theme} focused={focus === "general"} send={send} visible={generalVisible} />
    </Panel>
  )
  const info = (
    <box minHeight={infoRows} flexGrow={1} flexBasis={0} flexShrink={0} flexDirection="row" gap={1}>
      <RoleBox title="Providers" jump="2" empty="No providers · Add (2)" lines={providerLines(body)} theme={theme} send={send} />
      <RoleBox title="Connections" jump="3" empty="No connections · Connect (3)" lines={connectionLines(body)} theme={theme} send={send} />
      <RoleBox title="Models" jump="4" empty="No models · Add (4)" lines={modelLines(body)} theme={theme} send={send} />
    </box>
  )
  return (
    <box ref={ref} flexDirection="column" flexGrow={1} flexBasis={0} minHeight={0} gap={1}>
      <box flexDirection={wide ? "row" : "column"} flexGrow={1000} flexBasis={0} minHeight={0} maxHeight={wide ? generalRows + 2 : PALETTE_NAMES.length + generalRows + 5} gap={1}>
        <box width={wide ? "32%" : "100%"} flexGrow={wide ? 0 : 1} flexBasis={wide ? undefined : 0} flexShrink={1} minHeight={0} maxHeight={PALETTE_NAMES.length + 2} flexDirection="column">{appearanceBox}</box>
        <box flexGrow={wide ? 1 : 2} flexBasis={0} minWidth={0} minHeight={0} maxHeight={generalRows + 2} flexDirection="column">{generalBox}</box>
      </box>
      {summaries ? info : null}
      {oneLine ? <box paddingLeft={1} flexShrink={0}><text fg={theme.dim} wrapMode="none">{`Providers ${rows(body.providers).length} (2) · Connections ${rows(body.oauth_drafts).length} (3) · Models ${rows(body.models).length} (4)`}</text></box> : null}
    </box>
  )
}

function providerDash(body: Rec, theme: Theme, wide: boolean, send: (request: unknown) => void) {
  const list = rows(body.providers)
  const selected = num(body.prov_sel)
  const lines: Line[] = list.map((row) => ({
    label: str(row.name) || "provider",
    detail: str(row.endpoint),
    dim: Boolean(row.ext_id),
  }))
  return <box flexGrow={1} flexBasis={0} minHeight={0} flexDirection="column">
    <Panel title="Providers" hot theme={theme} actions={<Action label="+ Add (a)" primary={selected === list.length} theme={theme} onPress={() => sendKey(send, { Char: "a" })} />}>
      {list.length === 0 ? <Note text="No providers yet. Add one (a)" theme={theme} /> : <Lines rows={lines} selected={selected < list.length ? selected : -1} theme={theme} onPress={(index) => select(send, index)} />}
    </Panel>
    {body.prov_delete_armed ? <Note text="Ctrl+X again deletes this provider" theme={theme} color={theme.warn} /> : null}
    {str(body.prov_msg) ? <Note text={str(body.prov_msg)} theme={theme} /> : null}
  </box>
}

function oauthDash(body: Rec, theme: Theme, wide: boolean, send: (request: unknown) => void) {
  const flow = rec(body.oauth_flow)
  if (str(flow.kind) && str(flow.kind) !== "idle") return oauthFlow(flow, theme, (index) => nudge(send, num(flow.cursor), index), send)
  const list = rows(body.oauth_drafts)
  const selected = num(body.oauth_sel)
  const lines: Line[] = list.map((row) => ({
    label: str(row.label) || str(row.provider) || "connection",
    detail: str(row.status) || str(row.provider),
  }))
  return <box flexGrow={1} flexBasis={0} minHeight={0} flexDirection="column">
    <Panel title="OAuth" hot theme={theme} actions={<Action label="+ Connect (a)" primary={selected === list.length} theme={theme} onPress={() => sendKey(send, { Char: "a" })} />}>
      {list.length === 0 ? <Note text="No connections yet. Connect one (a)" theme={theme} /> : <Lines rows={lines} selected={selected < list.length ? selected : -1} theme={theme} onPress={(index) => select(send, index)} />}
    </Panel>
    {body.oauth_armed != null && body.oauth_armed !== false ? <Note text="Ctrl+X again deletes this connection" theme={theme} color={theme.warn} /> : null}
  </box>
}

function modelDash(body: Rec, theme: Theme, wide: boolean, send: (request: unknown) => void) {
  const filter = str(body.model_filter) || "all"
  const list = rows(body.models).filter((row) => filter === "all" || (filter === "local" ? flag(row.session_only) : !flag(row.session_only)))
  const selected = num(body.model_sel)
  const lines: Line[] = list.map((row) => ({ label: str(row.name) || str(row.model_id), detail: strings(row.roles).join(" ") || (flag(row.session_only) ? "session" : "global") }))
  const onFilter = selected >= 2 && selected <= 4
  const add = (index: number) => { select(send, index); sendKey(send, "Enter") }
  return <box flexGrow={1} flexBasis={0} minHeight={0} flexDirection="column" gap={1}>
    <box flexDirection="row" flexShrink={0}>
      {[["all", "All", 2], ["local", "Local", 3], ["global", "Global", 4]].map(([name, label, index]) => <Action key={name} label={`${filter === name ? "●" : "○"} ${label}`} primary={onFilter && selected === index} theme={theme} onPress={() => { select(send, Number(index)); sendKey(send, "Enter") }} />)}
    </box>
    <Panel title={`Models · ${list.length}`} hot={selected >= 5} theme={theme} actions={<><Action label="+ Global (a)" primary={selected === 0} theme={theme} onPress={() => add(0)} /><Action label="+ Session" primary={selected === 1} theme={theme} onPress={() => add(1)} /></>}>
      {list.length === 0 ? <Note text="No models here yet. Add one (a)" theme={theme} /> : <Lines rows={lines} selected={selected >= 5 ? selected - 5 : -1} theme={theme} onPress={(index) => select(send, index + 5)} />}
    </Panel>
    {body.model_delete_armed ? <Note text="Ctrl+X again deletes this model" theme={theme} color={theme.warn} /> : null}
  </box>
}

function quickActions(body: Rec) {
  if (body.list_editing) {
    const none = strings(num(body.field) === 4 ? body.allowed_folders : body.workdir).length === 0
    return keyActions([
      { key: "a", action: "add" },
      ...(none ? [] : [{ key: "enter", action: "edit" }, { key: "d", action: "remove" }]),
      { key: "esc", action: "back" },
    ])
  }
  const focus = str(body.quick_focus) || "appearance"
  if (!body.editing) return [button(focus === "appearance" ? "Apply (enter)" : `${generalVerb(body)} (enter)`, "Enter"), button("Group (tab)", "Tab"), button("Back (esc)", "Esc")]
  return keyActions([
    { key: "enter", action: "done" },
    { key: "esc", action: "cancel" },
  ])
}

/** Enter hint for the highlighted General row, worded from the row's kind. */
function generalVerb(body: Rec): string {
  switch (GENERAL[num(body.field)]?.kind) {
    case "toggle": return "Toggle"
    case "cycle": return "Change"
    case "edit": return "Edit"
    case "paths": case "search": return "Open"
    default: return "Edit"
  }
}

function quickFooter(body: Rec, theme: Theme, send: (request: unknown) => void) {
  return <Controls actions={quickActions(body)} theme={theme} send={send} />
}

/** Rows the wrapped footer control strip takes at the given width: label, two padding cells, one gap cell. */
function footerRows(body: Rec, width: number): number {
  let rows = 1
  let used = 0
  for (const action of quickActions(body)) {
    const need = action.label.length + 2
    if (used > 0 && used + 1 + need > width) { rows += 1; used = need } else used += (used > 0 ? 1 : 0) + need
  }
  return rows
}

const KEY_CODES: Record<string, string | { Char: string }> = { "↑↓": "Down", enter: "Enter", esc: "Esc", tab: "Tab", space: { Char: " " } }

function keyActions(parts: { key: string; action: string }[]) {
  return parts.filter((p) => p.key !== "type").map((p) => button(`${p.action[0]!.toUpperCase()}${p.action.slice(1)} (${p.key})`, KEY_CODES[p.key] ?? { Char: p.key.startsWith("ctrl+") ? p.key.slice(-1) : p.key }, p.key.startsWith("ctrl+") ? 2 : 0))
}

function keyBar(theme: Theme, send: (request: unknown) => void, parts: { key: string; action: string }[]) {
  return <Controls actions={keyActions(parts)} theme={theme} send={send} />
}

function RoleBox({ title, jump, empty, lines, theme, send }: { title: string; jump: string; empty: string; lines: string[]; theme: Theme; send: (request: unknown) => void }) {
  const { ref, width } = useBodyHeight(1)
  // Cut long entries with an ellipsis: the box is the label column (3) plus the scrollbar gutter wide.
  const room = Math.max(4, width - 4)
  const shown = (lines.length > 0 ? lines : [empty]).map((line) => fitAsideText(line, room))
  return (
    <Panel title={title} hot={false} theme={theme}>
      <box ref={ref} flexGrow={1} flexBasis={0} minHeight={0} flexDirection="column" paddingLeft={3} onMouseDown={() => sendKey(send, { Char: jump })}>
        <Paragraphs lines={shown} theme={theme} clip />
      </box>
    </Panel>
  )
}

/** Every provider with its endpoint. */
function providerLines(body: Rec): string[] {
  return rows(body.providers).map((row) => [str(row.name) || "provider", str(row.endpoint)].filter(Boolean).join("  "))
}

/** Every connection with its status. */
function connectionLines(body: Rec): string[] {
  return rows(body.oauth_drafts).map((row) => [str(row.label) || str(row.provider) || "connection", str(row.status)].filter(Boolean).join("  "))
}

/** Every model with its roles. */
function modelLines(body: Rec): string[] {
  return rows(body.models).map((row) => [str(row.name) || str(row.model_id), strings(row.roles).join(" ") || (flag(row.session_only) ? "session" : "global")].join("  "))
}

function roleLines(body: Rec): { role: string; model: string; provider: string; oauth: string }[] {
  const models = rows(body.models)
  const providers = rows(body.providers)
  const oauth = rows(body.oauth_drafts)
  const out: { role: string; model: string; provider: string; oauth: string }[] = []
  for (const role of ROLES) {
    const model = models.find((row) => strings(row.roles).includes(role))
    if (!model) continue
    const index = num(model.provider_idx)
    const provider = providers[index]
    const connection = index >= providers.length ? oauth[index - providers.length] : undefined
    const oauthName = connection ? str(connection.label) || str(connection.provider) : ""
    out.push({
      role,
      model: str(model.name) || str(model.model_id),
      provider: provider ? str(provider.name) : oauthName || "—",
      oauth: oauthName,
    })
  }
  return out
}

function GeneralFields({ body, theme, focused, send, visible }: { body: Rec; theme: Theme; focused: boolean; send: (request: unknown) => void; visible?: number }) {
  if (body.list_editing) {
    const items = strings(num(body.field) === 4 ? body.allowed_folders : body.workdir)
    if (items.length === 0) return <text fg={theme.dim}> No directories. Press a to add one.</text>
    return <Lines rows={items.map((item) => ({ label: item || "—" }))} selected={num(body.list_sel)} theme={theme} visible={visible} onPress={(index) => nudge(send, num(body.list_sel), index)} />
  }
  const selected = focused ? num(body.field) : -1
  const editing = focused && flag(body.editing)
  const fields: Line[] = GENERAL.map((field) => ({ label: field.label.padEnd(GENERAL_LABEL_WIDTH), toggle: field.kind === "toggle" ? field.value(body) === "on" : undefined, toggleLayout: field.kind === "toggle" ? "detail" as const : undefined, detail: field.kind === "toggle" ? undefined : field.kind === "paths" ? "Edit directories ›" : field.value(body), color: field.kind === "cycle" ? "info" : undefined }))
  return <box flexGrow={1} flexBasis={0} minHeight={0} flexDirection="column">
    <Lines rows={fields} selected={selected} theme={theme} visible={visible} onPress={(index) => { if (!editing) pressGeneral(send, index, selected) }} />
    {editing ? <InputField field={GENERAL[selected]?.label} label={GENERAL[selected]?.label || "Value"} value={(GENERAL[selected]?.raw ?? GENERAL[selected]?.value)?.(body) ?? ""} active theme={theme} /> : null}
  </box>
}

const GENERAL_LABEL_WIDTH = Math.max(...GENERAL.map((field) => field.label.length))

/** Toggle and cycle rows act on click; edit, path and search rows open on a click of the highlighted row. */
function pressGeneral(send: (request: unknown) => void, index: number, selected: number) {
  select(send, index, "general")
  const kind = GENERAL[index]?.kind
  if (kind === "toggle" || kind === "cycle" || index === selected) sendKey(send, "Enter")
}


function pageOf(title: ReactNode, hint: ReactNode, children: ReactNode) {
  return { title, hint, children }
}

type Stop = "field" | "save" | "cancel"

/** Footer for the provider and model forms, computed from where the cursor is and whether a field is being edited. */
function formFooter(theme: Theme, send: (request: unknown) => void, editing: boolean, stop: Stop, dirty: boolean, press: (stop: Stop) => void, editLabel = "Edit") {
  const leave = dirty ? "Discard (esc)" : "Back (esc)"
  const actions = editing
    ? [button("Confirm field (enter)", "Enter"), button("Stop editing (esc)", "Esc")]
    : stop === "save"
      ? [button("Save (enter)", "Enter"), button("Field (tab)", "Tab"), button(leave, "Esc")]
      : stop === "cancel"
        ? [button("Cancel (enter)", "Enter"), button("Field (tab)", "Tab"), button("Back (esc)", "Esc")]
        : [button(`${editLabel} (enter)`, "Enter"), button("Field (tab)", "Tab"), button(leave, "Esc")]
  return <box flexDirection="row" flexWrap="wrap" columnGap={1} flexShrink={0}>
    {actions.map((action, index) => <Action key={index} label={action.label} theme={theme} onPress={() => {
      if (index === 0 && !editing && stop !== "field") press(stop)
      else send({ SendKey: action.key })
    }} />)}
  </box>
}

function FormButtons({ stop, theme, onSave, onCancel }: { stop: Stop; theme: Theme; onSave: () => void; onCancel: () => void }) {
  const full = useFullscreen()
  // Same cue as a highlighted Lines row: panel bar and accent text in fullscreen, the selection block otherwise.
  const button = (label: string, on: boolean, onPress: () => void) => (
    <box height={1} flexShrink={0} flexDirection="row" backgroundColor={on ? (full ? theme.panel : theme.selBg) : undefined} paddingRight={1} onMouseDown={onPress}>
      <text fg={on ? (full ? theme.accent : theme.selFg) : theme.dim}>{on ? "› " : "  "}</text>
      <text fg={on ? (full ? theme.accent : theme.selFg) : theme.fg}>{`[ ${label} ]`}</text>
    </box>
  )
  return <box flexDirection="row" flexShrink={0} columnGap={1}>
    {button("Save", stop === "save", onSave)}
    {button("Cancel", stop === "cancel", onCancel)}
  </box>
}

function providerStop(body: Rec): Stop {
  const field = num(rec(body.prov_modal).field)
  return field === 3 ? "save" : field === 4 ? "cancel" : "field"
}

function providerFormHint(body: Rec, theme: Theme, send: (request: unknown) => void) {
  const modal = rec(body.prov_modal)
  const original = body.prov_replace != null ? rows(body.providers)[num(body.prov_replace)] : undefined
  const dirty = original ? str(modal.name) !== str(original.name) || str(modal.endpoint) !== str(original.endpoint) || str(modal.api_key) !== str(original.api_key) : Boolean(str(modal.name) || str(modal.endpoint) || modal.api_key)
  return formFooter(theme, send, flag(body.provider_editing), providerStop(body), dirty, (stop) => { select(send, stop === "save" ? 3 : 4); sendKey(send, "Enter") })
}

function providerForm(body: Rec, theme: Theme, onMove: (index: number) => void, send: (request: unknown) => void) {
  const modal = rec(body.prov_modal)
  if (!modal.name && !modal.endpoint && Object.keys(modal).length === 0) {
    return <text fg={theme.dim}> opening the form…</text>
  }
  const field = num(modal.field)
  const inputs = [
    { label: "Name", value: str(modal.name), empty: "type a name" },
    { label: "Endpoint", value: str(modal.endpoint), empty: "https://…" },
    { label: "API key", value: "", empty: modal.api_key ? "Saved credential · leave blank to retain" : "not set" },
  ]
  return (
    <box flexDirection="column" flexGrow={1} flexBasis={0} minHeight={0} gap={1}>
      <box paddingLeft={2}><text fg={theme.fg}>{body.prov_replace != null ? "Edit this provider" : "Add a provider"}</text></box>
      {str(modal.api_type) ? <box paddingLeft={2}><text fg={theme.dim}>{`Kind  ${str(modal.api_type)}`}</text></box> : null}
      {inputs.map((row, index) => <InputField key={row.label} field={row.label} secret={row.label === "API key"} label={row.label} value={row.value === "—" ? "" : row.value} placeholder={row.empty} active={field === index} editing={field === index && flag(body.provider_editing)} theme={theme} onPress={() => onMove(index)} />)}
      <FormButtons stop={providerStop(body)} theme={theme} onSave={() => { select(send, 3); sendKey(send, "Enter") }} onCancel={() => { select(send, 4); sendKey(send, "Enter") }} />
    </box>
  )
}

function oauthFormHint(flow: Rec, theme: Theme, send: (request: unknown) => void) {
  const kind = str(flow.kind)
  const actions = kind === "codex_wait" || kind === "kilo_wait"
    ? [button("Open browser (o)", { Char: "o" }), button("Copy URL (c)", { Char: "c" }), button("Back (esc)", "Esc")]
    : kind === "failed"
      ? [button("Try again (enter)", "Enter"), button("Back (esc)", "Esc")]
      : kind === "starting"
        ? [button("Back (esc)", "Esc")]
        : [button("Connect (enter)", "Enter"), button("Back (esc)", "Esc")]
  return <Controls actions={actions} theme={theme} send={send} />
}

export function oauthHint(flow: Rec): string {
  switch (str(flow.kind)) {
    case "codex_wait": case "kilo_wait": return "o open browser · c copy URL · esc cancel"
    case "codex_paste": return "enter connect · esc cancel"
    case "failed": return "enter try again · esc back"
    case "starting": return "esc cancel"
    default: return "↑↓ select · enter connect · esc back"
  }
}

export function oauthFlow(flow: Rec, theme: Theme, onMove: (index: number) => void, send: (request: unknown) => void) {
  const kind = str(flow.kind) || "pick"
  if (kind === "pick" || kind === "idle") {
    const options = strings(flow.options)
    const lines = options.map((label) => ({ label }))
    if (!options.length) return <Note text="This daemon does not expose OAuth choices. Restart it with the current Koma build." color={theme.warn} theme={theme} />
    return <Panel title="Sign in to a provider" hot theme={theme}><Lines rows={lines} selected={num(flow.cursor)} theme={theme} onPress={onMove} /></Panel>
  }
  if (kind === "codex_paste") return <box flexDirection="column" flexGrow={1} flexBasis={0} minHeight={0} gap={1}>
    <Note text={`Connect ${str(flow.provider) || "your account"} with an existing token.`} theme={theme} />
    <InputField field="oauth_token" secret label="Access token" value={mask(str(flow.input)) === "—" ? "" : mask(str(flow.input))} placeholder="Paste your access token" active theme={theme} />
  </box>
  const lines = [
    kind === "starting" ? "Starting sign-in…" : kind === "failed" ? "Could not connect" : "Finish signing in through your browser.",
    str(flow.provider), str(flow.url), str(flow.user_code) ? `Verification code  ${str(flow.user_code)}` : "",
    flow.copied ? "URL copied to clipboard" : "", str(flow.error),
  ].filter(Boolean)
  return <Panel title={kind === "failed" ? "Connection failed" : "Sign in"} hot theme={theme}><Paragraphs lines={lines} theme={theme} /></Panel>
}

function modelFields(body: Rec): string[] {
  const modal = rec(body.model_modal)
  return strings(body.model_fields).length ? strings(body.model_fields) : ["name", "provider", "model", ...(modal.route != null ? ["route"] : []), "context", "role", "save", "cancel"]
}

function modelFormHint(body: Rec, theme: Theme, send: (request: unknown) => void) {
  const modal = rec(body.model_modal)
  if (modal.role_picker) return <Controls actions={[button("Toggle (space)", { Char: " " }), button("Done (enter)", "Enter"), button("Back (esc)", "Esc")]} theme={theme} send={send} />
  if (body.model_provider_cursor != null) return <Controls actions={[button("Choose (enter)", "Enter"), button("Back (esc)", "Esc")]} theme={theme} send={send} />
  const fields = modelFields(body)
  const active = fields[num(modal.field)]
  const stop: Stop = active === "save" ? "save" : active === "cancel" ? "cancel" : "field"
  const original = modal.editing_idx != null ? rows(body.models).find((row) => str(row.uuid) === str(modal.uuid)) : undefined
  const dirty = original
    ? str(modal.name) !== str(original.name) || str(modal.model_id) !== str(original.model_id) || num(modal.provider_idx) !== num(original.provider_idx) || strings(modal.roles).join(" ") !== strings(original.roles).join(" ") || str(modal.route) !== str(original.route) || num(modal.context_window) !== num(original.context_window)
    : Boolean(str(modal.name) || str(modal.query) || str(modal.model_id) || strings(modal.roles).length || num(modal.context_window))
  const editLabel = active === "name" || active === "model" ? "Edit" : "Choose"
  return formFooter(theme, send, flag(body.model_editing), stop, dirty, (which) => { select(send, fields.indexOf(which === "save" ? "save" : "cancel")); sendKey(send, "Enter") }, editLabel)
}

function ModelForm({ body, theme, send }: { body: Rec; theme: Theme; send: (request: unknown) => void }) {
  const { height: terminalRows } = useTerminalDimensions()
  const { ref, height: bodyRows } = useBodyHeight(Math.max(4, terminalRows - 8))
  const modal = rec(body.model_modal)
  const picker = modal.role_picker ? rec(modal.role_picker) : null
  const fields = modelFields(body)
  const visible = fields.filter((field) => field !== "save" && field !== "cancel")
  const selected = num(modal.field)
  const active = fields[selected]
  const values: Record<string, string> = { name: str(modal.name), provider: str(body.model_provider_label) || str(modal.provider_idx), model: str(modal.query) || str(modal.model_id), route: str(modal.route) || "Auto", context: str(body.model_context_label) || "Choose a context window", role: strings(modal.roles).join(", ") || "Choose roles" }
  const move = (index: number) => select(send, index)
  const results = strings(body.model_results)
  const providers = rows(body.model_provider_choices)
  const providerOpen = active === "provider" && body.model_provider_cursor != null
  const routes = [{ label: "Auto" }, ...rows(modal.endpoints).map((row) => ({ label: str(row.provider_name) || str(row.name) }))]
  const resultsOpen = !picker && active === "model" && Boolean(str(modal.query))
  const routesOpen = !picker && !providerOpen && active === "route"
  // While a list is open it needs the room: show only the field it belongs to, and drop the notes on short bodies.
  const focusedOnly = Boolean(picker) || providerOpen || resultsOpen || routesOpen
  const shown = focusedOnly && bodyRows < 20 ? visible.filter((field) => field === active) : visible
  const notes = !(focusedOnly && bodyRows < 20)
  return <box ref={ref} flexDirection="column" flexGrow={1} flexBasis={0} minHeight={0} gap={1}>
    {body.model_error && notes ? <Note text={str(body.model_error)} color={theme.error} theme={theme} /> : null}
    {notes ? <Note text={flag(modal.session_only) ? "Available in this session" : "Available in all sessions"} theme={theme} /> : null}
    <FieldList rows={shown.map((field) => ({ label: field === "role" ? "Roles" : field[0]!.toUpperCase() + field.slice(1), detail: values[field] }))} selected={shown.indexOf(active ?? "")} theme={theme} editing={Boolean(body.model_editing) && (active === "name" || active === "model")} onPress={(index) => move(visible.indexOf(shown[index] ?? ""))} />
    {providerOpen ? <Panel title={`Providers · ${providers.length}`} hot theme={theme}><Lines rows={providers.map((p) => ({ label: str(p.label) }))} selected={num(body.model_provider_cursor)} theme={theme} onPress={(i) => { const p = providers[i]; if (p) select(send, num(p.index), "model_providers", str(p.id)) }} /></Panel> : null}
    {picker ? <Panel title="Roles" hot theme={theme}><Lines rows={ROLES.map((role, index) => ({ label: role, toggle: flag((Array.isArray(picker.checked) ? picker.checked : [])[index]), toggleLayout: "before" as const }))} selected={num(picker.cursor)} theme={theme} onPress={(index) => nudge(send, num(picker.cursor), index)} /></Panel> : null}
    {!picker && active === "model" && str(modal.query) ? <Panel title={`Models · ${results.length}`} hot theme={theme}><Lines rows={results.map((label) => ({ label }))} selected={num(modal.result_sel)} theme={theme} onPress={(index) => { select(send, index, "model_results"); sendKey(send, "Enter") }} /></Panel> : null}
    {!picker && !providerOpen && active === "route" ? <Panel title={`Routes · ${routes.length}`} hot theme={theme}><Lines rows={routes} selected={num(modal.route_sel)} theme={theme} onPress={(index) => { select(send, index, "routes"); sendKey(send, "Enter") }} /></Panel> : null}
    {!picker && body.model_provider_cursor == null && !((resultsOpen || routesOpen) && bodyRows < 20) && fields.includes("save") ? <FormButtons stop={active === "save" ? "save" : active === "cancel" ? "cancel" : "field"} theme={theme} onSave={() => { select(send, fields.indexOf("save")); sendKey(send, "Enter") }} onCancel={() => { select(send, fields.indexOf("cancel")); sendKey(send, "Enter") }} /> : null}
  </box>
}

function pathPicker(picker: Rec, theme: Theme, onMove: (index: number) => void) {
  const matches = strings(picker.matches)
  const lines: Line[] = matches.map((item) => ({ label: item }))
  return (
    <box flexDirection="column" flexGrow={1} flexBasis={0} minHeight={0}>
      <InputField field="directory" label="Directory" value={str(picker.query)} placeholder="Search, paste, ./ or ~/" active theme={theme} />
      <Panel title={`Directories · ${matches.length}`} hot={false} theme={theme}><Lines rows={lines} selected={num(picker.sel)} theme={theme} onPress={onMove} /></Panel>
    </box>
  )
}

function searchEditor(body: Rec, theme: Theme, send: (request: unknown) => void) {
  const editor = rec(body.search_editor)
  const current = searchName(editor.provider)
  const providers = ["built_in", "firecrawl", "tavily", "exa"]
  const selected = Math.max(0, providers.indexOf(current))
  const saved = strings(rec(body.web_search).saved_keys).includes(current)
  return <box flexDirection="column" minHeight={0} gap={1}>
    <Panel title="Web search provider" maxLines={4} status={str(editor.error) || (saved && current !== "built_in" ? "Saved API key" : undefined)} hot theme={theme}>
      <Lines rows={providers.map((name) => ({ label: labelProvider(name), detail: name === searchName(body.web_search) ? "current" : "" }))} selected={selected} theme={theme} onPress={(index) => select(send, index)} />
    </Panel>
    <box flexDirection="column" flexShrink={0}>
      {current === "built_in" ? <Note text="DuckDuckGo is ready to use. No API key needed." theme={theme} /> : <InputField field="search_key" secret label={`${labelProvider(current)} API key`} value={str(editor.key)} placeholder={saved ? "Paste a replacement, or leave blank to keep saved key" : "Paste your API key"} active={Boolean(editor.editing)} editing={Boolean(editor.editing)} theme={theme} onPress={() => select(send, selected)} />}
    </box>
  </box>
}

function searchName(value: unknown): string {
  if (typeof value === "string") return value
  const body = rec(value)
  return str(body.provider) || "built_in"
}

function labelProvider(name: string): string {
  if (name === "built_in") return "Built-in DuckDuckGo"
  if (name === "firecrawl") return "Firecrawl"
  if (name === "tavily") return "Tavily"
  if (name === "exa") return "Exa"
  return name
}

function mask(value: string): string {
  if (!value) return "—"
  if (value.includes("•")) return value
  if (value.length <= 4) return "••••"
  return `${"•".repeat(Math.min(8, value.length - 2))}${value.slice(-2)}`
}
