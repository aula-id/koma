import { wrapBrief } from "./room-brief.ts"

/**
 * The one reusable yes/no of /ultra (spec section 5): a full-width box just above the composer.
 * This file is the pure part: what it says, how it is cut to fit, and its keys.
 */
export type OverlayTone = "fg" | "dim" | "warn" | "error" | "success"
export type OverlayLine = { text: string; tone?: OverlayTone }
/** `yes: null` means there is nothing to confirm, only a way back (`no` names it). */
export type OverlaySpec = { title: string; lines: OverlayLine[]; no: string; yes: string | null; keys?: string }

export const OVERLAY_KEYS = "Enter = No · y = Yes · Esc = No"
export const OVERLAY_BACK_KEYS = "Enter or Esc = back"
/** Border (2), the gap before the buttons (1), the buttons (1) and the key hint (1). */
export const OVERLAY_CHROME = 5

/** The text cells inside the box: the border and one cell of padding on each side. */
export function overlayInner(width: number): number {
  return Math.max(10, width - 4)
}

/** Every line cut into rows of at most `width - 4` cells, each row keeping its line's tone. */
export function overlayWrapped(spec: OverlaySpec, width: number): OverlayLine[] {
  const room = overlayInner(width)
  const rows: OverlayLine[] = []
  for (const line of spec.lines) {
    for (const text of wrapBrief(line.text, room)) rows.push({ text, tone: line.tone })
  }
  return rows
}

/** The tallest the overlay may be: 60% of the screen. */
export function overlayCap(height: number): number {
  return Math.max(OVERLAY_CHROME + 2, Math.floor(height * 0.6))
}

/** Rows of text the overlay may show, given the screen height and the rows `children` take. */
export function overlayRoom(height: number, extra = 0): number {
  return Math.max(1, overlayCap(height) - OVERLAY_CHROME - extra)
}

/** The rows on screen from `offset`, and whether some are cut (then space or PgUp/PgDn scroll). */
export function overlayRows(spec: OverlaySpec, width: number, maxRows: number, offset = 0): { shown: OverlayLine[]; scroll: boolean } {
  const all = overlayWrapped(spec, width)
  const room = Math.max(1, maxRows)
  if (all.length <= room) return { shown: all, scroll: false }
  const start = Math.max(0, Math.min(offset, all.length - room))
  return { shown: all.slice(start, start + room), scroll: true }
}

/** The largest scroll offset for the rows that do not fit. */
export function overlayMaxOffset(spec: OverlaySpec, width: number, maxRows: number): number {
  return Math.max(0, overlayWrapped(spec, width).length - Math.max(1, maxRows))
}

export type OverlayKey = { name?: string; ctrl?: boolean; meta?: boolean }
export type OverlayStep = { yes: boolean; answer?: boolean }

/**
 * What a key does: Enter = No (or the highlighted chip), `y` = Yes, Esc and `n` = No, the arrows
 * and Tab move the highlight. Without a Yes only Enter, Esc, `n` and `q` do anything, and they say No.
 */
export function overlayKey(yesOn: boolean, hasYes: boolean, key: OverlayKey): OverlayStep {
  if (key.ctrl || key.meta) return { yes: yesOn }
  if (!hasYes) {
    return ["escape", "return", "enter", "q", "n"].includes(key.name ?? "") ? { yes: false, answer: false } : { yes: false }
  }
  switch (key.name) {
    case "y": return { yes: true, answer: true }
    case "n":
    case "escape": return { yes: false, answer: false }
    case "return":
    case "enter": return { yes: yesOn, answer: yesOn }
    case "left": return { yes: false }
    case "right": return { yes: true }
    case "tab": return { yes: !yesOn }
    default: return { yes: yesOn }
  }
}
