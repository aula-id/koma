import { expect, spyOn, test } from "bun:test"
import { act } from "react"
import { testRender } from "@opentui/react/test-utils"
import { cleaningNow, sweepVisibly, useCleaning, useIdleCollect, useScrollSweep, LIVE_SWEEP_FLOOR, SCROLL_COLLECT_MS } from "./pressure.ts"

const wait = (ms: number) => act(async () => { await new Promise((resolve) => setTimeout(resolve, ms)) })

test("a live turn gets only the non-blocking hint; the full sweep waits for quiet", async () => {
  const gc = spyOn(Bun, "gc").mockImplementation(() => {})
  const idle = { current: false }
  function Probe() {
    useIdleCollect(() => idle.current, 30, () => 200 * 1024 * 1024, 10, 5)
    return <box />
  }
  const view = await testRender(<Probe />, { width: 20, height: 6 })
  try {
    await wait(70)
    expect(gc).not.toHaveBeenCalledWith(true)
    expect(gc).toHaveBeenCalledWith(false)
    idle.current = true
    await wait(80)
    expect(gc).not.toHaveBeenCalledWith(true)
    await wait(1600)
    expect(gc).toHaveBeenCalledWith(true)
  } finally {
    gc.mockRestore()
    await act(async () => { await view.dispose() })
  }
})

test("the cleanup label paints before the blocking sweep and clears after it", async () => {
  const seen: boolean[] = []
  function Probe() {
    seen.push(useCleaning())
    return <box />
  }
  const view = await testRender(<Probe />, { width: 20, height: 6 })
  try {
    // The previous test's sweep holds the label for its minimum time.
    for (let i = 0; i < 100 && cleaningNow(); i++) await wait(20)
    expect(cleaningNow()).toBe(false)
    let ranWhileLabelled = false
    let labelBeforeWork = false
    await act(async () => {
      sweepVisibly(() => { ranWhileLabelled = cleaningNow() }, 20, 40)
      labelBeforeWork = cleaningNow()
    })
    expect(labelBeforeWork).toBe(true)
    expect(seen.at(-1)).toBe(true)
    await wait(30)
    expect(ranWhileLabelled).toBe(true)
    expect(cleaningNow()).toBe(true)
    await wait(40)
    expect(cleaningNow()).toBe(false)
    expect(seen.at(-1)).toBe(false)
  } finally {
    await act(async () => { await view.dispose() })
  }
})

test("a throwing sweep still clears the label", async () => {
  sweepVisibly(() => { throw new Error("boom") }, 1, 1)
  // A slow runner can take longer than a fixed wait to run the timers, so wait for the label to clear.
  const until = Date.now() + 2000
  while (cleaningNow() && Date.now() < until) await new Promise((resolve) => setTimeout(resolve, 10))
  expect(cleaningNow()).toBe(false)
})

test("useScrollSweep collects in bursts, sweeps now and then, and stays quiet below the floor or while labelled", async () => {
  const rss = { current: LIVE_SWEEP_FLOOR - 1 }
  const calls: string[] = []
  const fail = { current: false }
  let note: (() => void) | null = null
  const identities = new Set<() => void>()
  function Probe() {
    note = useScrollSweep(
      () => rss.current,
      () => { calls.push("collect") },
      () => { calls.push("sweep"); if (fail.current) throw new Error("boom") },
    )
    identities.add(note)
    return <box />
  }
  const view = await testRender(<Probe />, { width: 20, height: 6 })
  try {
    for (let i = 0; i < 100 && cleaningNow(); i++) await wait(20)
    const burst = (n: number) => { for (let i = 0; i < n; i++) note!() }
    burst(50)
    expect(calls).toEqual([])
    rss.current = LIVE_SWEEP_FLOOR
    await wait(260)
    burst(50)
    expect(calls).toEqual(["sweep"])
    burst(50)
    expect(calls).toEqual(["sweep"])
    await wait(SCROLL_COLLECT_MS + 20)
    burst(50)
    expect(calls).toEqual(["sweep", "collect"])
    // While a labelled cleanup is pending nothing runs.
    await wait(SCROLL_COLLECT_MS + 20)
    act(() => { sweepVisibly(() => {}, 30, 60) })
    expect(cleaningNow()).toBe(true)
    burst(10)
    expect(calls).toEqual(["sweep", "collect"])
    for (let i = 0; i < 100 && cleaningNow(); i++) await wait(20)
    // The next sweep is due by now (more than 2 s since the first); a throw does not escape.
    await wait(2000)
    fail.current = true
    expect(() => burst(5)).not.toThrow()
    expect(calls.at(-1)).toBe("sweep")
    expect(identities.size).toBe(1)
  } finally {
    await act(async () => { await view.dispose() })
  }
})
