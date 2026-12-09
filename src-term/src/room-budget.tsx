import { useEffect, useMemo, useRef, useState } from "react"
import { useKeyboard, useTerminalDimensions } from "@opentui/react"
import type { Theme } from "./theme.ts"
import type { BudgetEdit, BudgetView, FieldError, Proposal } from "./room-link.ts"
import { SaveOverlay } from "./room-save.tsx"
import { PanelOverlay } from "./room-overlay.tsx"
import { paletteWindow } from "./palette.ts"
import { clip } from "./room-status.ts"
import {
  CHIEF_HARD, cellText, cellsOf, concurrencyNote, concurrencyValue, editsOf, firstError, keyOf, laneSpend, money, panelRows, parseCount,
  parseMoney, shownValue, totalSpend, unpricedNote, withDraft, type Cell, type Drafts, type PanelRow,
} from "./room-budget.ts"

/** Rows the panel's own chrome takes (border, header, blank rows, the concurrency block, hints). The lane list gets the rest. */
const CHROME = 19

/**
 * `/budget` (§3.11): spend limits per goal and live concurrency, as a client-local panel. Nothing is
 * saved from here: `s` asks the daemon what saving would change, and the save prompt (No is the
 * default) decides. Esc, No and an expired proposal leave the file as it was.
 */
export function BudgetPanel({ theme, view, check, proposal, onDraft, onSave, onDecide, onBack }: {
  theme: Theme
  view: BudgetView | null
  /** The daemon's dry run of the current edits. */
  check: { ok: boolean; errors: FieldError[] } | null
  proposal: Proposal | null
  onDraft: (edits: BudgetEdit[]) => void
  onSave: (edits: BudgetEdit[]) => void
  onDecide: (yes: boolean) => void
  onBack: () => void
}) {
  const { height, width } = useTerminalDimensions()
  const rows = useMemo(() => (view ? panelRows(view) : []), [view])
  const [at, setAt] = useState(0)
  const [cell, setCell] = useState<Cell>("soft")
  const [drafts, setDrafts] = useState<Drafts>({})
  const [typing, setTyping] = useState<string | null>(null)
  const [error, setError] = useState("")
  const askedFor = useRef<PanelRow | null>(null)

  // A proposal that is over (saved, discarded, expired) takes every edit with it: No discards everything.
  const wasOpen = useRef(false)
  useEffect(() => {
    if (proposal) wasOpen.current = true
    else if (wasOpen.current) {
      wasOpen.current = false
      setDrafts({})
      setError("")
      onDraft([])
    }
  }, [proposal])

  const selected = Math.min(at, Math.max(0, rows.length - 1))
  const row = rows[selected]
  const cells = row ? cellsOf(row) : []
  const active: Cell | "value" = cells[0] === "value" ? "value" : cell
  const edits = view ? editsOf(view, drafts) : []
  const problem = error || firstError(check)

  const change = (next: Drafts) => {
    setDrafts(next)
    if (view) onDraft(editsOf(view, next))
  }

  const edit = () => {
    if (!view || !row) return
    if (row.kind === "lane" && row.lane.no_hard && active === "hard") return setError(CHIEF_HARD)
    askedFor.current = row
    const now = shownValue(view, drafts, row, active)
    setTyping(now === undefined ? "" : String(now))
    setError("")
  }

  const clear = () => {
    if (!view || !row || typing !== null) return
    if (row.kind === "lane" && row.lane.no_hard && active === "hard") return setError(CHIEF_HARD)
    change(withDraft(view, drafts, row, active, null))
    setError("")
  }

  const apply = (text: string) => {
    const target = askedFor.current
    setTyping(null)
    if (!view || !target) return
    const parsed = target.kind === "live" || target.kind === "parallel" ? parseCount(text) : parseMoney(text)
    if (!parsed.ok) return setError(parsed.error)
    setError("")
    change(withDraft(view, drafts, target, target.kind === "live" || target.kind === "parallel" ? "value" : active, parsed.value))
  }

  useKeyboard((key) => {
    if (key.eventType === "release") return
    // The save prompt owns every key while it is up.
    if (proposal) return
    if (typing !== null) {
      if (key.name === "escape") { setTyping(null); setError("") }
      return
    }
    if (key.name === "escape" || key.name === "q") return onBack()
    if (key.name === "up") return setAt(Math.max(0, selected - 1))
    if (key.name === "down") return setAt(Math.min(Math.max(0, rows.length - 1), selected + 1))
    if (key.name === "pageup") return setAt(Math.max(0, selected - 8))
    if (key.name === "pagedown") return setAt(Math.min(Math.max(0, rows.length - 1), selected + 8))
    if (key.name === "left") return setCell("soft")
    if (key.name === "right" || key.name === "tab") return setCell((c) => (c === "soft" ? "hard" : "soft"))
    if (key.name === "return" || key.name === "enter") return edit()
    if (key.name === "x") return clear()
    if (key.name === "s") {
      if (!edits.length) return setError("Nothing to save: no cell changed.")
      if (firstError(check)) return
      return onSave(edits)
    }
  })

  if (proposal) return <PanelOverlay theme={theme}><SaveOverlay theme={theme} proposal={proposal} onAnswer={onDecide} /></PanelOverlay>

  const title = ` ultra · budget `
  if (!view) {
    return (
      <box flexDirection="column" flexGrow={1} backgroundColor={theme.bg} paddingTop={1}>
        <box flexDirection="column" border borderStyle="rounded" borderColor={theme.dim} title={title} titleColor={theme.accent} paddingLeft={1} paddingRight={1} flexShrink={0}>
          <text fg={theme.dim} wrapMode="none">Loading the budget…</text>
          <text fg={theme.dim} wrapMode="none">Esc back</text>
        </box>
      </box>
    )
  }

  const laneRows = rows.filter((r) => r.kind === "lane")
  const visible = Math.max(3, height - CHROME)
  const laneAt = Math.max(0, laneRows.findIndex((r) => r.id === row?.id && r.kind === "lane"))
  const start = paletteWindow(0, row?.kind === "lane" ? laneAt : 0, laneRows.length, visible)
  const shownLanes = laneRows.slice(start, start + visible)
  const inner = Math.max(40, width - 8)
  const NAME = 26

  const money_ = (r: PanelRow, c: Cell) => {
    const v = shownValue(view, drafts, r, c)
    const dirty = keyOf(r, c) in drafts
    return { text: `${c} ${cellText(v)}${dirty ? "*" : ""}`, dirty }
  }
  const moneyCells = (r: PanelRow, spend: string, name: string, na = false) => {
    const here = r.id === row?.id
    const cellSpan = (c: Cell, text: string, dirty: boolean) => {
      const on = here && active === c
      return <span key={c} fg={on ? theme.selFg : dirty ? theme.accent : theme.fg} bg={on ? theme.selBg : undefined}>{text.padEnd(13)}</span>
    }
    const soft = money_(r, "soft")
    const hard = na ? { text: "hard n/a", dirty: false } : money_(r, "hard")
    return (
      <text key={`${r.kind}-${r.id}`} wrapMode="none">
        <span fg={here ? theme.accent : theme.fg}>{`${here ? "▸ " : "  "}${clip(name, NAME).padEnd(NAME)}`}</span>
        {cellSpan("soft", soft.text, soft.dirty)}
        <span> </span>
        {na ? <span fg={theme.dim}>{hard.text.padEnd(13)}</span> : cellSpan("hard", hard.text, hard.dirty)}
        <span fg={theme.dim}>{` ${clip(spend, Math.max(8, inner - NAME - 30))}`}</span>
      </text>
    )
  }
  const allRow: PanelRow = { kind: "all", id: "all" }
  const laneRow = (r: PanelRow) => {
    if (r.kind !== "lane") return null
    const name = r.lane.origin === "user" ? `${r.lane.display} (yours)` : r.lane.display
    return moneyCells(r, laneSpend(r.lane), name, r.lane.no_hard)
  }
  const count = (kind: "live" | "parallel") => {
    const here = kind === row?.id
    const v = concurrencyValue(view, drafts, kind)
    const dirty = kind in drafts
    return (
      <text key={kind} wrapMode="none">
        <span fg={here ? theme.accent : theme.fg}>{`${here ? "▸ " : "  "}${(kind === "live" ? "live lanes" : "coding lanes").padEnd(NAME)}`}</span>
        <span fg={here ? theme.selFg : dirty ? theme.accent : theme.fg} bg={here ? theme.selBg : undefined}>{`${v ?? "—"}${dirty ? "*" : ""}`.padEnd(6)}</span>
        <span fg={theme.dim}>{` ${concurrencyNote(view, kind)}`}</span>
      </text>
    )
  }

  const note = unpricedNote(view)
  const place = laneRows.length > visible ? ` · lanes ${start + 1}-${start + shownLanes.length} of ${view.lanes_total}` : ""
  const more = view.lanes_total > view.lanes.length ? `+${view.lanes_total - view.lanes.length} more lanes not listed (edit a lane's model or brief in /minion)` : ""
  return (
    <box flexDirection="column" flexGrow={1} backgroundColor={theme.bg} paddingTop={1}>
      <box flexDirection="column" border borderStyle="rounded" borderColor={theme.accent} title={title} titleColor={theme.accent} paddingLeft={1} paddingRight={1} flexShrink={0}>
        <text fg={theme.dim} wrapMode="none">{`Spend limits per goal. Empty = no limit.${" ".repeat(Math.max(2, NAME + 14))}this goal so far`}</text>
        {moneyCells(allRow, totalSpend(view.all), "All of /ultra (every preset)")}
        {view.goal_extra > 0 ? <text fg={theme.dim} wrapMode="none">{`  this goal is raised by ${money(view.goal_extra)} (/budget +usd)`}</text> : null}
        <text> </text>
        <text fg={theme.fg} wrapMode="none">{`${view.preset_display} lanes${place}`}</text>
        {shownLanes.map((r) => laneRow(r))}
        {more ? <text fg={theme.dim} wrapMode="none">{`  ${more}`}</text> : null}
        <text> </text>
        <text fg={theme.fg} wrapMode="none">{`${view.preset_display}, at once`}</text>
        {count("live")}
        {view.concurrency.default_parallel_code !== undefined || view.concurrency.parallel_code !== undefined ? count("parallel") : null}
        <text fg={theme.dim} wrapMode="none">More lanes than this wait their turn; none are refused.</text>
        {note ? <text fg={theme.dim} wrapMode="word">{note}</text> : null}
        <text> </text>
        {typing !== null ? (
          <box flexDirection="row" height={1} flexShrink={0}>
            <text fg={theme.accent} wrapMode="none">{`${promptFor(row, active)} `}</text>
            <input
              value={typing}
              focused
              placeholder={row?.kind === "live" || row?.kind === "parallel" ? "lanes (empty: default)" : "dollars (empty: no limit)"}
              placeholderColor={theme.dim}
              textColor={theme.fg}
              focusedTextColor={theme.fg}
              backgroundColor={theme.bg}
              focusedBackgroundColor={theme.bg}
              cursorColor={theme.accent}
              onInput={(value: string) => setTyping(value)}
              onSubmit={() => apply(typing)}
            />
          </box>
        ) : problem ? (
          <text fg={theme.error} wrapMode="word">{problem}</text>
        ) : (
          <text fg={theme.dim} wrapMode="none">{edits.length ? `${edits.length} change${edits.length === 1 ? "" : "s"} not saved yet (marked *)` : " "}</text>
        )}
        <text fg={theme.dim} wrapMode="none">{typing !== null ? "Enter sets the cell · Esc cancels" : "↑↓ choose · ←→ cell · Enter edit · x clear · s save · Esc back"}</text>
        <text fg={theme.dim} wrapMode="none">/budget +5 raises this goal's limits only</text>
      </box>
    </box>
  )
}

function promptFor(row: PanelRow | undefined, cell: Cell | "value"): string {
  if (!row) return ""
  if (row.kind === "live") return "live lanes (1-16):"
  if (row.kind === "parallel") return "coding lanes (up to live lanes):"
  const who = row.kind === "all" ? "All of /ultra" : row.lane.display
  return `${who} · ${cell} limit, USD:`
}
