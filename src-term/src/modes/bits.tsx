import { createContext, useContext, useEffect, useRef, useState, type ReactNode } from "react"
import type { BoxRenderable, ScrollBoxRenderable, InputRenderable, TextareaRenderable } from "@opentui/core"
import { useKeyboard, useRenderer } from "@opentui/react"
import { composerIsAhead, offsetOfChar, type CaretArea } from "../caret.ts"
import { labelColumn, padLabel, paletteWindow } from "../palette.ts"
import { scrollbars, type Theme } from "../theme.ts"

const FLUSH_CONTENT = { paddingLeft: 0, paddingRight: 0 } as const

import { select, type ActionDescriptor } from "./actions.ts"

export const InputSuspendedContext = createContext(false)
type NativeDraft = { text: string; cursor: number; selection: {start: number; end: number} | null }
export const NativeDraftContext = createContext<Map<string, NativeDraft> | null>(null)
export const DraftContext = createContext<((field: string, value: string) => void) | null>(null)
export const nativeMenuInput: { current: TextareaRenderable | null; multiline: boolean; listNavigation: boolean; flush?: () => void } = { current: null, multiline: false, listNavigation: false }

const FullscreenContext = createContext(false)

/** True inside the fullscreen surface, where focus is a panel bar with accent text. */
export function useFullscreen() { return useContext(FullscreenContext) }

export function Fullscreen({
  title,
  hint,
  theme,
  children,
  contentHeight,
  status,
}: {
  status?: string
  contentHeight?: number
  title: ReactNode
  hint: ReactNode
  theme: Theme
  children: ReactNode
}) {
  return (
    <FullscreenContext.Provider value={true}>
    <box flexGrow={1} minHeight={0} flexDirection="column" backgroundColor={theme.bg} paddingTop={1} paddingBottom={1} gap={1}>
      <box flexShrink={0} minHeight={1}>
        {typeof title === "string" ? <text fg={theme.accent}>{` Koma / ${title}`}</text> : title}
      </box>
      <box flexGrow={1} flexBasis={0} maxHeight={contentHeight} minHeight={0} flexDirection="column">
        {children}
      </box>
      <box flexShrink={0} flexDirection="column">
        {typeof hint === "string" ? <text fg={theme.dim}>{` ${hint}`}</text> : hint}
        {status !== undefined ? <box height={1} flexDirection="row" justifyContent="flex-end"><text fg={theme.info} wrapMode="none">{status}</text></box> : null}
      </box>
    </box>
    </FullscreenContext.Provider>
  )
}

/** Overlay rows, border included. Same budget as the slash palette. */
export const OVERLAY_HEIGHT = 10
/** List rows under the hint, inside that budget. */
export const OVERLAY_BODY = 7

/** Cut a hint that is wider than its row at the last ` · ` that fits, then mark the cut. */
export function fitHint(hint: string, inner: number): string {
  const chars = [...hint]
  if (chars.length <= inner) return hint
  let cut = -1
  let at = hint.indexOf(" · ")
  while (at >= 0) {
    if ([...hint.slice(0, at)].length + 2 <= inner) cut = at
    else break
    at = hint.indexOf(" · ", at + 1)
  }
  if (cut >= 0) return `${hint.slice(0, cut)} …`
  return inner <= 1 ? "…" : `${chars.slice(0, inner - 1).join("")}…`
}

export function Overlay({
  title,
  hint,
  theme,
  children,
  corner,
}: {
  title: ReactNode
  hint: ReactNode
  theme: Theme
  children: ReactNode
  /** Mixed-color label drawn in the top-right border. */
  corner?: ReactNode
}) {
  const { ref: hintRef, width: hintWidth } = useBodyHeight(1)
  const frame = (
    <box
      border
      borderStyle="rounded"
      borderColor={theme.accent}
      flexDirection="column"
      height={OVERLAY_HEIGHT}
      flexShrink={0}
      title={typeof title === "string" ? ` ${title} ` : undefined}
      titleColor={theme.accent}
    >
      <box flexGrow={1} flexDirection="column">
        {typeof title !== "string" ? title : null}
        {children}
      </box>
      {typeof hint === "string" ? <box ref={hintRef} height={1} flexShrink={0} paddingLeft={1}><text fg={theme.dim} wrapMode="none">{fitHint(hint, Math.max(1, hintWidth - 1))}</text></box> : hint}
    </box>
  )
  if (!corner) return frame
  return (
    <box height={OVERLAY_HEIGHT} flexShrink={0}>
      {frame}
      <box position="absolute" right={2} top={0} height={1} flexDirection="row" backgroundColor={theme.bg} zIndex={1}>{corner}</box>
    </box>
  )
}

export type Line = { label: string; detail?: string; dim?: boolean; color?: keyof Theme; badge?: { text: string; role: "success" | "warn" | "error" | "info" | "dim" }; toggle?: boolean; radio?: boolean; toggleLayout?: "before" | "right" | "detail"; split?: boolean; /** Pad labels to one shared column and cut details with an ellipsis. */ aligned?: boolean }

/** Title stays on the left. Cut it before it reaches the right-hand info. */
export function fitAside(label: string, aside: string, width: number): string {
  const chars = [...label]
  const minimum = Math.min(chars.length, Math.max(8, Math.floor(width * 0.4)))
  const room = Math.max(1, minimum, width - [...aside].length - (aside ? 1 : 0))
  if (width < minimum) return chars.length <= width ? label : width <= 1 ? "…" : `${chars.slice(0, width - 1).join("")}…`
  if (chars.length <= room) return label
  if (room <= 1) return "…"
  return `${chars.slice(0, room - 1).join("")}…`
}

/** Shorten the right-hand info from its tail: drop ` · ` segments, then ellipsize. */
export function fitAsideText(aside: string, room: number): string {
  if (room <= 0) return ""
  let text = aside
  while ([...text].length > room) {
    const at = text.lastIndexOf(" · ")
    if (at <= 0) break
    text = text.slice(0, at)
  }
  const chars = [...text]
  if (chars.length <= room) return text
  return room <= 1 ? "…" : `${chars.slice(0, room - 1).join("")}…`
}

/** Shared on/off glyph for both toggle layouts; focus never changes its state color. */
export function Toggle({ checked, theme }: { checked: boolean; theme: Theme }) {
  return <text width={4} height={1} flexShrink={0} fg={checked ? theme.success : theme.dim} wrapMode="none">{checked ? "[━●]" : "[●─]"}</text>
}

/** Read the actual layout, including subsequent terminal and sibling resizes. */
export function useBodyHeight(fallback = 1) {
  const renderer = useRenderer()
  const ref = useRef<BoxRenderable | null>(null)
  const [size, setSize] = useState({ height: fallback, width: 80 })
  useEffect(() => {
    const node = ref.current
    if (!node) return
    let previous = ""
    const read = () => {
      const height = Math.max(1, Math.floor(node.height))
      const width = Math.max(1, Math.floor(node.width))
      const signature = `${width}:${height}`
      if (signature !== previous) { previous = signature; setSize({ height, width }) }
    }
    // Native-scene boxes reject per-node resize hooks. Frame events run after
    // native layout, and also cover changes to sibling and parent allocations.
    renderer.on("frame", read)
    return () => { renderer.off("frame", read) }
  }, [renderer])
  return { ref, ...size }
}

export function Lines({
  rows,
  selected,
  theme,
  visible,
  rail = false,
  onPress,
}: {
  rows: Line[]
  selected: number
  theme: Theme
  /** Used only until the box reports its real height. */
  visible?: number
  /** Solid thumb when the windowed list is taller than the box. */
  rail?: boolean
  onPress: (index: number) => void
}) {
  const full = useContext(FullscreenContext)
  const { ref: boxRef, height: fitted, width } = useBodyHeight(visible ?? Math.max(1, rows.length))
  const indicator = full && rows.length > fitted && fitted > 2
  const tagged = full && rows.length > fitted && fitted <= 2
  const slots = Math.max(1, fitted - (indicator ? 1 : 0))
  const startRef = useRef(0)
  const selectedStart = selected < 0 ? 0 : paletteWindow(startRef.current, selected, rows.length, slots)
  startRef.current = selectedStart
  // The wheel scrolls the window only; the selection and onPress stay put.
  const [wheelState, setWheelState] = useState({ selected, offset: 0 })
  const wheelOffset = wheelState.selected === selected ? wheelState.offset : 0
  const maxStart = Math.max(0, rows.length - slots)
  const start = Math.max(0, Math.min(maxStart, selectedStart + wheelOffset))
  const latest = useRef({ selected, selectedStart, offset: wheelOffset, maxStart })
  latest.current = { selected, selectedStart, offset: wheelOffset, maxStart }
  const onWheel = (event: { scroll?: { direction?: string } }) => {
    const direction = event.scroll?.direction
    const step = direction === "down" ? 1 : direction === "up" ? -1 : 0
    if (!step) return
    const now = latest.current
    const next = Math.max(0, Math.min(now.maxStart, now.selectedStart + now.offset + step))
    setWheelState({ selected: now.selected, offset: next - now.selectedStart })
  }
  const window = rows.slice(start, start + slots)
  const column = rows[0]?.aligned ? labelColumn(rows.map((row) => row.label), Math.max(1, width - 4)) : 0
  const showRail = (rail || !full) && rows.length > slots
  const thumb = showRail ? Math.max(1, Math.min(slots, Math.round((slots / rows.length) * slots))) : 0
  const railOffset = showRail ? Math.round((start / Math.max(1, rows.length - slots)) * Math.max(0, slots - thumb)) : 0
  return (
    <box ref={boxRef} flexDirection="column" flexGrow={1} flexBasis={0} flexShrink={1} minHeight={0} overflow="hidden" onMouseScroll={onWheel}>
      {rows.length === 0 ? <text fg={theme.dim}> Nothing here yet</text> : null}
      {window.map((row, index) => {
        const absolute = start + index
        return (
          <LineRow
            key={index}
            row={row}
            on={selected >= 0 && absolute === selected}
            theme={theme}
            full={full}
            width={width}
            column={column}
            onPress={() => onPress(absolute)}
          />
        )
      })}
      {showRail ? (
        <box position="absolute" right={0} top={0} width={1} height={slots} flexDirection="column" zIndex={2} backgroundColor={theme.panel}>
          {Array.from({ length: slots }, (_, index) => {
            const on = index >= railOffset && index < railOffset + thumb
            return <text key={index} height={1} fg={on ? theme.dim : theme.panel} bg={theme.panel}>{on ? "█" : " "}</text>
          })}
        </box>
      ) : null}
      {tagged ? <box position="absolute" right={1} bottom={0} height={1} backgroundColor={theme.bg} zIndex={1}><text fg={theme.dim} wrapMode="none">{`${start > 0 && start + slots >= rows.length ? "↑ " : ""}${Math.min(rows.length, start + slots)}/${rows.length}${start + slots < rows.length ? " ↓" : ""}`}</text></box> : null}
      <box position="absolute" left={0} bottom={0} width="100%" height={1} visible={indicator} backgroundColor={theme.bg} zIndex={1}>
        <text fg={theme.dim} wrapMode="none">{` ${start > 0 ? "↑ " : ""}${start + 1}–${Math.min(rows.length, start + slots)} / ${rows.length}${start + slots < rows.length ? " ↓" : ""}`}</text>
      </box>
    </box>
  )
}

function LineRow({
  row,
  on,
  theme,
  onPress,
  full,
  width,
  column = 0,
}: {
  row: Line
  on: boolean
  theme: Theme
  onPress: () => void
  full: boolean
  width: number
  column?: number
}) {
  const [hot, setHot] = useState(false)
  const bar = !full && on
  const labelColor = bar ? theme.selFg : on || hot ? theme.accent : row.dim ? theme.dim : theme.fg
  const detailColor = bar ? theme.selFg : row.color ? theme[row.color] as string : theme.dim
  const markerColor = bar ? theme.selFg : on ? theme.accent : theme.dim
  const marker = on ? "› " : "  "
  const hasSwitch = row.toggle != null || row.radio != null
  const switchCell = row.radio != null ? <text fg={row.radio ? theme.accent : theme.dim}>{row.radio ? "(●)" : "( )"}</text> : <Toggle checked={row.toggle === true} theme={theme} />
  const inlineSwitch = row.toggleLayout === "detail" && row.toggle != null
  const aside = [row.detail, row.badge?.text].filter(Boolean).join("  ")
  const inner = Math.max(1, width - 4)
  const splitLabel = row.split ? fitAside(row.label, aside, inner) : row.label
  const splitAside = row.split ? fitAsideText(aside, inner - [...splitLabel].length - 1) : aside
  const aligned = row.aligned && column > 0 && !row.split
  const shownLabel = aligned ? padLabel(row.label, column) : splitLabel
  const shownDetail = aligned && row.detail ? padLabel(row.detail, Math.max(1, inner - column - 2)).trimEnd() : row.detail
  const content = <><span fg={labelColor}>{shownLabel}</span>
    {row.split ? null : row.badge ? <span fg={theme[row.badge.role]}>{`  ${row.badge.text}`}</span> : null}
    {row.split ? null : row.detail ? <span fg={detailColor}>{`  ${shownDetail}`}</span> : null}
    {inlineSwitch ? <span fg={row.toggle ? theme.success : theme.dim}>{`  ${row.toggle ? "[━●]" : "[●─]"}`}</span> : null}
  </>
  return (
    <box width="100%" height={1} flexShrink={0} flexDirection={hasSwitch || row.split ? "row" : "column"} backgroundColor={full ? on || hot ? theme.panel : theme.bg : bar ? theme.selBg : undefined} paddingLeft={1} paddingRight={1} onMouseOver={() => setHot(true)} onMouseOut={() => setHot(false)} onMouseDown={onPress}>
      {hasSwitch ? <>
        <text width={2} height={1} flexShrink={0} fg={markerColor}>{marker}</text>
        {row.toggleLayout === "before" ? <box width={5} height={1} flexShrink={0}>{switchCell}</box> : null}
        <box flexGrow={1} flexBasis={0} minWidth={0} overflow="hidden"><text wrapMode="none">{content}</text></box>
        {row.toggleLayout !== "before" && !inlineSwitch ? <box width={5} height={1} flexShrink={0} paddingLeft={1}>{switchCell}</box> : null}
      </> : row.split ? <>
        <text width={2} height={1} flexShrink={0} fg={markerColor}>{marker}</text>
        <box flexGrow={1} flexBasis={0} minWidth={0} overflow="hidden"><text wrapMode="none" fg={labelColor}>{splitLabel}</text></box>
        {splitAside && splitAside !== aside ? <text height={1} flexShrink={0} wrapMode="none" fg={detailColor}>{splitAside}</text> : aside ? <text height={1} flexShrink={0} wrapMode="none"><span fg={detailColor}>{row.detail ?? ""}</span>{row.detail && row.badge ? <span fg={theme.dim}>{"  "}</span> : null}{row.badge ? <span fg={theme[row.badge.role]}>{row.badge.text}</span> : null}</text> : null}
      </> : <text wrapMode="none"><span fg={markerColor}>{marker}</span>{content}</text>}
    </box>
  )
}

export function Note({ text, theme, color }: { text: string; theme: Theme; color?: string }) {
  if (!text) return null
  return <box paddingLeft={1} paddingRight={1}><text fg={color ?? theme.dim}>{text}</text></box>
}

export function FieldList({
  rows,
  selected,
  theme,
  editing,
  onPress,
}: {
  rows: Line[]
  selected: number
  theme: Theme
  editing?: boolean
  onPress: (index: number) => void
}) {
  const full = useContext(FullscreenContext)
  const { ref, height, width } = useBodyHeight(12)
  const slots = Math.max(1, Math.floor(height / 3))
  const start = paletteWindow(0, selected, rows.length, slots)
  const above = start
  const below = Math.max(0, rows.length - start - slots)
  return (
    <box ref={ref} flexDirection="column" flexGrow={1} flexBasis={0} maxHeight={rows.length * 3} minHeight={0} overflow="hidden">
      {rows.slice(start, start + slots).map((row, offset) => row.toggle != null
        ? <box key={start + offset} height={3} flexShrink={0} paddingTop={1} paddingBottom={1}><LineRow row={row} on={start + offset === selected} theme={theme} full={full} width={width} onPress={() => onPress(start + offset)} /></box>
        : <InputField key={start + offset} field={row.label} label={row.label} value={row.detail ?? ""} active={start + offset === selected} editing={editing && start + offset === selected} theme={theme} onPress={() => onPress(start + offset)} />)}
      {above > 0 ? <box position="absolute" right={2} top={0} height={1} backgroundColor={theme.bg} zIndex={2}><text fg={theme.dim} wrapMode="none">{` ↑ ${above} more `}</text></box> : null}
      {below > 0 ? <box position="absolute" right={2} top={slots * 3 - 1} height={1} backgroundColor={theme.bg} zIndex={2}><text fg={theme.dim} wrapMode="none">{` ↓ ${below} more `}</text></box> : null}
    </box>
  )
}

export function Split({
  wide,
  theme,
  listTitle,
  list,
  detail,
}: {
  wide: boolean
  theme: Theme
  listTitle?: string
  list: ReactNode
  detail: ReactNode
}) {
  return (
    <box flexDirection={wide ? "row" : "column"} flexGrow={1} flexBasis={0} minHeight={0} gap={1}>
      <box width={wide ? "42%" : "100%"} flexGrow={wide ? 0 : 2} flexBasis={wide ? undefined : 0} minWidth={0} minHeight={0} flexDirection="column">
        <Panel title={listTitle || "select"} hot theme={theme}>
        {list}
        </Panel>
      </box>
      <box flexGrow={1} flexBasis={0} minWidth={0} minHeight={0} flexDirection="column">
        <Panel title="detail" hot={false} theme={theme}>
        {detail}
        </Panel>
      </box>
    </box>
  )
}

export function Panel({
  title,
  mark,
  actions,
  maxLines,
  status,
  hot,
  theme,
  children,
}: {
  title: string
  /** Index of an existing shortcut letter in the title. */
  mark?: number
  /** Clickable actions placed in the top-right border. */
  actions?: ReactNode
  /** Content rows. When set, the box does not grow past this. */
  maxLines?: number
  status?: string
  hot: boolean
  theme: Theme
  children: ReactNode
}) {
  return (
    <box
      flexGrow={maxLines == null ? 1 : 0}
      flexBasis={maxLines == null ? 0 : undefined}
      flexShrink={maxLines == null ? 1 : 0}
      height={maxLines == null ? undefined : maxLines + 2}
      minHeight={0}
      minWidth={0}
      overflow="hidden"
      flexDirection="column"
    >
      <box border borderStyle="rounded" borderColor={hot ? theme.accent : theme.dim} title={` ${title} `} bottomTitle={status ? ` ${status} ` : undefined} bottomTitleAlignment="right" titleColor={mark != null ? hot ? theme.fg : theme.dim : hot ? theme.accent : theme.dim} flexGrow={1} flexBasis={0} minHeight={0} minWidth={0} overflow="hidden" flexDirection="column">
        {children}
      </box>
      {mark != null && mark >= 0 && mark < title.length ? <text position="absolute" left={3 + mark} top={0} height={1} width={1} zIndex={1} fg={theme.accent} bg={theme.bg}>{title[mark]}</text> : null}
      {actions ? <box position="absolute" right={2} top={0} height={1} flexDirection="row" backgroundColor={theme.bg} zIndex={1}>{actions}</box> : null}
    </box>
  )
}

export function sendKey(send: (request: unknown) => void, code: string | { Char: string }) {
  send({ SendKey: { code, mods: 0 } })
}

/** Compatibility for existing view callbacks; direct selection, never arrow replay. */
export function nudge(send: (request: unknown) => void, _from: number, to: number) {
  select(send, to)
}

export function Paragraphs({ lines, theme, clip = false }: { lines: string[]; theme: Theme; clip?: boolean }) {
  return (
    <scrollbox flexGrow={1} flexBasis={0} minHeight={0} scrollY focusable={false} scrollbarOptions={scrollbars(theme)} contentOptions={FLUSH_CONTENT}>
      {lines.map((line, index) => (
        clip
          ? <box key={index} height={1} minWidth={0} overflow="hidden"><text fg={theme.fg} wrapMode="none">{line || " "}</text></box>
          : <text key={index} fg={theme.fg}>
            {line || " "}
          </text>
      ))}
    </scrollbox>
  )
}

/** Daemon-owned input: the outline makes the editing target visible. */
export function InputField({ label, value, placeholder = "Not set", active = false, editing = active, theme, onPress, field, secret = false, onChange }: {
  label: string; value: string; placeholder?: string; active?: boolean; editing?: boolean; theme: Theme; onPress?: () => void; field?: string; secret?: boolean; onChange?: (value: string) => void
}) {
  const update = useContext(DraftContext)
  const { ref, width } = useBodyHeight(3)
  if ((onChange || update && field) && editing) return <EditableField key={label} label={label} value={value} placeholder={placeholder} theme={theme} secret={secret} digits={["Max turns", "Max out tokens"].includes(field ?? "")} listNavigation={["query", "history_query", "Model", "directory"].includes(field ?? "")} syncExternal={field === "directory"} onChange={onChange ?? ((next) => update!(field!, next))} />
  const chars = [...value]
  const capacity = Math.max(1, width - 5)
  const shown = editing && chars.length > capacity ? `…${chars.slice(-(capacity - 1)).join("")}` : value
  return (
    <box ref={ref} height={3} flexShrink={0} border borderStyle="rounded" borderColor={active ? theme.accent : theme.dim} title={` ${label} `} titleColor={active ? theme.accent : theme.dim} flexDirection="column" onMouseDown={onPress}>
      <box height={1} paddingLeft={1} paddingRight={1}>
        <text wrapMode="none"><span fg={value ? theme.fg : theme.dim}>{shown || placeholder}</span>{editing ? <span fg={theme.accent}>▮</span> : null}</text>
      </box>
    </box>
  )
}

export function Action({ label, theme, onPress, primary = false, disabled = false, plain = false }: { label: string; theme: Theme; onPress: () => void; primary?: boolean; disabled?: boolean; plain?: boolean }) {
  const [hot, setHot] = useState(false)
  const full = useContext(FullscreenContext) || plain
  const shortcut = full ? /^(.*?)( \([^()]+\))$/.exec(label) : null
  return <box height={1} flexShrink={0} paddingLeft={1} paddingRight={1} backgroundColor={!full && primary ? theme.selBg : hot ? theme.panel : undefined} onMouseOver={() => setHot(true)} onMouseOut={() => setHot(false)} onMouseDown={() => { if (!disabled) onPress() }}><text fg={disabled ? (full && primary ? theme.accent : theme.dim) : !full ? primary ? theme.selFg : theme.accent : primary || hot ? theme.accent : theme.fg}>{full ? shortcut ? <><span>{shortcut[1]}</span><span fg={theme.dim}>{shortcut[2]}</span></> : label : `[ ${label} ]`}</text></box>
}

export type HintSegment = { id: string; label: string; drop: number }

/**
 * Ids of the footer segments that fit in `room` columns on one row. Segments go
 * lowest `drop` first; each takes its label plus the Action's 2 columns of padding.
 */
export function fitSegments(segments: HintSegment[], room: number): Set<string> {
  const kept = new Set(segments.map((seg) => seg.id))
  const width = () => segments.reduce((sum, seg) => kept.has(seg.id) ? sum + seg.label.length + 2 : sum, 0)
  for (const seg of [...segments].sort((x, y) => x.drop - y.drop)) {
    if (width() <= room) break
    kept.delete(seg.id)
  }
  return kept
}

/** Tab row above a session list (hub and remote picker): the active pane is primary. */
export function PaneTabs<T extends string>({ tabs, active, theme, disabled = false, onPick }: { tabs: { id: T; label: string }[]; active: T; theme: Theme; disabled?: boolean; onPick: (id: T) => void }) {
  return <box flexDirection="row" flexShrink={0}>{tabs.map((tab) => <Action key={tab.id} disabled={disabled} label={tab.label} primary={tab.id === active} theme={theme} onPress={() => onPick(tab.id)} />)}</box>
}

export function Controls({ actions, theme, send }: { actions: ActionDescriptor[]; theme: Theme; send: (request: unknown) => void }) {
  return <box flexDirection="row" flexWrap="wrap" columnGap={1} rowGap={0} flexShrink={0}>
    {actions.map((action, index) => <Action key={index} label={action.label} primary={action.primary} disabled={action.disabled} theme={theme} onPress={() => {
      if (action.action) send({ MenuAction: action.action })
      else if (action.key) send({ SendKey: action.key })
    }} />)}
  </box>
}

function EditableField({ label, value, placeholder, secret, theme, onChange, listNavigation, syncExternal = false, digits = false }: { label: string; value: string; placeholder: string; secret: boolean; theme: Theme; onChange: (value: string) => void; listNavigation: boolean; syncExternal?: boolean; digits?: boolean }) {
  const contextDrafts = useContext(NativeDraftContext)
  const localDrafts = useRef(new Map<string, NativeDraft>())
  const drafts = contextDrafts ?? localDrafts.current
  const suspended = useContext(InputSuspendedContext)
  const ref = useRef<InputRenderable | null>(null)
  const saved = drafts.get(label)
  const initial = useRef(saved?.text ?? (secret ? "" : value))
  const [length, setLength] = useState([...initial.current].length)
  const lastSent = useRef(initial.current)
  const remote = useRef(value)
  const acceptRemote = useRef(syncExternal)
  remote.current = value
  acceptRemote.current = syncExternal
  const emit = (text: string) => { if (text !== lastSent.current) { lastSent.current = text; onChange(text) } }
  const remember = () => {
    const node = ref.current
    if (node) drafts.set(label, {text: node.plainText, cursor: node.cursorOffset, selection: node.editorView.getSelection()})
  }
  // Native buffer owns cursor, selection, paste and draft. Snapshot refreshes
  // cannot replace this input while the user is editing it.
  useEffect(() => {
    const node = ref.current
    if (node && saved) {
      node.cursorOffset = saved.cursor
      if (saved.selection) node.setSelection(saved.selection.start, saved.selection.end)
    } else if (node) node.cursorOffset = offsetOfChar(node as unknown as CaretArea, Infinity)
    nativeMenuInput.current = node
    nativeMenuInput.flush = () => {
      if (!node) return
      remember()
      const text = node.plainText
      const next = remote.current
      // Tab already entered this directory. Flushing the old prefix would undo it.
      if (acceptRemote.current && text.length > 0 && next.length > text.length && next.startsWith(text)) return
      emit(text)
    }
    nativeMenuInput.multiline = false
    nativeMenuInput.listNavigation = listNavigation
    return () => { remember(); if (nativeMenuInput.current === node) { nativeMenuInput.current = null; nativeMenuInput.flush = undefined } }
  }, [])
  // Tab writes the entered directory back into the query. Put that path in the
  // box, caret at the end, so the next Tab enters the next directory. A shorter
  // echo of what the user already typed is left alone.
  useEffect(() => {
    if (!syncExternal) return
    const node = ref.current
    if (!node) return
    const local = node.plainText
    if (local === value) {
      lastSent.current = value
      return
    }
    if (composerIsAhead(local, value)) return
    lastSent.current = value
    node.setText(value)
    const end = offsetOfChar(node as unknown as CaretArea, Infinity)
    node.cursorOffset = end
    drafts.set(label, { text: value, cursor: end, selection: null })
    setLength([...value].length)
  }, [syncExternal, value, label])
  return <box height={3} flexShrink={0} border borderStyle="rounded" borderColor={theme.accent} title={` ${label} `} titleColor={theme.accent} flexDirection="column">
    <box height={1} paddingLeft={1} paddingRight={1}>
      <input ref={ref} flexGrow={1} focused={!suspended} keyBindings={[{ name: "a", ctrl: true, action: "select-all" }]} value={initial.current} placeholder={placeholder} textColor={secret ? theme.bg : theme.fg} focusedTextColor={secret ? theme.bg : theme.fg} backgroundColor={theme.bg} focusedBackgroundColor={theme.bg} cursorColor={theme.accent} onCursorChange={remember} onInput={(next: string) => {
        if (digits && /\D/.test(next)) {
          const node = ref.current
          const filtered = next.replace(/\D/g, "")
          if (node) {
            const before = node.cursorOffset
            node.setText(filtered)
            node.cursorOffset = Math.min(filtered.length, next.slice(0, before).replace(/\D/g, "").length)
          }
          next = filtered
        }
        remember(); setLength([...next].length); emit(next)
      }} />
      {secret ? <box position="absolute" left={1} top={0}><text fg={theme.fg}>{"•".repeat(Math.min(60, length))}</text></box> : null}
    </box>
  </box>
}

/** Solid thumb over OpenTUI's half-block slider, which otherwise reads as a dashed rail. */
export function SolidScrollBar({ source, theme }: { source: { current: ScrollBoxRenderable | null }; theme: Theme }) {
  const renderer = useRenderer()
  const [rail, setRail] = useState<{ height: number; thumb: number; offset: number } | null>(null)
  useEffect(() => {
    const read = () => {
      const box = source.current
      if (!box) return
      const view = box.viewport?.height ?? 0
      const size = box.scrollHeight
      const height = box.height
      const top = box.scrollTop
      if (height < 2 || size <= view + 0.5) {
        setRail((current) => current === null ? current : null)
        return
      }
      const thumb = Math.max(1, Math.min(height, Math.round((view / size) * height)))
      const offset = Math.round((top / Math.max(1, size - view)) * Math.max(0, height - thumb))
      setRail((current) => current && current.height === height && current.thumb === thumb && current.offset === offset ? current : { height, thumb, offset })
    }
    renderer.on("frame", read)
    return () => { renderer.off("frame", read) }
  }, [renderer, source])
  if (!rail) return null
  return (
    <box position="absolute" right={0} top={0} width={1} height={rail.height} flexDirection="column" zIndex={3} backgroundColor={theme.panel}>
      {Array.from({ length: rail.height }, (_, index) => {
        const on = index >= rail.offset && index < rail.offset + rail.thumb
        return <text key={index} height={1} fg={on ? theme.dim : theme.panel} bg={theme.panel}>{on ? "█" : " "}</text>
      })}
    </box>
  )
}

export function Document({ children, target, theme }: { children: ReactNode; target?: string; theme?: Theme }) {
  const ref = useRef<ScrollBoxRenderable | null>(null)
  useKeyboard((key) => {
    if (key.eventType === "release") return
    const native = nativeMenuInput.current
    if (!native || !nativeMenuInput.multiline) {
      if (key.name === "pageup") ref.current?.scrollBy(-1, "viewport")
      if (key.name === "pagedown") ref.current?.scrollBy(1, "viewport")
    }
    if (native) return
    if (!target && key.name === "up") ref.current?.scrollBy(-1)
    if (!target && key.name === "down") ref.current?.scrollBy(1)
    if (!target && key.name === "home") ref.current?.scrollTo(0)
    if (!target && key.name === "end") ref.current?.scrollTo(ref.current.scrollHeight)
  })
  const renderer = useRenderer()
  useEffect(() => {
    if (!target) return
    let previous = ""
    const follow = () => {
      const box = ref.current
      if (!box) return
      const signature = `${box.width}:${box.height}:${box.scrollHeight}`
      if (signature === previous) return
      previous = signature
      box.scrollChildIntoView(target)
    }
    renderer.on("frame", follow)
    return () => { renderer.off("frame", follow) }
  }, [renderer, target])
  return <box flexGrow={1} flexBasis={0} minHeight={0}>
    <scrollbox ref={ref} flexGrow={1} flexBasis={0} minHeight={0} scrollY focusable={false} scrollbarOptions={theme ? scrollbars(theme) : undefined} contentOptions={FLUSH_CONTENT}>{children}</scrollbox>
    {theme ? <SolidScrollBar source={ref} theme={theme} /> : null}
  </box>
}
