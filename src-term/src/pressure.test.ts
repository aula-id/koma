import { describe, expect, test } from "bun:test"
import { act, createElement } from "react"
import { testRender } from "@opentui/react/test-utils"
import { CLEANUP_LABEL_FLOOR, CLEANUP_MIN_MS, cleaningNow, sweepFor, afterGc, CALM, CLEANUP_INTERVAL_MS, collectStep, GC_MISSES, GC_REARM_BYTES, GC_USEFUL_BYTES, LIVE_COLLECT_MS, LIVE_SWEEP, LIVE_SWEEP_FLOOR, LIVE_SWEEP_MAX_MS, LIVE_SWEEP_MS, LIVE_SWEEP_SHARE, liveSweepDue, liveSweepResult, TURN_END_SWEEP_MS, IDLE_COLLECT, IDLE_COLLECT_FLOOR, IDLE_COLLECT_MS, RECYCLE_GAP_MS, idleCollectDue, idleCollectResult, idleCollectStep, pressureLimits, pressureNotice, pressureTick, ramTone, recycleArmed, useLiveSweep, viewRecycleDue, SCROLL_CHECK_MS, SCROLL_COLLECT_MS, SCROLL_SWEEP, scrollSweepResult, scrollSweepStep } from "./pressure.ts"

const MIB = 1024 * 1024
const limits = { high: 160 * MIB, low: 120 * MIB, warn: 512 * MIB }

describe("pressure valve", () => {
  test("reads limits from KOMA_TERM_MEM and keeps defaults for bad parts", () => {
    expect(pressureLimits(undefined)).toEqual(limits)
    expect(pressureLimits("1000,600,3000")).toEqual({ high: 1000 * MIB, low: 600 * MIB, warn: 3000 * MIB })
    expect(pressureLimits("900,,x")).toEqual({ high: 900 * MIB, low: 120 * MIB, warn: 512 * MIB })
    expect(pressureLimits("100").low).toBe(100 * MIB)
  })

  test("defaults fit a client whose target is under 100 MB", () => {
    expect(IDLE_COLLECT_FLOOR).toBe(64 * MIB)
    expect(GC_REARM_BYTES).toBe(32 * MIB)
    expect(GC_USEFUL_BYTES).toBe(8 * MIB)
    // A sweep from just above the high mark down to the low mark counts as useful.
    expect(limits.high - limits.low).toBeGreaterThanOrEqual(GC_USEFUL_BYTES)
    // An idle client sits between the floor and the high mark, so it collects without shrinking.
    expect(IDLE_COLLECT_FLOOR).toBeLessThan(100 * MIB)
    expect(limits.low).toBeGreaterThan(100 * MIB)
  })

  test("shrinks above the high mark and restores only below the low mark", () => {
    const start = CLEANUP_INTERVAL_MS
    const hot = pressureTick(CALM, 170 * MIB, start, limits)
    expect(hot.reduced).toBe(true)
    expect(hot.cleanups).toBe(1)
    const between = pressureTick(hot, 140 * MIB, start + 5000, limits)
    expect(between).toBe(hot)
    const cool = pressureTick(between, 110 * MIB, start + 10_000, limits)
    expect(cool.reduced).toBe(false)
    expect(cool.cleanups).toBe(1)
  })

  test("cleans up at most once per interval, and the diagnostic signal ignores the high mark", () => {
    const first = pressureTick(CALM, 0, CLEANUP_INTERVAL_MS, limits, true)
    expect(first.cleanups).toBe(1)
    expect(pressureTick(first, 180 * MIB, CLEANUP_INTERVAL_MS + 1000, limits).cleanups).toBe(1)
    expect(pressureTick(first, 180 * MIB, 2 * CLEANUP_INTERVAL_MS, limits).cleanups).toBe(2)
  })

  test("stops forcing GC after two weak cleanups in a row, and then explains the short window", () => {
    const hot = pressureTick(CALM, 170 * MIB, CLEANUP_INTERVAL_MS, limits)
    expect(afterGc(hot, 170 * MIB, 170 * MIB - GC_USEFUL_BYTES)).toBe(hot)
    const once = afterGc(hot, 170 * MIB, 166 * MIB)
    expect(once.gcUseful).toBe(true)
    expect(pressureNotice(once)).toBeNull()
    expect(afterGc(once, 170 * MIB, 150 * MIB).gcMisses).toBe(0)
    const stuck = afterGc(once, 170 * MIB, 166 * MIB)
    expect(stuck.gcUseful).toBe(false)
    expect(pressureNotice(stuck)).toBe("Memory high; reduced history window.")
  })

  test("warns above the warning mark until RSS falls below the low mark", () => {
    const warned = pressureTick(CALM, 520 * MIB, CLEANUP_INTERVAL_MS, limits)
    expect(warned.warned).toBe(true)
    expect(pressureNotice(warned)).toBe("Memory is high. History window reduced.")
    expect(pressureTick(warned, 140 * MIB, 2 * CLEANUP_INTERVAL_MS, limits).warned).toBe(true)
    expect(pressureTick(warned, 110 * MIB, 2 * CLEANUP_INTERVAL_MS, limits).warned).toBe(false)
  })

  test("GC that gave up turns back on once RSS grows past the re-arm margin", () => {
    const hot = pressureTick(CALM, 170 * MIB, CLEANUP_INTERVAL_MS, limits)
    const stuck = afterGc(afterGc(hot, 170 * MIB, 166 * MIB), 170 * MIB, 166 * MIB)
    expect(stuck.gcUseful).toBe(false)
    expect(stuck.stuckRss).toBe(166 * MIB)
    expect(pressureTick(stuck, 166 * MIB + GC_REARM_BYTES - 1, CLEANUP_INTERVAL_MS + 1000, limits).gcUseful).toBe(false)
    const rearmed = pressureTick(stuck, 166 * MIB + GC_REARM_BYTES, CLEANUP_INTERVAL_MS + 1000, limits)
    expect(rearmed.gcUseful).toBe(true)
    expect(rearmed.gcMisses).toBe(0)
    expect(rearmed.hint).toBe(false)
  })

  test("a live turn hints on its interval, then the turn end gets one full sweep", () => {
    const hot = IDLE_COLLECT_FLOOR + GC_USEFUL_BYTES
    const t0 = LIVE_COLLECT_MS
    const first = collectStep(IDLE_COLLECT, t0, false, hot)
    expect(first.action).toBe("light")
    expect(collectStep(first.state, t0 + 1000, false, hot).action).toBe("none")
    const second = collectStep(first.state, t0 + LIVE_COLLECT_MS, false, hot)
    expect(second.action).toBe("light")
    expect(collectStep(IDLE_COLLECT, t0, false, IDLE_COLLECT_FLOOR - 1).action).toBe("none")
    const quiet = collectStep(second.state, t0 + LIVE_COLLECT_MS + 1, true, hot)
    expect(quiet.action).toBe("none")
    const end = collectStep(quiet.state, quiet.state.quietSince + TURN_END_SWEEP_MS, true, hot)
    expect(end.action).toBe("full")
    expect(end.state.liveSeen).toBe(false)
    expect(collectStep(end.state, end.state.lastAt + 1000, true, hot).action).toBe("none")
  })

  test("a live turn over the live floor sweeps on its gap; a quiet or small client does not", () => {
    expect(LIVE_SWEEP_FLOOR).toBeGreaterThan(IDLE_COLLECT_FLOOR)
    const hot = LIVE_SWEEP_FLOOR
    const t0 = LIVE_SWEEP_MS
    expect(liveSweepDue(LIVE_SWEEP, t0, true, hot)).toBe(true)
    expect(liveSweepDue(LIVE_SWEEP, t0, false, hot)).toBe(false)
    expect(liveSweepDue(LIVE_SWEEP, t0, true, LIVE_SWEEP_FLOOR - 1)).toBe(false)
    const swept = liveSweepResult(LIVE_SWEEP, t0, 15)
    expect(swept).toEqual({ at: t0, gap: LIVE_SWEEP_MS })
    expect(liveSweepDue(swept, t0 + LIVE_SWEEP_MS - 1, true, hot)).toBe(false)
    expect(liveSweepDue(swept, t0 + LIVE_SWEEP_MS, true, hot)).toBe(true)
  })

  test("a slow live sweep stretches the gap to keep sweeping a small share of the turn", () => {
    const slow = liveSweepResult(LIVE_SWEEP, 1000, 100)
    expect(slow.gap).toBe(100 * LIVE_SWEEP_SHARE)
    expect(liveSweepDue(slow, 1000 + LIVE_SWEEP_MS, true, LIVE_SWEEP_FLOOR)).toBe(false)
    expect(liveSweepDue(slow, 1000 + slow.gap, true, LIVE_SWEEP_FLOOR)).toBe(true)
    expect(liveSweepResult(slow, 2000, 10_000).gap).toBe(LIVE_SWEEP_MAX_MS)
    expect(liveSweepResult(slow, 2000, 5).gap).toBe(LIVE_SWEEP_MS)
  })

  test("a turn end retries a paused sweep", () => {
    const hot = IDLE_COLLECT_FLOOR + GC_USEFUL_BYTES
    const paused = { ...IDLE_COLLECT, paused: true, misses: GC_MISSES, lastRss: hot, liveSeen: true, quietSince: 1 }
    const end = collectStep(paused, 1 + TURN_END_SWEEP_MS, true, hot)
    expect(end.action).toBe("full")
    expect(end.state.paused).toBe(false)
  })

  test("a quiet turn collects on the interval, and a live turn never does", () => {
    expect(idleCollectDue(0, IDLE_COLLECT_MS, true)).toBe(true)
    expect(idleCollectDue(0, IDLE_COLLECT_MS / 2, true)).toBe(false)
    expect(idleCollectDue(0, IDLE_COLLECT_MS, false)).toBe(false)
    expect(idleCollectDue(1_000, 1_000 + IDLE_COLLECT_MS, false)).toBe(false)
  })

  test("a quiet collect skips a live turn and a small process, then pauses after two weak sweeps", () => {
    const hot = IDLE_COLLECT_FLOOR + GC_USEFUL_BYTES
    expect(idleCollectStep(IDLE_COLLECT, IDLE_COLLECT_MS, false, hot).collect).toBe(false)
    expect(idleCollectStep(IDLE_COLLECT, IDLE_COLLECT_MS, true, IDLE_COLLECT_FLOOR - 1).collect).toBe(false)
    const due = idleCollectStep(IDLE_COLLECT, IDLE_COLLECT_MS, true, hot)
    expect(due.collect).toBe(true)
    const once = idleCollectResult(due.state, hot, hot)
    expect(once.paused).toBe(false)
    expect(once.misses).toBe(1)
    const paused = idleCollectResult(once, hot, hot)
    expect(paused.misses).toBe(GC_MISSES)
    expect(paused.paused).toBe(true)
    expect(idleCollectStep(paused, IDLE_COLLECT_MS * 4, true, hot).collect).toBe(false)
    const climbed = idleCollectStep(paused, IDLE_COLLECT_MS * 4, true, paused.lastRss + GC_USEFUL_BYTES)
    expect(climbed.collect).toBe(true)
    expect(idleCollectResult(due.state, hot, hot - GC_USEFUL_BYTES).misses).toBe(0)
  })

  test("view recycle is disabled; the launcher gap helper still arms after the wait", () => {
    const stuck = { ...pressureTick(CALM, 170 * MIB, CLEANUP_INTERVAL_MS, limits), gcUseful: false }
    expect(viewRecycleDue(stuck, 170 * MIB, limits.high, true, true)).toBe(false)
    expect(viewRecycleDue(stuck, 170 * MIB, limits.high, false, true)).toBe(false)
    expect(viewRecycleDue(stuck, limits.high - 1, limits.high, true, true)).toBe(false)
    expect(viewRecycleDue({ ...stuck, gcUseful: true }, 170 * MIB, limits.high, true, true)).toBe(false)
    expect(viewRecycleDue({ ...stuck, reduced: false }, 170 * MIB, limits.high, true, true)).toBe(false)
    expect(viewRecycleDue(stuck, 170 * MIB, limits.high, true, false)).toBe(false)
    expect(recycleArmed(1_000, 0)).toBe(true)
    expect(recycleArmed(1_000, 1_000)).toBe(false)
    expect(recycleArmed(1_000 + RECYCLE_GAP_MS, 1_000)).toBe(true)
  })

  test("the RAM row stays dim until the window shrinks, and turns error at the warn mark", () => {
    expect(ramTone(CALM)).toBe("dim")
    const hot = pressureTick(CALM, 170 * MIB, CLEANUP_INTERVAL_MS, limits)
    expect(ramTone(hot)).toBe("warn")
    expect(ramTone(pressureTick(CALM, 520 * MIB, CLEANUP_INTERVAL_MS, limits))).toBe("error")
  })
})

test("useLiveSweep sweeps a hot live turn once per gap and never a quiet one", async () => {
  const wait = (ms: number) => act(async () => { await new Promise((resolve) => setTimeout(resolve, ms)) })
  const live = { current: false }
  let sweeps = 0
  function Probe() {
    useLiveSweep(() => live.current, () => LIVE_SWEEP_FLOOR, 5, () => { sweeps++ })
    return createElement("box")
  }
  const view = await testRender(createElement(Probe), { width: 10, height: 4 })
  try {
    await wait(40)
    expect(sweeps).toBe(0)
    live.current = true
    await wait(60)
    // The gap is LIVE_SWEEP_MS; ticks every 5 ms do not sweep again inside it.
    expect(sweeps).toBe(1)
    live.current = false
    await wait(40)
    expect(sweeps).toBe(1)
  } finally {
    await act(async () => { await view.dispose() })
  }
})

describe("sweep label floor", () => {
  test("label floor sits above the live sweep floor", () => {
    expect(CLEANUP_LABEL_FLOOR).toBeGreaterThan(LIVE_SWEEP_FLOOR)
    expect(CLEANUP_LABEL_FLOOR).toBe(128 * 1024 * 1024)
  })
  test("a steady-state footprint sweeps without the label", () => {
    let ran = 0
    sweepFor(CLEANUP_LABEL_FLOOR - 1, () => { ran++ })
    expect(ran).toBe(1)
    expect(cleaningNow()).toBe(false)
  })
  test("a throw below the floor is dropped", () => {
    expect(() => sweepFor(IDLE_COLLECT_FLOOR, () => { throw new Error("x") })).not.toThrow()
  })
  test("at the floor the sweep is labelled and deferred", async () => {
    let ran = 0
    sweepFor(CLEANUP_LABEL_FLOOR, () => { ran++ }, 5)
    expect(cleaningNow()).toBe(true)
    expect(ran).toBe(0)
    await new Promise((r) => setTimeout(r, 20))
    expect(ran).toBe(1)
    await new Promise((r) => setTimeout(r, CLEANUP_MIN_MS + 50))
    expect(cleaningNow()).toBe(false)
  })
})

describe("scrollSweepStep", () => {
  const hot = () => LIVE_SWEEP_FLOOR
  test("below the floor it never collects and reads again only after SCROLL_CHECK_MS", () => {
    let reads = 0
    const read = () => { reads++; return LIVE_SWEEP_FLOOR - 1 }
    let state = SCROLL_SWEEP
    for (let t = 1000; t < 1000 + SCROLL_CHECK_MS; t += 10) {
      const step = scrollSweepStep(state, t, read)
      expect(step.action).toBe("none")
      state = step.state
    }
    expect(reads).toBe(1)
    expect(scrollSweepStep(state, 1000 + SCROLL_CHECK_MS, read).action).toBe("none")
    expect(reads).toBe(2)
  })
  test("above the floor it collects at most every SCROLL_COLLECT_MS", () => {
    const t0 = 5000
    const first = scrollSweepStep(SCROLL_SWEEP, t0, hot)
    expect(first.action).toBe("sweep")
    const done = scrollSweepResult(first.state, t0, 6, true)
    expect(scrollSweepStep(done, t0 + SCROLL_COLLECT_MS - 1, hot).action).toBe("none")
    expect(scrollSweepStep(done, t0 + SCROLL_COLLECT_MS, hot).action).toBe("collect")
  })
  test("a shrinking sweep runs at most every LIVE_SWEEP_MS", () => {
    const t0 = 5000
    let state = scrollSweepResult(SCROLL_SWEEP, t0, 6, true)
    const actions: string[] = []
    for (let t = t0 + SCROLL_COLLECT_MS; t <= t0 + LIVE_SWEEP_MS; t += SCROLL_COLLECT_MS) {
      const step = scrollSweepStep(state, t, hot)
      actions.push(step.action)
      state = scrollSweepResult(step.state, t, 6, step.action === "sweep")
    }
    expect(actions).toEqual(["collect", "collect", "collect", "sweep"])
  })
  test("a slow collection stretches the gap within bounds", () => {
    expect(scrollSweepResult(SCROLL_SWEEP, 0, 6, false).gap).toBe(SCROLL_COLLECT_MS)
    expect(scrollSweepResult(SCROLL_SWEEP, 0, 100, false).gap).toBe(2000)
    expect(scrollSweepResult(SCROLL_SWEEP, 0, 1e6, false).gap).toBe(LIVE_SWEEP_MAX_MS)
    const slow = scrollSweepResult(SCROLL_SWEEP, 1000, 100, false)
    expect(scrollSweepStep(slow, 1000 + 1999, hot).action).toBe("none")
    expect(scrollSweepStep(slow, 1000 + 2000, hot).action).toBe("sweep")
  })
  test("the footprint is not read inside the gap", () => {
    let reads = 0
    const read = () => { reads++; return LIVE_SWEEP_FLOOR }
    const state = scrollSweepResult(SCROLL_SWEEP, 1000, 6, true)
    for (let t = 1001; t < 1000 + SCROLL_COLLECT_MS; t += 7) scrollSweepStep(state, t, read)
    expect(reads).toBe(0)
    expect(scrollSweepStep(state, 1000 + SCROLL_COLLECT_MS, read).action).toBe("collect")
    expect(reads).toBe(1)
  })
})
