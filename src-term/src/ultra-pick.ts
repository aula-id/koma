import type { UltraCard } from "./protocol.ts"
import type { WipeInfo } from "./room-link.ts"

/** The cards the picker shows when the daemon sent none (an older or ungated daemon): the three ids, casual first. */
export const FALLBACK_CARDS: UltraCard[] = [
  { id: "casual", display: "Casual", summary: "A small team that works in your folder.", lineup_short: "", user_added: 0, requires_git: false, default: true, available: true },
  { id: "ultracode", display: "Ultracode", summary: "A coding swarm on isolated branches.", lineup_short: "", user_added: 0, requires_git: true, default: false, available: false, blocked_reason: "Ultracode is not ready yet." },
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

/** What Enter on `id` means while the room is on `current`. */
export function switchTarget(cards: UltraCard[], current: string, id: string): { same: true; text: string } | { same: false } {
  return id === current ? { same: true, text: `Already on ${cardName(cards, current)}.` } : { same: false }
}

/** The wipe confirm's lines, from the daemon's summary (design 3.4). */
export function wipeCopy(cards: UltraCard[], current: string, next: string, info: WipeInfo): { title: string; lines: string[]; no: string; yes: string } {
  const from = cardName(cards, current)
  const title = `Switch to ${cardName(cards, next)}?`
  const no = `No, keep ${from}`
  const yes = "Yes, wipe and switch"
  if (info.empty) return { title, lines: [`The ${from} room for this chat is empty; nothing is lost.`], no, yes }
  const lines = [`This ends the ${from} room for this chat and deletes its progress:`]
  lines.push(`  • the shelf: ${info.shelf_items} ${info.shelf_items === 1 ? "item" : "items"} (plan, notes, results)`)
  lines.push(`  • ${info.lanes} lane ${info.lanes === 1 ? "conversation" : "conversations"} and the chief's plan`)
  if (info.worktrees.length) {
    lines.push(`  • ${info.worktrees.length} ${info.worktrees.length === 1 ? "worktree" : "worktrees"} with changes not landed:`)
    for (const w of info.worktrees) lines.push(`      ${w.lane}  ${w.branch}  +${w.adds} −${w.dels}  (${w.files} ${w.files === 1 ? "file" : "files"})`)
  }
  lines.push("This cannot be undone.")
  lines.push("")
  lines.push("Kept: your coding chat, your branch, and your saved minions and models.")
  return { title, lines, no, yes }
}

/** The splash line while a wipe runs. */
export function wipeSplash(cards: UltraCard[], current: string, next: string): string {
  return `Wiping ${cardName(cards, current)}… opening ${cardName(cards, next)}`
}

/** The failure line. The user stays on the current preset. */
export function wipeFailure(cards: UltraCard[], current: string, reason: string): string {
  return `Could not wipe ${cardName(cards, current)}: ${reason}. Nothing was switched.`
}

export const LEGACY_SPLASH = ["Moving your secure room into Ultra · Security…", "Your shelf, findings and lane history come with it."]
export const LEGACY_STOP = [
  "An older secure room for this chat is still running from before the",
  "update. Koma needs to stop it to move it into Ultra · Security.",
  "Lanes that are working will stop; the shelf and history are kept.",
]
export const LEGACY_STOP_KEYS = "Enter = No · y = Yes · Esc = No"
