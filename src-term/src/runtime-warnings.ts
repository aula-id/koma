import { useEffect } from "react"

/**
 * Runtime warnings (MaxListenersExceededWarning, deprecations) are written to stderr by default,
 * straight over the TUI. This module takes `process.emitWarning` over: nothing reaches stderr,
 * each distinct warning is kept in a bounded list with a count, and subscribers hear about the
 * first occurrence of each one so the screen can show it as a toast. Real errors and crash
 * output do not go through emitWarning and are untouched.
 */

export type RuntimeWarning = { type: string; message: string; where: string; count: number }

export const MAX_WARNINGS = 50

const list: RuntimeWarning[] = []
const index = new Map<string, RuntimeWarning>()
const subscribers = new Set<(warning: RuntimeWarning, first: boolean) => void>()
let original: typeof process.emitWarning | null = null

/** What was recorded, oldest first. */
export function runtimeWarnings(): readonly RuntimeWarning[] {
  return list
}

/** Hears every warning; `first` is true only the first time a type+message pair is seen. */
export function subscribeWarnings(fn: (warning: RuntimeWarning, first: boolean) => void): () => void {
  subscribers.add(fn)
  return () => { subscribers.delete(fn) }
}

/** The one-line toast text for a warning. */
export function warningText(warning: RuntimeWarning): string {
  const message = warning.message.replace(/\s+/g, " ").trim()
  const short = message.length > 120 ? `${message.slice(0, 119)}…` : message
  return `Runtime warning: ${short}`
}

/** Records one warning. Repeats only bump the count. */
export function recordWarning(type: string, message: string, where = ""): RuntimeWarning {
  const key = `${type}\n${message}`
  const seen = index.get(key)
  if (seen) {
    seen.count++
    for (const fn of [...subscribers]) fn(seen, false)
    return seen
  }
  const entry: RuntimeWarning = { type, message, where, count: 1 }
  list.push(entry)
  index.set(key, entry)
  while (list.length > MAX_WARNINGS) {
    const gone = list.shift()!
    index.delete(`${gone.type}\n${gone.message}`)
  }
  for (const fn of [...subscribers]) fn(entry, true)
  return entry
}

function firstStackLine(stack: string | undefined): string {
  return (stack ?? "").split("\n").map((line) => line.trim()).find((line) => line.startsWith("at ")) ?? ""
}

/** Takes `process.emitWarning` over. Safe to call twice. Returns the undo (for tests). */
export function installRuntimeWarnings(target: { emitWarning: typeof process.emitWarning } = process): () => void {
  if (original) return () => {}
  const before = target.emitWarning
  original = before
  target.emitWarning = ((warning: string | Error, typeOrOptions?: unknown, ..._rest: unknown[]) => {
    try {
      const options = typeOrOptions && typeof typeOrOptions === "object" ? (typeOrOptions as { type?: string }) : null
      const type = typeof warning !== "string" && warning?.name ? warning.name : options?.type ?? (typeof typeOrOptions === "string" ? typeOrOptions : "Warning")
      const message = typeof warning === "string" ? warning : String(warning?.message ?? warning)
      const where = firstStackLine(typeof warning === "string" ? new Error().stack?.split("\n").slice(2).join("\n") : warning?.stack)
      recordWarning(type, message, where)
    } catch {
      // A warning is never worth a crash.
    }
  }) as typeof process.emitWarning
  return () => {
    target.emitWarning = before
    original = null
  }
}

/** Calls `onWarning` with the toast text for each warning the first time it is seen. */
export function useWarningToasts(onWarning: (text: string) => void): void {
  useEffect(() => subscribeWarnings((warning, first) => { if (first) onWarning(warningText(warning)) }), [onWarning])
}

/** Test seam: forget everything recorded. */
export function resetRuntimeWarnings(): void {
  list.length = 0
  index.clear()
  subscribers.clear()
}
