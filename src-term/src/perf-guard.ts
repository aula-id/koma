type Perf = { measure?: unknown; mark?: unknown }

/**
 * React's dev reconciler feature-tests `performance.measure` at module evaluation and then
 * records a measure with a props diff on every re-render. Bun keeps each entry natively,
 * outside the JS heap, so memory grows without bound. The launcher selects the production
 * build; this covers every other way the client starts. Returns whether it changed anything.
 */
export function installPerfGuard(
  env: Record<string, string | undefined> = process.env,
  perf: Perf = performance,
): boolean {
  if (env.KOMA_TERM_PROFILE === "1") return false
  perf.measure = undefined
  perf.mark = () => undefined
  return true
}

/** Drop any user-timing entries something still recorded. */
export function clearPerfEntries(perf: Partial<Pick<Performance, "clearMeasures" | "clearMarks">> = performance): void {
  try { perf.clearMeasures?.() } catch {}
  try { perf.clearMarks?.() } catch {}
}
