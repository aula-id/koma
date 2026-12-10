import { mkdirSync, readFileSync, writeFileSync } from "node:fs"
import { dirname, join } from "node:path"
import { dataDir } from "./paths.ts"
import { SCREENS, type Screen } from "./room-turns.ts"

/** Under this many columns a split stacks its two panes; wider, they sit side by side. */
export const STACK_AT = 80
/** A stacked pane needs this many rows to be worth showing; with less, the room falls back to one view. */
export const MIN_PANE_ROWS = 6

/** What a room shows until the user chooses: only you and the chief. */
export const DEFAULT_SCREEN: Screen = "user"

const FILE = "room-screen"

/** The screen file of a preset. The security room keeps today's one file; the others each get `<data>/ultra/presets/<preset>/screen`. */
export function screenFile(preset?: string): string {
  if (!preset || preset === "security" || !/^[a-z0-9][a-z0-9-]*$/.test(preset)) return join(dataDir(), FILE)
  return join(dataDir(), "ultra", "presets", preset, "screen")
}

export function isScreen(word: string): word is Screen {
  return (SCREENS as string[]).includes(word)
}

/** The view the user chose last, kept for every room. The first time it is `user`: the chief only. */
export function savedScreen(preset?: string): Screen {
  try {
    const word = readFileSync(screenFile(preset), "utf8").trim()
    return isScreen(word) ? word : DEFAULT_SCREEN
  } catch {
    return DEFAULT_SCREEN
  }
}

export function saveScreen(screen: Screen, preset?: string): void {
  try {
    const file = screenFile(preset)
    mkdirSync(dirname(file), { recursive: true })
    writeFileSync(file, `${screen}\n`)
  } catch {
    // The choice just is not remembered.
  }
}

/** How a split lays out its two panes, or why it cannot. */
export type Layout = { kind: "side" } | { kind: "stack" } | { kind: "single" }

export function splitLayout(width: number, height: number): Layout {
  if (width > STACK_AT) return { kind: "side" }
  return height >= MIN_PANE_ROWS * 2 + 4 ? { kind: "stack" } : { kind: "single" }
}
