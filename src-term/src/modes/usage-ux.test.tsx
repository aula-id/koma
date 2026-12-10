import { expect, test } from "bun:test"
import { act } from "react"
import { testRender } from "@opentui/react/test-utils"
import { ModeSurface } from "./surface.tsx"
import { boardFit, dayStamp, headerSegments, hourStamp, moneyColumn, packSegments, periodLabel, segmentWidth } from "./usage.tsx"
import { UsageContext, UsageReader, type UsageLane, type UsageResponse } from "../usage-reader.ts"
import { themeFor } from "../theme.ts"

// Fixed fixture clock (Mon 2026-12-07 12:00 UTC): the year grid's selected weekday row, and so whether
// a scroll is needed to reveal it, depends on the weekday of "now"; real time made these tests date-dependent.
const now = Date.UTC(2026, 11, 7, 12) / 1000, offset = 0
const midnight = Math.floor(now / 86400) * 86400
const models = [{ model_id: "alpha", total_cost: 1.5, call_count: 3, tokens_in: 100, tokens_cached: 10, tokens_out: 20 }]
const totals = { cost: 1.5, calls: 3, tokens_in: 100, tokens_cached: 10, tokens_out: 20 }
function fixture(scope: string, range: string, roles = { main_cost: 1, main_calls: 2, sub_cost: 0.5, sub_calls: 1 }, list = models): UsageResponse {
  const start = range === "today" ? midnight : now - (range === "week" ? 7 : 365) * 86400
  const step = scope === "session" || range === "today" ? 3600 : 86400
  const first = Math.floor(start / step) * step
  const buckets = Array.from({ length: Math.ceil((now - first) / step) }, (_, i) => ({ bucket_epoch: first + i * step, cost: (i % 5) + 1, tokens: i * 10 }))
  return { version: 1, request_id: 0, scope, range, session_uuid: "fx", collected_at: now, window_start: start, window_end: range === "today" ? midnight + 86400 : now + 1, utc_offset: offset, data: { totals, top_models: list, session_models: list, heatmap_buckets: buckets, session_hourly: buckets, session_calls: 3, role_split: roles }, error: null, missing: false }
}
const sleep = (ms: number) => new Promise(r => setTimeout(r, ms))
async function mount(lane: UsageLane, width: number, height: number, scope = "global", range = "today", seeded?: UsageReader) {
  const reader = seeded ?? new UsageReader(lane)
  const body = { view: scope, range, metric: "cost", data: {}, session_totals: totals }
  const view = await testRender(<UsageContext.Provider value={{ reader, session: "fx" }}><ModeSurface mode={{ Usage: body }} theme={themeFor("dark")} columns={width} onMove={() => {}} send={() => {}} /></UsageContext.Provider>, { width, height })
  return { view, reader }
}
const okLane = (delay = 0, roles?: Parameters<typeof fixture>[2], list = models): UsageLane => ({ request: async r => { if (delay) await sleep(delay); return { ...fixture(r.scope, r.range, roles, list), request_id: r.request_id } }, dispose() {} })
// Enough models that the table is a scroll list taller than the body, so paging can move the chart away.
const manyModels = Array.from({ length: 12 }, (_, i) => ({ ...models[0]!, model_id: `model-${i}` }))
const longLane = () => okLane(0, undefined, manyModels)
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
  const { view, reader } = await mount(longLane(), 80, 18)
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
  const { view, reader } = await mount(longLane(), 50, 20, "session", "today")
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
  const { view, reader } = await mount(longLane(), 80, 18)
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

for (const [width, height] of [[80, 24], [120, 45]] as const) test(`usage hint at ${width}x${height} lists only keys the board does not show, Scroll included`, async () => {
  for (const scope of ["global", "session"]) {
    const { view, reader } = await mount(okLane(), width, height, scope)
    try {
      await settle(view); await settle(view); await settle(view)
      const lines = view.captureCharFrame().split("\n")
      const hint = lines.filter(l => l.includes("Scroll (pgup/pgdn)"))
      expect(hint).toHaveLength(1)
      for (const dup of ["tab scope", "range", "metric", "refresh", "esc back", "Back (esc)", "Refresh (r)"]) expect(hint[0]).not.toContain(dup)
      // Each on-screen action appears once on the whole screen.
      for (const action of ["Back (esc)", "Session (tab)", "Tokens (m)"]) expect(lines.filter(l => l.includes(action))).toHaveLength(1)
      if (width >= 120) expect(hint[0]).toContain("First/last (home/end)")
    } finally { reader.dispose(); await act(async () => { await view.dispose() }) }
  }
})

const DETAIL = /^\s*(Day|Hour|Selected) /
for (const height of [18, 20, 22, 24]) for (const [scope, range] of [["global", "today"], ["global", "week"], ["global", "year"], ["session", "today"]] as const) {
  test(`80x${height} ${scope}/${range}: the header is one row and the Models panel is never a cut box`, async () => {
    const { view, reader } = await mount(okLane(), 80, height, scope, range)
    try {
      await settle(view); await settle(view)
      const lines = view.captureCharFrame().split("\n")
      const headers = lines.filter(l => l.includes("Session (tab)"))
      expect(headers).toHaveLength(1)
      expect(headers[0]!.trimEnd()).not.toMatch(/\|$/)
      expect(lines.some(l => l.includes("Back (esc)"))).toBe(true)
      const title = lines.findIndex(l => l.includes("Models /"))
      const detail = lines.findIndex(l => DETAIL.test(l))
      expect(detail).toBeGreaterThan(0)
      if (title >= 0) {
        const bottom = lines.findIndex((l, i) => i > title && l.startsWith("╰"))
        expect(bottom).toBeGreaterThan(title)
        expect(bottom).toBeLessThan(detail)
        expect(lines.some(l => /^\s*Models · /.test(l))).toBe(false)
      } else if (height >= 22) {
        expect(lines.some(l => /^\s*Models · 1 · top: alpha /.test(l))).toBe(true)
      }
    } finally { reader.dispose(); await act(async () => { await view.dispose() }) }
  })
}

test("at 80x24 the Models box shows its bottom border above the period line", async () => {
  const { view, reader } = await mount(okLane(), 80, 24)
  try {
    await settle(view); await settle(view)
    const lines = view.captureCharFrame().split("\n")
    const title = lines.findIndex(l => l.includes("Models / 1"))
    expect(title).toBeGreaterThan(0)
    const bottom = lines.findIndex((l, i) => i > title && l.startsWith("╰"))
    expect(bottom).toBeGreaterThan(title)
    expect(DETAIL.test(lines[bottom + 1]!)).toBe(true)
  } finally { reader.dispose(); await act(async () => { await view.dispose() }) }
})

test("the header merges choice groups below 95 columns and never ends a row in a separator", () => {
  const labels = (width: number, session = false) => {
    const { segments, join } = headerSegments(width, session)
    return packSegments(segments.map(segmentWidth), width).map(row => row.map(i => segments[i]!.items.map(item => item.label).join(` ${join} `)).join(" | "))
  }
  expect(labels(120)).toEqual(["Global · Session (tab) | Today (1) | Week (2) | Year (3) | Cost · Tokens (m) | Back (esc)"])
  expect(labels(76)).toEqual(["Global / Session (tab) | Today / Week / Year (1-3) | Cost / Tokens (m)"])
  expect(headerSegments(76, false).back).toBe(false)
  expect(labels(48)).toEqual(["Global / Session (tab)", "Today / Week / Year (1-3) | Cost / Tokens (m)"])
  expect(labels(76, true)).toEqual(["Global / Session (tab) | Cost / Tokens (m)"])
  for (const width of [30, 46, 60, 76, 94, 95, 120]) for (const row of packSegments(headerSegments(width, false).segments.map(segmentWidth), width)) expect(row.length).toBeGreaterThan(0)
})

test("a short Models table becomes one summary line before it would be cut; a long one stays a scroll list", () => {
  const base = { side: false, year: false, session: false, loading: false, narrow: true }
  expect(boardFit({ ...base, body: 30, models: 1 })).toEqual({ barRows: 16, legend: true, table: "box", roles: "block" })
  expect(boardFit({ ...base, body: 20, models: 1 }).barRows).toBe(8)
  expect(boardFit({ ...base, side: true, body: 38, models: 1 }).barRows).toBe(34)
  expect(boardFit({ ...base, side: true, body: 14, models: 1 }).barRows).toBe(10)
  expect(boardFit({ ...base, side: true, body: 9, models: 1 }).barRows).toBe(5)
  expect(boardFit({ ...base, body: 12, models: 0 })).toEqual({ barRows: 3, legend: true, table: "box", roles: "line" })
  expect(boardFit({ ...base, body: 12, models: 1 })).toEqual({ barRows: 2, legend: true, table: "box", roles: "line" })
  expect(boardFit({ ...base, body: 11, models: 1 })).toEqual({ barRows: 5, legend: true, table: "line", roles: "line" })
  expect(boardFit({ ...base, body: 12, models: 20 }).table).toBe("box")
  expect(boardFit({ ...base, year: true, body: 12, models: 1 })).toEqual({ barRows: 5, legend: false, table: "line", roles: "line" })
})

test("one stamp per bucket size: days by weekday and date, hours by date and clock", () => {
  const tue = Date.UTC(2026, 11, 8, 14, 0) / 1000
  expect(dayStamp(tue, 0)).toBe("Tue Dec 8")
  expect(dayStamp(tue - 7 * 86400, 0, false)).toBe("Dec 1")
  expect(dayStamp(tue - 365 * 86400, 0, true, 2026)).toBe("Mon Dec 8 2025")
  expect(hourStamp(tue, 0)).toBe("Dec 8 14:00")
  expect(hourStamp(tue, 3600)).toBe("Dec 8 15:00")
  expect(periodLabel({ start: tue, end: tue + 86400 }, 0, true, 2026)).toBe("Day Tue Dec 8")
  expect(periodLabel({ start: tue, end: tue + 3600 }, 0, false)).toBe("Hour Dec 8 14:00–15:00")
  expect(periodLabel({ start: tue, end: tue + 1 }, 0, false)).toBe("Hour Dec 8 14:00")
  expect(periodLabel({ start: tue, end: tue + 3 * 3600 }, 0, false)).toBe("Selected Dec 8 14:00 – 17:00")
  expect(periodLabel({ start: tue, end: tue + 12 * 3600 }, 0, false)).toBe("Selected Dec 8 14:00 – Dec 9 02:00")
})

test("the week view labels the selected day and its axis by date only", async () => {
  const { view, reader } = await mount(okLane(), 100, 40, "global", "week")
  try {
    await settle(view); await settle(view)
    const frame = view.captureCharFrame()
    expect(frame).toMatch(/Day (Sun|Mon|Tue|Wed|Thu|Fri|Sat) [A-Z][a-z]{2} \d{1,2}  \$/)
    const axis = frame.split("\n").find(l => /^│ [A-Z][a-z]{2} \d{1,2} +[A-Z][a-z]{2} \d{1,2} *│/.test(l))
    expect(axis).toBeDefined()
    expect(frame).toMatch(/Collected [A-Z][a-z]{2} \d{1,2} \d\d:\d\d/)
    expect(frame).not.toMatch(/\d\d-\d\d \d\d:\d\d/)
  } finally { reader.dispose(); await act(async () => { await view.dispose() }) }
})

test("a tall terminal gives the chart more than 5 bar rows, with a gap before the border", async () => {
  const { view, reader } = await mount(okLane(), 120, 45, "global", "today")
  try {
    await settle(view); await settle(view)
    const lines = view.captureCharFrame().split("\n")
    const top = lines.findIndex(l => l.includes("Activity"))
    const bottom = lines.findIndex((l, i) => i > top && l.startsWith("╰"))
    expect(top).toBeGreaterThanOrEqual(0)
    expect(bottom - top - 1).toBeGreaterThan(5 + 2)
    expect(lines.slice(top + 1, bottom).every(l => !/^│[^ ]/.test(l))).toBe(true)
  } finally { reader.dispose(); await act(async () => { await view.dispose() }) }
})

test("side by side, both boxes end on the last body row at 120x45", async () => {
  const { view, reader } = await mount(okLane(), 120, 45)
  try {
    await settle(view); await settle(view)
    const lines = view.captureCharFrame().split("\n")
    const bottom = lines.findIndex(l => l.split("╰").length === 3)
    const period = lines.findIndex(l => l.includes("tokens") && !l.includes("╰") && l.includes("$") && !l.includes("Summary") && !l.includes("Live"))
    expect(bottom).toBeGreaterThanOrEqual(0)
    expect(period - bottom).toBe(1)
  } finally { reader.dispose(); await act(async () => { await view.dispose() }) }
})

test("the Models header and the Roles rows share the column positions of the model rows", async () => {
  for (const [w, h] of [[120, 45], [100, 40]] as const) {
    const { view, reader } = await mount(okLane(), w, h)
    try {
      await settle(view); await settle(view)
      const lines = view.captureCharFrame().split("\n")
      const head = lines.find(l => l.includes("Model") && l.includes("Cost") && l.includes("Share"))!
      expect(head).toBeDefined()
      expect(head).not.toContain("/ Cost")
      const end = (l: string, label: string) => l.indexOf(label) + label.length
      const row = lines.find(l => l.includes("alpha"))!, main = lines.find(l => l.includes("Main "))!
      expect(end(row, "$1.5000")).toBe(end(head, "Cost"))
      expect(end(main, "$1.0000")).toBe(end(head, "Cost"))
    } finally { reader.dispose(); await act(async () => { await view.dispose() }) }
  }
})
