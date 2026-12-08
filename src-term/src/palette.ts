/** The most rows the `/` and `@` palettes show; short terminals and short lists show fewer. */
export const PALETTE_VISIBLE = 8

type Command = { name: string; desc: string }

/** Suggest commands in src-term without changing their daemon indices. */
export function commandSuggestions(commands: Command[], selected: number) {
  const rows = commands.map((command, sourceIndex) => ({ ...command, sourceIndex })).filter((command) => command.name !== "/select")
  const at = rows.findIndex((row) => row.sourceIndex >= selected)
  return { rows, selected: at < 0 ? Math.max(0, rows.length - 1) : at }
}

/** Skip hidden suggestions while retaining the daemon's navigation/activation. */
export function commandSuggestionOffset(commands: Command[], selected: number, direction: -1 | 0 | 1) {
  const suggestions = commandSuggestions(commands, selected)
  if (!suggestions.rows.length) return 0
  const candidates = suggestions.rows.filter((row) => direction < 0 ? row.sourceIndex < selected : row.sourceIndex > selected)
  const target = direction === 0 ? suggestions.rows[suggestions.selected] : direction < 0 ? candidates.at(-1) : candidates[0]
  return target ? target.sourceIndex - selected : 0
}

/**
 * Keep `selected` inside the visible window.
 * The window stays put while the highlight moves inside it, and shifts by one
 * row only when the highlight would leave the top or bottom edge.
 */
export function paletteWindow(start: number, selected: number, length: number, visible = PALETTE_VISIBLE): number {
  if (length <= 0) return 0
  const sel = Math.max(0, Math.min(selected, length - 1))
  const maxStart = Math.max(0, length - visible)
  let next = Math.max(0, Math.min(start, maxStart))
  if (sel < next) next = sel
  else if (sel >= next + visible) next = sel - visible + 1
  return Math.max(0, Math.min(next, maxStart))
}

/** A palette move: a signed number of visible rows, `0` to snap onto a visible row, or an end. */
export type PaletteMove = number | "home" | "end"

/**
 * The daemon `palette_sel` a move lands on, counted from `selected` (the selection the
 * daemon will have once the steps already sent are applied). Command rows skip the
 * hidden `/select`; file rows are a plain list. Both stop at the ends and never wrap.
 */
export function paletteTarget(commands: Command[], fileCount: number, selected: number, move: PaletteMove): number {
  if (commands.length) {
    const suggestions = commandSuggestions(commands, selected)
    const rows = suggestions.rows
    if (!rows.length) return selected
    if (move === "home") return rows[0]!.sourceIndex
    if (move === "end") return rows.at(-1)!.sourceIndex
    if (move === 0) return rows[suggestions.selected]!.sourceIndex
    const candidates = rows.filter((row) => move < 0 ? row.sourceIndex < selected : row.sourceIndex > selected)
    if (!candidates.length) return selected
    const steps = Math.min(Math.abs(move), candidates.length)
    return (move < 0 ? candidates[candidates.length - steps] : candidates[steps - 1])!.sourceIndex
  }
  if (fileCount <= 0) return selected
  const last = fileCount - 1
  if (move === "home") return 0
  if (move === "end") return last
  return Math.max(0, Math.min(last, selected + move))
}

/**
 * Terminal rows the chat composer, its chrome and a three-row transcript need besides
 * the popup. The popup gives up rows below this so it never squeezes its neighbour.
 */
export const PALETTE_RESERVE = 13

/** Rows the `/` and `@` popup may show at this terminal height: 3 to PALETTE_VISIBLE. */
export function paletteRows(terminalHeight: number): number {
  return Math.max(3, Math.min(PALETTE_VISIBLE, terminalHeight - PALETTE_RESERVE))
}

/** Rows the popup shows for `count` matches: its content, capped by the terminal height. */
export function paletteWindowRows(terminalHeight: number, count: number): number {
  return Math.max(1, Math.min(paletteRows(terminalHeight), count))
}

function cells(text: string): number {
  return [...text].length
}

function cut(text: string, room: number, head: boolean): string {
  const chars = [...text]
  if (chars.length <= room) return text
  if (room <= 0) return ""
  if (room === 1) return "…"
  return head ? `…${chars.slice(chars.length - (room - 1)).join("")}` : `${chars.slice(0, room - 1).join("")}…`
}

/** The widest share of a row the label column takes, so descriptions keep room. */
const LABEL_SHARE = 0.4

/**
 * The label column for a window of rows: the widest label, capped at LABEL_SHARE of `room`
 * (and never below LABEL_MIN), so every description starts in the same column.
 */
export function labelColumn(labels: string[], room: number): number {
  const widest = labels.reduce((most, label) => Math.max(most, cells(label.replace(/[\n\t\r]/g, " "))), 0)
  return Math.min(widest, Math.max(LABEL_MIN, Math.floor(room * LABEL_SHARE)))
}

/** A label cut to `width` cells (ellipsis on the side that carries less identity), padded to it. */
export function padLabel(label: string, width: number, path = false): string {
  const shown = cut(label.replace(/[\n\t\r]/g, " "), width, path)
  return shown + " ".repeat(Math.max(0, width - cells(shown)))
}

/** The share of a row the label keeps before its description is shortened. */
const LABEL_MIN = 12
const DETAIL_GAP = 2

/**
 * Fit a list row (label, then a dim description two cells after it) into `room` cells on one line.
 * The description is shortened first; the label keeps at least LABEL_MIN cells. Paths lose their
 * head (`…/dir/file.rs`), anything else its tail. A cut always ends (or starts) with an ellipsis.
 */
export function fitRow(label: string, detail: string, room: number, path = false): { label: string; detail: string } {
  const flatLabel = label.replace(/[\n\t\r]/g, " ")
  const flatDetail = detail.replace(/[\n\t\r]/g, " ")
  if (room <= 0) return { label: "", detail: "" }
  const labelCells = cells(flatLabel)
  if (!flatDetail) return { label: cut(flatLabel, room, path), detail: "" }
  if (labelCells + DETAIL_GAP + cells(flatDetail) <= room) return { label: flatLabel, detail: flatDetail }
  const kept = Math.min(labelCells, Math.max(LABEL_MIN, room - DETAIL_GAP - 4))
  const fittedLabel = cut(flatLabel, Math.min(room, kept), path)
  const left = room - cells(fittedLabel) - DETAIL_GAP
  // A description cut below four cells says nothing; drop it whole.
  return { label: fittedLabel, detail: left >= 4 ? cut(flatDetail, left, false) : "" }
}
