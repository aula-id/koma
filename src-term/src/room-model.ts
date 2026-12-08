import type { LaneRow, ModelChoice } from "./room-link.ts"

export type Minion = { avatar: string; display: string; lanes: LaneRow[] }

/** Lane rows grouped by avatar, in the order the daemon listed them. */
export function minions(rows: LaneRow[]): Minion[] {
  const out: Minion[] = []
  for (const row of rows) {
    const found = out.find((m) => m.avatar === row.avatar)
    if (found) found.lanes.push(row)
    else out.push({ avatar: row.avatar, display: row.display, lanes: [row] })
  }
  return out
}

/** Registered models whose name, id or provider contains every word typed. */
export function filterModels(choices: ModelChoice[], query: string): ModelChoice[] {
  const words = query.toLowerCase().split(/\s+/).filter(Boolean)
  if (words.length === 0) return choices
  return choices.filter((c) => {
    const hay = `${c.name} ${c.model_id} ${c.provider}`.toLowerCase()
    return words.every((w) => hay.includes(w))
  })
}

/** The line under the picker when a row is disabled. The daemon sends the canonical text with each such row. */
export function disabledNote(choices: ModelChoice[]): string {
  return choices.find((c) => c.available === false && c.reason)?.reason ?? ""
}

/** Whether a row can be picked. Rows from older daemons carry no flag and are usable. */
export const usable = (choice: ModelChoice): boolean => choice.available !== false

export type SaveChoice = "no" | "yes"
export type SaveKey = { name?: string; ctrl?: boolean; meta?: boolean; shift?: boolean }

/**
 * The shared save prompt ("Save <what> for every project?"). No is the default, so a bare Enter
 * discards. `y` is Yes at once; Tab (or the arrows) moves to Yes and Enter then confirms it; Esc
 * and `n` are No. Returns the new highlight and, when the key settles it, the answer.
 */
export function saveKey(selected: SaveChoice, key: SaveKey): { selected: SaveChoice; answer?: SaveChoice } {
  if (key.ctrl || key.meta) return { selected }
  switch (key.name) {
    case "y": return { selected: "yes", answer: "yes" }
    case "n":
    case "escape": return { selected: "no", answer: "no" }
    case "tab": return { selected: selected === "no" ? "yes" : "no" }
    case "left": return { selected: "no" }
    case "right": return { selected: "yes" }
    case "return":
    case "enter": return { selected, answer: selected }
    default: return { selected }
  }
}
