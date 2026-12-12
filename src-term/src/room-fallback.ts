import type { FallbackLane } from "./room-link.ts"
import type { OverlaySpec } from "./room-overlay.ts"

/** Why a lane's model cannot be used, in the words the prompt shows. */
export function reasonWords(reason: string): string {
  switch (reason) {
    case "provider_removed": return "provider removed"
    case "model_removed": return "model no longer on its provider"
    case "no_key": return "no API key"
    case "not_signed_in": return "not signed in"
    case "key_rejected": return "key or model rejected by the provider"
    default: return "unavailable"
  }
}

/** `Reviewer · work   was Opus 4.7 (no API key)  ->  koma/apple`. */
export function fallbackLine(lane: FallbackLane): string {
  return `${lane.display || lane.avatar} · ${lane.lane}   was ${lane.was} (${reasonWords(lane.reason)})  ->  ${lane.now}`
}

/**
 * The prompt for lanes that cannot use their model. The safe answer is the default: Enter (and No)
 * picks another model, Esc asks later and sends nothing, and only an explicit `y` keeps the free model.
 */
export function fallbackSpec(lanes: FallbackLane[]): OverlaySpec {
  const n = lanes.length
  return {
    title: n === 1 ? "1 lane is waiting for your choice" : `${n} lanes are waiting for your choice`,
    lines: [
      ...lanes.map((lane) => ({ text: fallbackLine(lane) })),
      { text: " " },
      { text: "These lanes are held. Nothing is sent anywhere until you choose.", tone: "dim" },
      { text: "The free model (koma/apple) runs on koma's free gateway, so what the lane reads and writes in this room would be sent there.", tone: "warn" },
    ],
    no: "Pick another model",
    yes: "Keep free model",
    keys: "Enter = pick another · y or Tab, then Enter = keep the free model · Esc = ask later",
  }
}

/** The dim status chip while lanes wait. */
export function fallbackChip(lanes: FallbackLane[]): string {
  if (lanes.length === 0) return ""
  return lanes.length === 1 ? "1 lane waiting for your choice" : `${lanes.length} lanes waiting for your choice`
}

/** What the picker walks through: each affected lane once, in the order the daemon listed them. */
export type GuidedLane = { avatar: string; display: string; lane: string; was: string }
export function guidedLanes(lanes: FallbackLane[]): GuidedLane[] {
  return lanes.map(({ avatar, display, lane, was }) => ({ avatar, display, lane, was }))
}

/** The picker's header for one step of the walk. */
export function guidedTitle(lanes: GuidedLane[], at: number): string {
  const lane = lanes[at]
  if (!lane) return "model"
  return `model · lane ${at + 1} of ${lanes.length} · ${lane.display || lane.avatar} · ${lane.lane} (was ${lane.was})`
}

/** The line shown once the walk ends. */
export function guidedSummary(answered: number, skipped: number): string {
  const parts = [`${answered} lane${answered === 1 ? "" : "s"} answered`]
  if (skipped > 0) parts.push(`${skipped} skipped, still waiting`)
  return parts.join(", ")
}
