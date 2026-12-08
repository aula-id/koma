import { expect, test } from "bun:test"
import { act } from "react"
import { testRender } from "@opentui/react/test-utils"
import { ModeSurface } from "./surface.tsx"
import { moneyColumn } from "./usage.tsx"
import { UsageContext, UsageReader, type UsageLane, type UsageResponse } from "../usage-reader.ts"
import { themeFor } from "../theme.ts"

const now = Math.floor(Date.now() / 1000), offset = 0
const midnight = Math.floor(now / 86400) * 86400
const models = [{ model_id: "alpha", total_cost: 1.5, call_count: 3, tokens_in: 100, tokens_cached: 10, tokens_out: 20 }]
const totals = { cost: 1.5, calls: 3, tokens_in: 100, tokens_cached: 10, tokens_out: 20 }
function fixture(scope: string, range: string, roles = { main_cost: 1, main_calls: 2, sub_cost: 0.5, sub_calls: 1 }): UsageResponse {
  const start = range === "today" ? midnight : now - (range === "week" ? 7 : 365) * 86400
  const step = scope === "session" || range === "today" ? 3600 : 86400
  const first = Math.floor(start / step) * step
  const buckets = Array.from({ length: Math.ceil((now - first) / step) }, (_, i) => ({ bucket_epoch: first + i * step, cost: (i % 5) + 1, tokens: i * 10 }))
  return { version: 1, request_id: 0, scope, range, session_uuid: "fx", collected_at: now, window_start: start, window_end: range === "today" ? midnight + 86400 : now + 1, utc_offset: offset, data: { totals, top_models: models, session_models: models, heatmap_buckets: buckets, session_hourly: buckets, session_calls: 3, role_split: roles }, error: null, missing: false }
}
const sleep = (ms: number) => new Promise(r => setTimeout(r, ms))
async function mount(lane: UsageLane, width: number, height: number, scope = "global", range = "today", seeded?: UsageReader) {
  const reader = seeded ?? new UsageReader(lane)
  const body = { view: scope, range, metric: "cost", data: {}, session_totals: totals }
  const view = await testRender(<UsageContext.Provider value={{ reader, session: "fx" }}><ModeSurface mode={{ Usage: body }} theme={themeFor("dark")} columns={width} onMove={() => {}} send={() => {}} /></UsageContext.Provider>, { width, height })
  return { view, reader }
}
const okLane = (delay = 0, roles?: Parameters<typeof fixture>[2]): UsageLane => ({ request: async r => { if (delay) await sleep(delay); return { ...fixture(r.scope, r.range, roles), request_id: r.request_id } }, dispose() {} })
const settle = async (view: Awaited<ReturnType<typeof testRender>>) => { await act(async () => { await view.waitForVisualIdle() }) }
const ZEROS = ["$0.0000", "0 calls", "No model usage recorded", "Models / 0"]

test("loading shows placeholders, never zeros", async () => {
  const lane: UsageLane = { request: () => new Promise(() => {}), dispose() {} }
  const { view, reader } = await mount(lane, 100, 40)
  try {
    await settle(view)
    const frame = view.captureCharFrame()
    expect(frame).toContain("Loading ledger…")
    expect(frame).toContain("Summary · recorded —")
    expect(frame).toContain("Models / —")
    for (const z of ZEROS) expect(frame).not.toContain(z)
  } finally { reader.dispose(); await act(async () => { await view.dispose() }) }
})

test("a failed first load shows the error and Retry, never zeros", async () => {
  const lane: UsageLane = { request: async () => { throw new Error("ledger exploded") }, dispose() {} }
  const { view, reader } = await mount(lane, 100, 40)
  try {
    await settle(view); await settle(view)
    const frame = view.captureCharFrame()
    expect(frame).toContain("ledger exploded")
    expect(frame).toContain("Retry (r)")
    expect(frame.split("Retry (r)").length - 1).toBe(1)
    expect(frame.split("ledger exploded").length - 1).toBe(1)
    expect(frame).toContain("Models / —")
    for (const z of ZEROS) expect(frame).not.toContain(z)
  } finally { reader.dispose(); await act(async () => { await view.dispose() }) }
})

test("identical interval polls publish nothing and never read Refreshing", async () => {
  const reader = new UsageReader(okLane(20))
  let notified = 0
  reader.subscribe(() => { notified++ })
  reader.select({ scope: "global", range: "today", session_uuid: "fx" })
  const seen: boolean[] = []
  const stop = reader.subscribe(() => { if (reader.state.result) seen.push(reader.state.refreshing) })
  const deadline = Date.now() + 3000
  while (!reader.state.result && Date.now() < deadline) await sleep(20)
  expect(reader.state.result).not.toBeNull()
  const after = notified
  await sleep(3600)
  stop()
  reader.dispose()
  expect(notified - after).toBeLessThanOrEqual(1)
  expect(seen.filter(Boolean).length).toBe(0)
})

test("an explicit refresh still shows Refreshing", async () => {
  const reader = new UsageReader(okLane(30))
  reader.select({ scope: "global", range: "today", session_uuid: "fx" })
  while (!reader.state.result) await sleep(10)
  reader.refresh()
  expect(reader.state.refreshing).toBe(true)
  while (reader.state.refreshing) await sleep(10)
  reader.dispose()
})

const seededReader = async (scope: string, range: string) => {
  const reader = new UsageReader(okLane())
  reader.select({ scope, range, session_uuid: "fx" } as Parameters<UsageReader["select"]>[0])
  for (let i = 0; i < 50 && !reader.state.result; i++) await sleep(5)
  reader.select(null)
  return reader
}

test("the first frame at 50x24 already fits inside the chart border", async () => {
  const seeded = await seededReader("global", "today")
  expect(seeded.state.result).not.toBeNull()
  const { view, reader } = await mount(okLane(), 50, 24, "global", "today", seeded)
  try {
    await act(async () => { await view.renderOnce() })
    const frame = view.captureCharFrame()
    expect(frame).not.toContain("Loading ledger")
    const rows = frame.split("\n").filter(l => /^[│╭╰]/.test(l))
    expect(rows.length).toBeGreaterThan(0)
    for (const r of rows) expect(r.trimEnd().replace(/[█▀▄ ]+$/, "")).toMatch(/[│╮╯]$/)
    // the chart is sized from the initial width, so the marker row keeps its right-hand gap
    const marker = rows.find(l => l.includes("^^^"))!
    expect(marker).toMatch(/\^\^\^ +│/)
  } finally { reader.dispose(); await act(async () => { await view.dispose() }) }
})

const pageDown = async (view: Awaited<ReturnType<typeof testRender>>, n = 3) => {
  for (let i = 0; i < n; i++) await act(async () => { view.mockInput.pressKey("\x1b[6~") })
  await settle(view)
}

test("an arrow key scrolls a marker that was paged away back into view at 80x18", async () => {
  const { view, reader } = await mount(okLane(), 80, 18)
  try {
    await settle(view); await settle(view)
    expect(view.captureCharFrame()).toContain("^^^")
    await pageDown(view)
    expect(view.captureCharFrame()).not.toContain("^^^")
    await act(async () => { view.mockInput.pressArrow("left") })
    await settle(view)
    expect(view.captureCharFrame()).toContain("^^^")
  } finally { reader.dispose(); await act(async () => { await view.dispose() }) }
})

test("an arrow key scrolls a paged-away session marker back into view at 50x20", async () => {
  const { view, reader } = await mount(okLane(), 50, 20, "session", "today")
  try {
    await settle(view); await settle(view)
    await pageDown(view)
    expect(view.captureCharFrame()).not.toContain("^^^")
    await act(async () => { view.mockInput.pressArrow("left") })
    await settle(view)
    expect(view.captureCharFrame()).toContain("^^^")
  } finally { reader.dispose(); await act(async () => { await view.dispose() }) }
})

test("an arrow key scrolls the selected weekday row into view at 80x18 year", async () => {
  const { view, reader } = await mount(okLane(), 80, 18, "global", "year")
  try {
    await settle(view); await settle(view)
    await pageDown(view)
    expect(view.captureCharFrame()).not.toContain("◆")
    await act(async () => { view.mockInput.pressArrow("up") })
    await settle(view)
    expect(view.captureCharFrame()).toContain("◆")
  } finally { reader.dispose(); await act(async () => { await view.dispose() }) }
})

test("a resize alone re-fits the chart so the marker row shows", async () => {
  const { view, reader } = await mount(okLane(), 80, 30)
  try {
    await settle(view); await settle(view)
    await act(async () => { view.resize(80, 18); await view.waitForVisualIdle() })
    await act(async () => { await sleep(1500); await view.waitForVisualIdle() })
    expect(view.captureCharFrame()).toContain("^^^")
  } finally { reader.dispose(); await act(async () => { await view.dispose() }) }
})

test("paging down is not undone by a poll or re-render without a selection", async () => {
  const { view, reader } = await mount(okLane(), 80, 18)
  try {
    await settle(view); await settle(view)
    await pageDown(view)
    expect(view.captureCharFrame()).not.toContain("^^^")
    await act(async () => { await sleep(2500); await view.waitForVisualIdle() })
    expect(view.captureCharFrame()).not.toContain("^^^")
  } finally { reader.dispose(); await act(async () => { await view.dispose() }) }
})

test("month labels never touch at 50x24 year", async () => {
  const { view, reader } = await mount(okLane(), 50, 24, "global", "year")
  try {
    await settle(view); await settle(view)
    const line = view.captureCharFrame().split("\n").find(l => /[A-Z][a-z]{2}/.test(l) && /(Jan|Feb|Mar|Apr|May|Jun|Jul|Aug|Sep|Oct|Nov|Dec)/.test(l) && !l.includes("Koma"))!
    expect(line).toBeDefined()
    expect(line).not.toMatch(/[a-z][A-Z][a-z]{2}/)
    const starts = [...line.matchAll(/(Jan|Feb|Mar|Apr|May|Jun|Jul|Aug|Sep|Oct|Nov|Dec)/g)].map(m => m.index!)
    for (let i = 1; i < starts.length; i++) expect(starts[i]! - starts[i - 1]!).toBeGreaterThanOrEqual(4)
  } finally { reader.dispose(); await act(async () => { await view.dispose() }) }
})

test("money columns share precision and align", () => {
  expect(moneyColumn([100, 87.5])).toEqual(["$100.00", " $87.50"])
  expect(moneyColumn([1.5, 0.25])).toEqual(["$1.5000", "$0.2500"])
})

test("the roles block prints both amounts with the same decimals", async () => {
  const { view, reader } = await mount(okLane(0, { main_cost: 100, main_calls: 2, sub_cost: 87.5, sub_calls: 1 }), 100, 40)
  try {
    await settle(view); await settle(view)
    const frame = view.captureCharFrame()
    expect(frame).toMatch(/Main .*\$100\.00/)
    expect(frame).toMatch(/Subagents .*\$87\.50/)
  } finally { reader.dispose(); await act(async () => { await view.dispose() }) }
})

test("the status action says Refresh normally and Retry only after an error", async () => {
  const { view, reader } = await mount(okLane(), 100, 40)
  try {
    await settle(view); await settle(view)
    const frame = view.captureCharFrame()
    expect(frame).toContain("Refresh (r)")
    expect(frame).not.toContain("Retry")
  } finally { reader.dispose(); await act(async () => { await view.dispose() }) }
})
