import { mkdirSync, readFileSync, writeFileSync } from "node:fs"
import { dirname, join } from "node:path"
import { useSyncExternalStore } from "react"
import { dataDir } from "./paths.ts"

/**
 * The tips line under the Koma row: off by default, switched by `/tips` in the coding chat and in /ultra.
 * One word in `<data>/tips` ("on" or "off"), like the room's saved screen, so every session and every
 * restart sees the same choice. A missing or unreadable file reads as off.
 */

export const tipsFile = (): string => join(dataDir(), "tips")

const listeners = new Set<() => void>()
let cached: { file: string; on: boolean } | null = null

/** Whether the tips line is shown. Read from the file once per file; `setTips` keeps it current. */
export function tipsOn(): boolean {
  const file = tipsFile()
  if (cached && cached.file === file) return cached.on
  let on = false
  try {
    on = readFileSync(file, "utf8").trim() === "on"
  } catch {
    on = false
  }
  cached = { file, on }
  return on
}

/** Save the choice and tell every view. A write that fails still holds for this run. */
export function setTips(on: boolean): void {
  const file = tipsFile()
  cached = { file, on }
  try {
    mkdirSync(dirname(file), { recursive: true })
    writeFileSync(file, `${on ? "on" : "off"}\n`)
  } catch {
    // The choice just is not remembered after a restart.
  }
  for (const listener of listeners) listener()
}

/** Flip the choice. Returns the new one. */
export function toggleTips(): boolean {
  const next = !tipsOn()
  setTips(next)
  return next
}

/** Forget what was read, so the next read goes to the file again. Tests use it. */
export function forgetTips(): void {
  cached = null
  for (const listener of listeners) listener()
}

const subscribe = (listener: () => void) => {
  listeners.add(listener)
  return () => { listeners.delete(listener) }
}

/** The current choice, redrawing the view when `/tips` changes it. */
export const useTips = (): boolean => useSyncExternalStore(subscribe, tipsOn)

/** What `/tips` tells the user. */
export const tipsNotice = (on: boolean): string => (on ? "Tips on" : "Tips off")

/** True for the line `/tips` (nothing after it). */
export const isTipsCommand = (text: string): boolean => text.trim().toLowerCase() === "/tips"
