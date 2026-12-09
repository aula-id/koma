import type { UltraCard } from "./protocol.ts"
import type { WipeInfo } from "./room-link.ts"
import type { OverlayLine, OverlaySpec } from "./room-overlay.ts"

/** The cards the picker shows when the daemon sent none (an older or ungated daemon): the three ids, casual first. */
export const FALLBACK_CARDS: UltraCard[] = [
  { id: "casual", display: "Casual", summary: "A small team that works in your folder.", lineup_short: "", user_added: 0, requires_git: false, default: true, available: true },
  { id: "ultracode", display: "Ultracode", summary: "A coding agent, plus a team of coders when you give it a goal.", lineup_short: "", user_added: 0, requires_git: false, default: false, available: true },
  { id: "security", display: "Security", summary: "A red team that hunts and verifies findings.", lineup_short: "", user_added: 0, requires_git: false, default: false, available: true },
]

export function cardName(cards: UltraCard[], id: string): string {
  return cards.find((c) => c.id === id)?.display ?? (id ? id[0]!.toUpperCase() + id.slice(1) : id)
}

/** The row to highlight first: the remembered or current preset, else the default, else the first one that can be picked. */
export function firstRow(cards: UltraCard[], current: string | null): number {
  const at = cards.findIndex((c) => c.id === current && c.available)
  if (at >= 0) return at
  const def = cards.findIndex((c) => c.default && c.available)
  if (def >= 0) return def
  return Math.max(0, cards.findIndex((c) => c.available))
}

export type PickKey = { name: string; ctrl?: boolean; meta?: boolean }
export type PickStep = { selected: number; pick?: string; cancel?: boolean }

/** Up and down skip rows that cannot be picked; Enter picks the highlighted row, Esc cancels. */
export function pickKey(cards: UltraCard[], selected: number, key: PickKey): PickStep {
  if (key.ctrl || key.meta) return { selected }
  const move = (by: number) => {
    for (let at = selected + by; at >= 0 && at < cards.length; at += by) if (cards[at]!.available) return at
    return selected
  }
  switch (key.name) {
    case "up": case "k": return { selected: move(-1) }
    case "down": case "j": return { selected: move(1) }
    case "escape": return { selected, cancel: true }
    case "return": case "enter": {
      const card = cards[selected]
      return card && card.available ? { selected, pick: card.id } : { selected }
    }
    default: return { selected }
  }
}

/** The `/clear` confirm's lines, from the daemon's summary: what the wipe deletes, and what it leaves. */
export function clearCopy(current: string, info: WipeInfo): { title: string; lines: string[]; no: string; yes: string } {
  const lines = ["This ends the room for this chat and deletes:"]
  lines.push("  • the chat with the team")
  lines.push("  • the tasks and the chief's plan")
  if (current === "ultracode") lines.push("  • the team context")
  lines.push(`  • the shelf: ${info.shelf_items} ${info.shelf_items === 1 ? "item" : "items"} (plan, notes, results)`)
  if (current === "ultracode") {
    lines.push("  • its worktrees and the ultra/<id>/* branches")
    for (const w of info.worktrees) lines.push(`      ${w.lane}  ${w.branch}  +${w.adds} −${w.dels}  (${w.files} ${w.files === 1 ? "file" : "files"})`)
  }
  lines.push("This cannot be undone.")
  lines.push("")
  lines.push("Work already landed is not touched. Your coding chat, your branches and your saved minions and models stay.")
  lines.push("Afterwards you pick a preset again; the same one is fine.")
  return { title: "Clear this /ultra room?", lines, no: "No, keep it", yes: "Yes, clear" }
}

/** The `/clear` confirm as an overlay spec. */
export function clearSpec(current: string, info: WipeInfo): OverlaySpec {
  const copy = clearCopy(current, info)
  return { title: copy.title, lines: copy.lines.map((text): OverlayLine => ({ text, tone: text === "This cannot be undone." ? "warn" : "dim" })), no: copy.no, yes: copy.yes }
}

/** The splash line while a clear runs. */
export function wipeSplash(cards: UltraCard[], current: string): string {
  return `Clearing ${cardName(cards, current)}…`
}

/** The failure line. The user stays on the current preset. */
export function wipeFailure(cards: UltraCard[], current: string, reason: string): string {
  return `Could not wipe ${cardName(cards, current)}: ${reason}. Nothing was cleared.`
}

export const LEGACY_SPLASH = ["Moving your secure room into Ultra · Security…", "Your shelf, findings and lane history come with it."]
export const LEGACY_STOP = [
  "An older secure room for this chat is still running from before the",
  "update. Koma needs to stop it to move it into Ultra · Security.",
  "Lanes that are working will stop; the shelf and history are kept.",
]
export const LEGACY_STOP_KEYS = "Enter = No · y = Yes · Esc = No"

/** `/clear` waiting for the daemon's summary: Esc backs out of it, so a lost link cannot trap the user. Once the confirm or the wipe itself is up, Esc is not this. */
export const escBacksOut = (stage: "ask" | "confirm" | "wiping" | undefined): boolean => stage === "ask"

/** What the shelf screens hold right after a wipe: a room picked again must not show the old room's notes on its first `/shelf`. */
export const EMPTY_SHELF = { browse: null, notes: null, item: null } as const
