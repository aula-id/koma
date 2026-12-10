import { gcAndSweep } from "bun:jsc"
import { useEffect, useMemo, useRef, useState, useSyncExternalStore } from "react"
import { memoryFootprint } from "./footprint.ts"
import { clearPerfEntries } from "./perf-guard.ts"

const MIB = 1024 * 1024
export const PRESSURE_CHECK_MS = 5000
export const CLEANUP_INTERVAL_MS = 30_000
/** Quiet-turn collection with the "Cleanup…" label. A live turn only gets short unlabelled sweeps (`useLiveSweep`). */
export const IDLE_COLLECT_MS = 30_000
/**
 * Below this, a quiet collect only pauses. The idle client is already small.
 * The client targets under 100 MB: about 47 MB of runtime and renderer, the
 * highlighter worker, and about 12 MB of mounted transcript at the tail.
 */
export const IDLE_COLLECT_FLOOR = 64 * MIB
/**
 * A quiet or turn-end sweep shows "Cleanup…" only at or above this footprint. Below it the
 * client is in its normal 90-100 MB steady state and the 12-25 ms sweep runs unlabelled,
 * so the label does not flash after every turn. Must stay above `LIVE_SWEEP_FLOOR`.
 */
export const CLEANUP_LABEL_FLOOR = 128 * MIB
/** After a view recycle, wait this long before asking for another. Kept for the launcher gap. */
export const RECYCLE_GAP_MS = 10 * 60 * 1000
/** Shortest time "Cleanup…" stays on the status line, so a fast sweep is still readable. */
export const CLEANUP_MIN_MS = 500
/** Wait before a blocking sweep so the "Cleanup…" label paints first. */
export const CLEANUP_PAINT_MS = 60
/** During a live turn, a non-blocking collection hint at most this often. */
export const LIVE_COLLECT_MS = 10_000
/**
 * A live turn over this footprint gets a short unlabelled sweep (`liveSweep`).
 * A streamed reply leaves 15-30 MB of garbage and freed-but-dirty pages between hints.
 * Measured at 8 MB of history (production build): streaming read 107-124 MB with hints
 * only, and 92-102 MB (median about 97) with a sweep every 2 s. One sweep blocks 10-20 ms.
 */
export const LIVE_SWEEP_FLOOR = 85 * MIB
/**
 * Shortest gap between live sweeps. A slow sweep (a large heap) stretches the gap so
 * sweeping stays under about 1/`LIVE_SWEEP_SHARE` of the turn, up to `LIVE_SWEEP_MAX_MS`.
 * Footprint right after a sweep lags the pages it gave back, so the gap follows cost, not yield.
 */
export const LIVE_SWEEP_MS = 2000
export const LIVE_SWEEP_MAX_MS = 30_000
export const LIVE_SWEEP_SHARE = 60
/** A full sweep runs this long after a turn ends, once the last paint has settled. */
export const TURN_END_SWEEP_MS = 1500
/** How often the collector looks at the turn and RSS. */
export const COLLECT_TICK_MS = 1000
/**
 * Forced GC stops after this many cleanups in a row free less than `GC_USEFUL_BYTES`.
 * Small against a client under 100 MB, so a sweep that frees a real share can count.
 */
export const GC_USEFUL_BYTES = 8 * MIB
export const GC_MISSES = 2
/** A valve that gave up on GC tries again once RSS has grown this much since. */
export const GC_REARM_BYTES = 32 * MIB

export type PressureLimits = { high: number; low: number; warn: number }

export type Pressure = {
  /** The history window is shrunk (half rows, half bytes) until RSS falls below `low`. */
  reduced: boolean
  cleanups: number
  lastAt: number
  gcUseful: boolean
  /** RSS lags behind freed pages, so one weak GC is not enough to give up. */
  gcMisses: number
  /** GC stopped helping; tell the reader why history is shorter. */
  hint: boolean
  warned: boolean
  /** RSS when GC was given up; `GC_REARM_BYTES` above it turns GC back on. */
  stuckRss: number
}

export const CALM: Pressure = { reduced: false, cleanups: 0, lastAt: 0, gcUseful: true, gcMisses: 0, hint: false, warned: false, stuckRss: 0 }

/**
 * `KOMA_TERM_MEM="high,low,warn"` in MiB. Missing or invalid parts keep their defaults:
 * shrink above 160, restore below 120, warn above 512.
 */
export function pressureLimits(raw = process.env.KOMA_TERM_MEM): PressureLimits {
  const [high, low, warn] = (raw ?? "").split(",").map((part) => {
    const n = Number(part.trim())
    return part.trim() !== "" && Number.isFinite(n) && n > 0 ? n * MIB : null
  })
  const limits = { high: high ?? 160 * MIB, low: low ?? 120 * MIB, warn: warn ?? 512 * MIB }
  if (limits.low > limits.high) limits.low = limits.high
  return limits
}

/** One RSS reading. A cleanup happened when `cleanups` grew. `forced` is the diagnostic signal. */
export function pressureTick(state: Pressure, rss: number, now: number, limits: PressureLimits, forced = false): Pressure {
  let next = state
  if (rss >= limits.warn && !next.warned) next = { ...next, warned: true }
  if (next.warned && rss < limits.low) next = { ...next, warned: false }
  if (next.reduced && !forced && rss < limits.low) next = { ...next, reduced: false }
  // Freed pages often stay in RSS, so two weak sweeps can be a false verdict. Growth re-arms GC.
  if (!next.gcUseful && rss >= next.stuckRss + GC_REARM_BYTES) next = { ...next, gcUseful: true, gcMisses: 0, hint: false }
  if ((forced || rss > limits.high) && now - next.lastAt >= CLEANUP_INTERVAL_MS) {
    next = { ...next, reduced: true, lastAt: now, cleanups: next.cleanups + 1 }
  }
  return next
}

export function afterGc(state: Pressure, before: number, after: number): Pressure {
  if (before - after >= GC_USEFUL_BYTES) return state.gcMisses ? { ...state, gcMisses: 0 } : state
  const gcMisses = state.gcMisses + 1
  if (gcMisses < GC_MISSES) return { ...state, gcMisses }
  return { ...state, gcMisses, gcUseful: false, hint: true, stuckRss: after }
}

export function pressureNotice(state: Pressure): string | null {
  if (state.warned) return "Memory is high. History window reduced."
  if (state.hint && state.reduced) return "Memory high; reduced history window."
  return null
}

/**
 * Whether a quiet tick may run the full sweep. A live turn never does.
 * The timer can fire a little early; a quarter of the interval is slack, capped at one second.
 */
export function idleCollectDue(lastAt: number, now: number, idle: boolean, interval = IDLE_COLLECT_MS): boolean {
  if (!idle) return false
  const slack = Math.min(1000, Math.floor(interval / 4))
  return now - lastAt >= interval - slack
}

export type IdleCollect = {
  lastAt: number
  misses: number
  paused: boolean
  lastRss: number
  /** Last non-blocking hint during a live turn. */
  lightAt: number
  /** A turn ran since the last turn-end sweep. */
  liveSeen: boolean
  /** When the turn went quiet; 0 while it is live. */
  quietSince: number
}

export const IDLE_COLLECT: IdleCollect = { lastAt: 0, misses: 0, paused: false, lastRss: 0, lightAt: 0, liveSeen: false, quietSince: 0 }

/** `light` is a non-blocking hint; `full` blocks the UI thread and shows "Cleanup…". */
export type CollectAction = "none" | "light" | "full"

/**
 * One collector tick.
 * - Live turn: a non-blocking hint every `LIVE_COLLECT_MS`, so garbage does not pile up
 *   through a long turn without stalling the stream. `useLiveSweep` adds short sweeps
 *   on top when the live client is over `LIVE_SWEEP_FLOOR`.
 * - Turn end: one full sweep `TURN_END_SWEEP_MS` after the turn goes quiet.
 * - Quiet: the interval sweep from `idleCollectStep`.
 * A process under `IDLE_COLLECT_FLOOR` never collects.
 */
export function collectStep(state: IdleCollect, now: number, idle: boolean, rss: number, interval = IDLE_COLLECT_MS): { state: IdleCollect; action: CollectAction } {
  if (!idle) {
    const live = state.liveSeen && state.quietSince === 0 ? state : { ...state, liveSeen: true, quietSince: 0 }
    if (rss < IDLE_COLLECT_FLOOR || now - live.lightAt < LIVE_COLLECT_MS) return { state: live, action: "none" }
    return { state: { ...live, lightAt: now }, action: "light" }
  }
  let current = state
  if (current.liveSeen) {
    if (current.quietSince === 0) current = { ...current, quietSince: now }
    if (now - current.quietSince < TURN_END_SWEEP_MS) return { state: current, action: "none" }
    current = { ...current, liveSeen: false, quietSince: 0 }
    // The turn made fresh garbage, so a paused sweep gets another try.
    if (rss >= IDLE_COLLECT_FLOOR) return { state: { ...current, lastAt: now, lastRss: rss, paused: false, misses: 0 }, action: "full" }
  }
  const step = idleCollectStep(current, now, true, rss, interval)
  return { state: step.state, action: step.collect ? "full" : "none" }
}

/**
 * One quiet tick. A live turn, a small process, and a paused sweep do not collect.
 * A paused sweep resumes after RSS climbs by `GC_USEFUL_BYTES`.
 */
export function idleCollectStep(state: IdleCollect, now: number, idle: boolean, rss: number, interval = IDLE_COLLECT_MS): { state: IdleCollect; collect: boolean } {
  if (!idle || rss < IDLE_COLLECT_FLOOR) return { state, collect: false }
  let current = state
  if (current.paused) {
    if (rss < current.lastRss + GC_USEFUL_BYTES) return { state: current, collect: false }
    current = { ...current, paused: false, misses: 0 }
  }
  if (!idleCollectDue(current.lastAt, now, true, interval)) return { state: current, collect: false }
  return { state: { ...current, lastAt: now, lastRss: rss }, collect: true }
}

/** Two weak sweeps pause collection until RSS climbs. A useful sweep clears the misses. */
export function idleCollectResult(state: IdleCollect, before: number, after: number): IdleCollect {
  if (before - after >= GC_USEFUL_BYTES) return state.misses ? { ...state, misses: 0, lastRss: after } : { ...state, lastRss: after }
  const misses = state.misses + 1
  if (misses < GC_MISSES) return { ...state, misses, lastRss: after }
  return { ...state, misses, paused: true, lastRss: after }
}

/**
 * A fresh launch may recycle. A process spawned to replace a hot view waits out the gap.
 */
export function recycleArmed(now: number, recycledAt = Number(process.env.KOMA_RECYCLED_AT)): boolean {
  if (!Number.isFinite(recycledAt) || recycledAt <= 0) return true
  return now - recycledAt >= RECYCLE_GAP_MS
}

/**
 * Recycle used to exit the view and let the launcher respawn it. That kill/reappear
 * flicker is disabled: keep the process, shrink the window, and sweep in place.
 * The launcher still accepts exit 76 if something else asks for a recycle.
 */
export function viewRecycleDue(_state: Pressure, _rss: number, _high: number, _idle: boolean, _armed: boolean): boolean {
  return false
}

let cleaning = 0
const cleaningListeners = new Set<() => void>()

function setCleaning(delta: number) {
  cleaning = Math.max(0, cleaning + delta)
  for (const listener of cleaningListeners) listener()
}

/** True while a blocking sweep is pending or running. */
export function cleaningNow(): boolean {
  return cleaning > 0
}

/** The status line reads this to show "Cleanup…". */
export function useCleaning(): boolean {
  return useSyncExternalStore(
    (listener) => { cleaningListeners.add(listener); return () => { cleaningListeners.delete(listener) } },
    cleaningNow,
  )
}

/** Full collection, then hand freed heap pages back so RSS can actually fall. */
export function fullSweep(): void {
  clearPerfEntries()
  gcAndSweep()
  Bun.gc(true)
  ;(Bun as { shrink?: () => void }).shrink?.()
}

/**
 * The live-turn sweep: one synchronous collection (no second `Bun.gc(true)` pass), then
 * hand freed pages back. About 10-20 ms with a 25-35 MB heap.
 */
export function liveSweep(): void {
  clearPerfEntries()
  gcAndSweep()
  ;(Bun as { shrink?: () => void }).shrink?.()
}

export type LiveSweep = {
  /** Last live sweep. */
  at: number
  /** Gap to the next one; grows when a sweep is slow. */
  gap: number
}

export const LIVE_SWEEP: LiveSweep = { at: 0, gap: LIVE_SWEEP_MS }

/** Whether a tick sweeps: only a live turn over `LIVE_SWEEP_FLOOR`, at most once per `gap`. */
export function liveSweepDue(state: LiveSweep, now: number, live: boolean, rss: number): boolean {
  return live && rss >= LIVE_SWEEP_FLOOR && now - state.at >= state.gap
}

/** The next live sweep waits `LIVE_SWEEP_SHARE` times as long as this one took, within bounds. */
export function liveSweepResult(state: LiveSweep, now: number, tookMs: number): LiveSweep {
  const gap = Math.min(LIVE_SWEEP_MAX_MS, Math.max(LIVE_SWEEP_MS, Math.round(tookMs * LIVE_SWEEP_SHARE)))
  return { at: now, gap }
}

/**
 * Short unlabelled sweeps while a turn streams and the client is over `LIVE_SWEEP_FLOOR`.
 * `useIdleCollect` keeps the hints, the turn-end sweep and the quiet sweeps.
 */
export function useLiveSweep(
  live: () => boolean,
  readRss: () => number = () => memoryFootprint(),
  tickMs = COLLECT_TICK_MS,
  sweep: () => void = liveSweep,
): void {
  const liveRef = useRef(live)
  const readRef = useRef(readRss)
  const sweepRef = useRef(sweep)
  liveRef.current = live
  readRef.current = readRss
  sweepRef.current = sweep
  useEffect(() => {
    let state = LIVE_SWEEP
    const timer = setInterval(() => {
      if (cleaningNow() || !liveRef.current()) return
      const now = Date.now()
      if (!liveSweepDue(state, now, true, readRef.current())) return
      const started = performance.now()
      try {
        sweepRef.current()
      } catch {
        // A failed sweep frees nothing; the stream keeps going.
      }
      state = liveSweepResult(state, now, performance.now() - started)
    }, tickMs)
    return () => clearInterval(timer)
  }, [tickMs])
}

/**
 * Shortest gap between collections while the reader scrolls or pages. A fast fling allocates
 * faster than JavaScriptCore collects on its own (heapUsed 22 -> 68 MB in 6 s, then one
 * collection back to 21 MB, footprint 160-171 MB); a 6 ms average, 15 ms worst collection every
 * 500 ms keeps the fling at 94-109 MB (was 145) and the lifetime peak at 110-143 MB (was 164).
 * The sweeps that also shrink keep the `LIVE_SWEEP_MS` gap.
 */
export const SCROLL_COLLECT_MS = 500
/** While the footprint is below `LIVE_SWEEP_FLOOR`, how long to wait before reading it again. */
export const SCROLL_CHECK_MS = 250
/** A collection may take about 1/`SCROLL_SHARE` of the main thread (5%). */
export const SCROLL_SHARE = 20

/** Collection without the page hand-back: cheap enough to run twice a second while scrolling. */
export function collectOnly(): void {
  clearPerfEntries()
  gcAndSweep()
}

export type ScrollSweep = {
  /** Last collection (any kind). */
  at: number
  /** Last sweep that also shrank. */
  sweptAt: number
  /** Gap to the next collection; grows when one is slow. */
  gap: number
  /** The footprint is not read before this time (it was below the floor). */
  checkAt: number
}

export const SCROLL_SWEEP: ScrollSweep = { at: -Infinity, sweptAt: -Infinity, gap: SCROLL_COLLECT_MS, checkAt: -Infinity }

/**
 * One scroll event. Nothing inside the current gap; the footprint is read only when a collection
 * could run, and below `LIVE_SWEEP_FLOOR` it is read again after `SCROLL_CHECK_MS`. A sweep (with
 * shrink) when `LIVE_SWEEP_MS` has passed since the last one, else a collection only. The caller
 * runs the action and reports it with `scrollSweepResult`.
 */
export function scrollSweepStep(
  state: ScrollSweep,
  now: number,
  readRss: () => number,
): { state: ScrollSweep; action: "none" | "collect" | "sweep" } {
  if (now - state.at < state.gap || now < state.checkAt) return { state, action: "none" }
  if (readRss() < LIVE_SWEEP_FLOOR) return { state: { ...state, checkAt: now + SCROLL_CHECK_MS }, action: "none" }
  return { state, action: now - state.sweptAt >= LIVE_SWEEP_MS ? "sweep" : "collect" }
}

/** The next collection waits `SCROLL_SHARE` times as long as this one took, within bounds. */
export function scrollSweepResult(state: ScrollSweep, now: number, tookMs: number, swept: boolean): ScrollSweep {
  const gap = Math.min(LIVE_SWEEP_MAX_MS, Math.max(SCROLL_COLLECT_MS, Math.round(tookMs * SCROLL_SHARE)))
  return { at: now, sweptAt: swept ? now : state.sweptAt, gap, checkAt: -Infinity }
}

/**
 * Returns a stable `note()` to call on every scroll event and page landing. It collects (and now
 * and then sweeps) while the footprint is over `LIVE_SWEEP_FLOOR`, in idle sessions too, and shows
 * no label. It does nothing while a labelled cleanup is pending and never throws.
 */
export function useScrollSweep(
  readRss: () => number = () => memoryFootprint(),
  collect: () => void = collectOnly,
  sweep: () => void = liveSweep,
): () => void {
  const fns = useRef({ readRss, collect, sweep })
  fns.current = { readRss, collect, sweep }
  const state = useRef(SCROLL_SWEEP)
  return useRef(() => {
    if (cleaningNow()) return
    try {
      const now = Date.now()
      const step = scrollSweepStep(state.current, now, fns.current.readRss)
      state.current = step.state
      if (step.action === "none") return
      const started = performance.now()
      try {
        if (step.action === "sweep") fns.current.sweep()
        else fns.current.collect()
      } finally {
        state.current = scrollSweepResult(state.current, now, performance.now() - started, step.action === "sweep")
      }
    } catch {
      // A failed collection frees nothing; scrolling keeps going.
    }
  }).current
}

/** Run a blocking sweep with no label; a throw from `work` is dropped like in `sweepVisibly`. */
export function sweepQuietly(work: () => void): void {
  try {
    work()
  } catch {
    // A failed sweep frees nothing.
  }
}

/** Labelled sweep at or above `CLEANUP_LABEL_FLOOR`, unlabelled below it. */
export function sweepFor(rss: number, work: () => void, paintMs = CLEANUP_PAINT_MS): void {
  if (rss >= CLEANUP_LABEL_FLOOR) sweepVisibly(work, paintMs)
  else sweepQuietly(work)
}

/**
 * Show "Cleanup…", let it paint, then run the blocking `work`.
 * The label stays at least `CLEANUP_MIN_MS`. A throw from `work` is dropped and the label still clears.
 */
export function sweepVisibly(work: () => void, paintMs = CLEANUP_PAINT_MS, minMs = CLEANUP_MIN_MS): void {
  const started = Date.now()
  setCleaning(1)
  setTimeout(() => {
    try {
      work()
    } catch {
      // A failed sweep frees nothing; it must not take the view down from a timer.
    } finally {
      setTimeout(() => setCleaning(-1), Math.max(0, minMs - (Date.now() - started)))
    }
  }, paintMs)
}

/**
 * Collect while the client runs. A live turn gets a non-blocking hint; a full sweep
 * waits for the turn to end or go quiet, and shows "Cleanup…" while it blocks.
 * This does not shrink the history window and does not change the RAM color.
 * Native widget and wasm pages stay; only memory the JS heap freed can return.
 */
export function useIdleCollect(
  idle: () => boolean,
  intervalMs = IDLE_COLLECT_MS,
  readRss: () => number = () => memoryFootprint(),
  tickMs = COLLECT_TICK_MS,
  paintMs = CLEANUP_PAINT_MS,
): void {
  const idleRef = useRef(idle)
  const readRef = useRef(readRss)
  idleRef.current = idle
  readRef.current = readRss
  const state = useRef(IDLE_COLLECT)
  useEffect(() => {
    let sweeping = false
    const timer = setInterval(() => {
      if (sweeping) return
      const rss = readRef.current()
      const step = collectStep(state.current, Date.now(), idleRef.current(), rss, intervalMs)
      state.current = step.state
      if (step.action === "light") {
        Bun.gc(false)
        return
      }
      if (step.action !== "full") return
      sweeping = true
      sweepFor(rss, () => {
        try {
          fullSweep()
          state.current = idleCollectResult(state.current, rss, readRef.current())
        } finally {
          sweeping = false
        }
      }, paintMs)
    }, tickMs)
    return () => clearInterval(timer)
  }, [intervalMs, tickMs, paintMs])
}

/** Footer color for this client's RSS. The high-memory warning wins over a short window. */
export function ramTone(state: Pressure): "dim" | "warn" | "error" {
  if (state.warned) return "error"
  if (state.reduced || state.hint) return "warn"
  return "dim"
}

/**
 * Shrink the history window under memory pressure and restore it once RSS drops.
 * State resets per session; GC usefulness and the high-memory warning carry over.
 * `onCleanup` runs before the shrink renders; `afterLayout` starts the sweep once it has
 * committed, and the sweep shows "Cleanup…" before it blocks.
 */
export function usePressureValve(
  sessionId: string,
  onCleanup: () => void,
  afterLayout: (run: () => void) => void,
): Pressure {
  const limits = useMemo(() => pressureLimits(), [])
  const [state, setState] = useState(CALM)
  const ref = useRef(state)
  const hooks = useRef({ onCleanup, afterLayout })
  hooks.current = { onCleanup, afterLayout }
  const gcFrom = useRef<number | null>(null)
  const session = useRef(sessionId)
  const update = (next: Pressure) => {
    if (next === ref.current) return
    ref.current = next
    setState(next)
  }

  useEffect(() => {
    if (session.current === sessionId) return
    session.current = sessionId
    const kept = ref.current
    update({ ...CALM, gcUseful: kept.gcUseful, gcMisses: kept.gcMisses, warned: kept.warned, stuckRss: kept.stuckRss })
  }, [sessionId])

  useEffect(() => {
    const check = (forced: boolean) => {
      const rss = memoryFootprint()
      const prev = ref.current
      const next = pressureTick(prev, rss, Date.now(), limits, forced)
      if (next.cleanups !== prev.cleanups) {
        hooks.current.onCleanup()
        if (next.gcUseful) gcFrom.current = rss
      }
      update(next)
    }
    const timer = setInterval(() => check(false), PRESSURE_CHECK_MS)
    // Windows has no SIGUSR2. The RSS timer still shrinks the window.
    if (process.platform === "win32") return () => clearInterval(timer)
    const signal = () => check(true)
    process.on("SIGUSR2", signal)
    return () => { clearInterval(timer); process.off("SIGUSR2", signal) }
  }, [limits])

  useEffect(() => {
    const before = gcFrom.current
    if (before == null) return
    gcFrom.current = null
    hooks.current.afterLayout(() => {
      sweepVisibly(() => {
        fullSweep()
        update(afterGc(ref.current, before, memoryFootprint()))
      })
    })
  }, [state.cleanups])

  return state
}
