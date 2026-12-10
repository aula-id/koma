import { expect, test, beforeEach, afterEach } from "bun:test"
import { act, useMemo, useState } from "react"
import { SyntaxStyle } from "@opentui/core"
import { useRenderer } from "@opentui/react"
import { testRender } from "@opentui/react/test-utils"
import { Chat, chipLayout, fitHeader, fitReadout, fitTip, shortModel, steerHeader, steerLine, steerRows, STEER_ROWS, tipReveal, TRANSCRIPT_MIN, usageParts } from "./chat.tsx"
import { fold, type ChatMessage, type Snapshot } from "./protocol.ts"
import { themeFor } from "./theme.ts"
import { withTips } from "./tips-test-helper.ts"

// These tests look at the tips line, which is off unless /tips turned it on.
let restoreTips = () => {}
beforeEach(() => { restoreTips = withTips(true) })
afterEach(() => restoreTips())

type Request = Record<string, any>

const SIZES: [number, number][] = [[50, 24], [80, 18], [100, 40], [160, 45]]

function turns(count: number): ChatMessage[] {
  return Array.from({ length: count }, (_, i): ChatMessage[] => [
    { role: "user", content: `question number ${i}` },
    { role: "assistant", content: `answer ${i}` },
  ]).flat()
}

function snapOf(session: Record<string, unknown> = {}, global: Record<string, unknown> = {}): Snapshot {
  return fold(null, { Snapshot: {
    foreground_id: "s",
    sessions: [{ id: "s", name: "S", messages: turns(6), resolved_model_id: "claude-sonnet-4-5", ...session }],
    global: { mode: "Chat", palette: "dark", input: "", cursor: 0, status: "ready", current_version: "0.4.5", command_palette: [], file_palette: [], ...global },
  } })!
}

/** The chat inside the root's two-column padding, with a daemon that echoes drafts. */
async function mount(initial: Snapshot, width: number, height: number) {
  const sent: Request[] = []
  function Harness() {
    const renderer = useRenderer()
    const style = useMemo(() => SyntaxStyle.fromStyles({}, renderer.nativeScene), [renderer])
    const [snap, set] = useState(initial)
    const handlers = useMemo(() => ({
      send: (request: unknown) => { sent.push(request as Request) },
      sendTracked: (request: unknown) => {
        const body = request as Request
        sent.push(body)
        if (body.ReplaceInput) {
          const { text, cursor } = body.ReplaceInput
          setTimeout(() => set((s) => ({ ...s, global: { ...s.global, input: text, cursor } })), 0)
        }
        return Promise.resolve("ack")
      },
    }), [])
    return (
      <box flexDirection="column" flexGrow={1} paddingLeft={2} paddingRight={2}>
        <Chat snap={snap} theme={themeFor("dark")} syntaxStyle={style} focused send={handlers.send} sendTracked={handlers.sendTracked} onFlushError={() => {}} />
      </box>
    )
  }
  const view = await testRender(<Harness />, { width, height, kittyKeyboard: true })
  const wait = async (ms: number) => { await act(async () => { await new Promise((resolve) => setTimeout(resolve, ms)) }) }
  const settle = async (passes = 3) => {
    for (let i = 0; i < passes; i++) { await wait(30); await act(async () => { await view.waitForVisualIdle() }) }
  }
  await settle()
  const rows = () => view.captureCharFrame().split("\n")
  const done = async () => { await act(async () => { await view.dispose() }) }
  return { view, sent, rows, settle, done }
}

/** Transcript rows: between the chat's top padding row and the queue's rule. */
function transcriptRows(rows: string[]): number {
  return rows.findIndex((row) => row.includes("queued follow-ups")) - 1
}

const steers = (n: number) => Array.from({ length: n }, (_, i) => `follow up ${i}\nsecond line ${i}\nthird line ${i}`)

for (const [width, height] of SIZES) test(`8 queued follow-ups keep three transcript rows and say how many are hidden / ${width}x${height}`, async () => {
  const m = await mount(snapOf({ working: true, waiting: true, streaming: "working on it", pending_steer: steers(8), pending_steer_attachments: steers(8).map(() => []) }), width, height)
  try {
    const rows = m.rows()
    const rule = rows.findIndex((row) => row.includes("queued follow-ups"))
    expect(rule).toBeGreaterThan(0)
    // With the smallest composer every size here has room for the full three rows.
    expect(rows[rule]).toContain(`queued follow-ups · 8 · +${8 - STEER_ROWS} more`)
    expect(transcriptRows(rows)).toBeGreaterThanOrEqual(TRANSCRIPT_MIN)
    // Each follow-up is one line; the second lines never show.
    expect(rows.filter((row) => row.includes("follow up ")).length).toBe(STEER_ROWS)
    expect(rows.some((row) => row.includes("second line"))).toBe(false)
    expect(rows.find((row) => row.includes("follow up 0"))).toContain("follow up 0 …")
  } finally { await m.done() }
})

const wide = { resolved_model_id: "anthropic/claude-sonnet-4-5-20250929", effort: "high", working: true, waiting: true, context_usage: { prompt_tokens: 123456, effective_window: 200000, estimated: true, cached_tokens: 100200 }, tokens_out: 23456, cost: 1.2345 }

const chipsOf = (n: number) => Array.from({ length: n }, (_, i) => ({ kind: "pasted_text", marker_n: i + 1, rel_path: `pastes/${i + 1}.txt` }))

for (const [width, height, lines] of [[80, 18, 5], [80, 18, 12], [50, 24, 12], [50, 24, 5]] as [number, number, number][]) test(`a tall composer takes queue rows before transcript rows / ${width}x${height} ${lines} lines`, async () => {
  const input = ["[Pasted Text #1]", ...Array.from({ length: lines - 1 }, (_, i) => `line ${i + 2}`)].join("\n")
  const m = await mount(snapOf(
    { ...wide, pending_steer: steers(8), pending_steer_attachments: steers(8).map(() => []) },
    { latest_version: "0.5.0", agent_mode: "sdlc", pending_attachments: chipsOf(1), input, cursor: [...input].length },
  ), width, height)
  try {
    await m.settle()
    const rows = m.rows()
    const rule = rows.findIndex((row) => row.includes("queued"))
    expect(rule).toBeGreaterThan(0)
    // The transcript keeps its minimum: the rows above the rule, after the top padding.
    expect(rule - 1).toBeGreaterThanOrEqual(TRANSCRIPT_MIN)
    const shown = rows.filter((row) => row.includes("follow up ")).length
    expect(shown).toBeLessThanOrEqual(STEER_ROWS)
    expect(rows[rule]).toContain(`+${8 - shown} more`)
    expect(rows.some((row) => row.includes("×"))).toBe(true)
  } finally { await m.done() }
})

test("steerRows leaves the transcript its minimum and never goes below zero", () => {
  expect(steerRows(18, 10)).toBe(STEER_ROWS)
  expect(steerRows(18, 6)).toBe(2)
  expect(steerRows(18, 5)).toBe(1)
  expect(steerRows(18, 4)).toBe(0)
  expect(steerRows(18, 1)).toBe(0)
  // Unmeasured: the smallest composer stands in.
  expect(steerRows(18)).toBe(STEER_ROWS)
  expect(steerRows(13)).toBe(1)
  expect(steerRows(10)).toBe(0)
})

test("the focused queue header drops hints whole and never cuts the count", () => {
  expect(steerHeader(8, 5, true, 48)).toBe("queued follow-ups · 8 · +5 more · Back (esc)")
  expect(steerHeader(8, 5, true, 42)).toBe("queued follow-ups · 8 · +5 more")
  expect(steerHeader(8, 5, true, 40)).toBe("queued follow-ups · 8 · +5 more")
  expect(steerHeader(8, 5, true, 36)).toBe("queued follow-ups · 8 · +5 more")
  expect(steerHeader(8, 5, true, 30)).toBe("queued · 8 · +5 more")
  expect(steerHeader(8, 5, true, 10)).toBe("+5 more")
  expect(steerHeader(8, 0, true, 10)).toBe("queued · 8")
  expect(steerHeader(8, 5, true, 5)).toBe("")
  for (let room = 0; room < 120; room++) for (const focused of [true, false]) {
    const text = steerHeader(8, 5, focused, room)
    expect([...text].length).toBeLessThanOrEqual(room)
    expect(text).not.toContain("…")
    if (text) expect(text).toContain("+5 more")
  }
})

for (const [width, height] of SIZES) test(`the focused queue rule keeps its count whole / ${width}x${height}`, async () => {
  const m = await mount(snapOf({ working: true, waiting: true, pending_steer: steers(8), pending_steer_attachments: steers(8).map(() => []) }, { pending_steer_focus: true, pending_steer_sel: 0 }), width, height)
  try {
    const rule = m.rows().find((row) => row.includes("queued"))!
    expect(rule).toBeDefined()
    expect(rule).toContain("+5 more")
    expect(rule).not.toContain("…")
    expect(rule).toMatch(/(\+5 more|Back \(esc\)) ─/)
  } finally { await m.done() }
})

test("the queue title names the keys of its state and keeps the count", () => {
  expect(steerHeader(2, 0, false, 80)).toBe("queued follow-ups · 2 · sent at the next step · Select (↑) · Clear all (ctrl+x)")
  // The explanation drops first, so the keys stay at 80 columns.
  expect(steerHeader(1, 0, false, 67)).toBe("queued follow-ups · 1 · Select (↑) · Clear all (ctrl+x)")
  expect(steerHeader(2, 0, false, 48)).toBe("queued follow-ups · 2 · Select (↑)")
  expect(steerHeader(2, 0, false, 30)).toBe("queued follow-ups · 2")
  expect(steerHeader(8, 5, false, 31)).toBe("queued follow-ups · 8 · +5 more")
  expect(steerHeader(2, 0, true, 100)).toBe("queued follow-ups · 2 · Select (↑↓) · Edit (enter) · Remove (del) · Clear all (ctrl+x) · Back (esc)")
  expect(steerHeader(2, 0, true, 60)).toBe("queued follow-ups · 2 · Remove (del) · Back (esc)")
  expect(steerHeader(2, 0, true, 45)).toBe("queued follow-ups · 2 · Back (esc)")
  expect(steerLine("one", 1, 40)).toBe("one · 1 attachment")
  expect(steerLine("one", 2, 40)).toBe("one · 2 attachments")
  expect(steerLine("a long follow-up that will not fit", 1, 20)).toBe("a lo… · 1 attachment")
})

test("the focused queue keeps the highlighted follow-up in view", async () => {
  const m = await mount(snapOf({ working: true, waiting: true, pending_steer: steers(5), pending_steer_attachments: steers(5).map(() => []) }, { pending_steer_focus: true, pending_steer_sel: 4 }), 80, 18)
  try {
    const rows = m.rows()
    expect(rows.find((row) => row.includes("●"))).toContain("follow up 4")
    expect(rows.find((row) => row.includes("queued follow-ups"))).toContain("+2 more")
    expect(rows.find((row) => row.includes("queued follow-ups"))).toContain("Back (esc)")
  } finally { await m.done() }
})

const attachments = [
  { kind: "pasted_text", marker_n: 1, rel_path: "pastes/1.txt" },
  { kind: "pasted_text", marker_n: 2, rel_path: "pastes/2.txt" },
  { kind: "pasted_text", marker_n: 3, rel_path: "pastes/3.txt" },
  { kind: "image", marker_n: 1, rel_path: "images/1.png" },
  { kind: "image", marker_n: 2, rel_path: "images/2.png" },
]

for (const [width, height] of SIZES) test(`five staged attachments show on one row with the rest counted / ${width}x${height}`, async () => {
  const input = "[Pasted Text #1] [Pasted Text #2] [Pasted Text #3] [Image #1] [Image #2]"
  const m = await mount(snapOf({}, { pending_attachments: attachments, input, cursor: input.length }), width, height)
  try {
    const rows = m.rows()
    const chipRow = rows.find((row) => row.includes("×"))!
    expect(chipRow).toBeDefined()
    expect(rows.filter((row) => row.includes("×")).length).toBe(1)
    const shown = (chipRow.match(/×/g) ?? []).length
    expect(shown).toBeGreaterThan(0)
    if (shown < 5) expect(chipRow).toContain(`+${5 - shown} more`)
    else expect(chipRow).not.toContain("more")
    expect(chipRow).toContain("Pasted Text #1")
    expect(chipRow.trimEnd().length).toBeLessThanOrEqual(width - 2)
  } finally { await m.done() }
})

test("the +N chip opens the staged attachments list", async () => {
  const m = await mount(snapOf({}, { pending_attachments: attachments, input: "x", cursor: 1 }), 50, 24)
  try {
    const rows = m.rows()
    const y = rows.findIndex((row) => row.includes("more"))
    await act(async () => { await m.view.mockMouse.click(rows[y]!.indexOf("more") - 2, y) })
    await m.settle()
    expect(m.sent.filter((r) => !r.ReplaceInput)).toEqual([{ SendKey: { code: { Char: "p" }, mods: 2 } }])
  } finally { await m.done() }
})

test("chipLayout fits labels and keeps the count", () => {
  expect(chipLayout(["Image #1", "Image #2"], 100)).toEqual({ labels: ["Image #1", "Image #2"], more: 0 })
  const narrow = chipLayout(["Pasted Text #1", "Pasted Text #2", "Pasted Text #3", "Image #1", "Image #2"], 45)
  expect(narrow.labels.length + narrow.more).toBe(5)
  expect(narrow.more).toBeGreaterThan(0)
  expect(chipLayout(["x".repeat(60)], 20)).toEqual({ labels: [`${"x".repeat(14)}…`], more: 0 })
  expect(chipLayout(["a", "b"], 3)).toEqual({ labels: [], more: 2 })
})


for (const [width, height] of SIZES) test(`header is one line and the status stays inside the border / ${width}x${height}`, async () => {
  const m = await mount(snapOf(wide, { latest_version: "0.5.0", agent_mode: "sdlc", status: "thinking" }), width, height)
  try {
    const rows = m.rows()
    const head = rows.findIndex((row) => row.includes("Koma"))
    expect(head).toBeGreaterThan(0)
    // The row under the header is the tip line, not a wrapped half of the header.
    expect(rows[head + 1]).toContain("Tips:")
    expect(rows[head]).toContain("sdlc")
    expect(rows[head]).toMatch(/\S \s*\S/)
    const status = rows.find((row) => row.includes("thinking"))!
    expect(status.trimEnd().endsWith("╯")).toBe(true)
    expect(status).toContain("%")
  } finally { await m.done() }
})

test("fitHeader shortens by priority with a gap", () => {
  const full = fitHeader("0.4.5", "0.5.0", "sdlc", "anthropic/claude-sonnet-4-5-20250929 · high", 200)
  expect(full).toEqual({ version: "0.4.5", update: " (new 0.5.0 update)", mode: "sdlc", model: "anthropic/claude-sonnet-4-5-20250929 · high" })
  // At 50 columns the model keeps the part that names it.
  const narrow = fitHeader("0.4.5", "0.5.0", "sdlc", "anthropic/claude-sonnet-4-5-20250929 · high", 44)
  expect(narrow.update).toBe(" ↑0.5.0")
  expect(narrow.model).toBe("claude-sonnet-4-5 · high")
  const tight = fitHeader("0.4.5", "0.5.0", "sdlc", "anthropic/claude-sonnet-4-5-20250929 · high", 36)
  expect(tight.model.startsWith("…")).toBe(true)
  expect(tight.model.endsWith("· high")).toBe(true)
  expect(shortModel("anthropic/claude-sonnet-4-5-20250929 · high")).toBe("claude-sonnet-4-5 · high")
  expect(shortModel("claude-opus-4-1@20250805")).toBe("claude-opus-4-1")
  expect(shortModel("gpt-5")).toBe("gpt-5")
  const width = (p: typeof narrow) => [...`Koma${p.version ? ` ${p.version}` : ""}${p.update} | ${p.mode}`].length + (p.model ? 1 + [...p.model].length : 0)
  expect(width(narrow)).toBeLessThanOrEqual(44)
  for (let room = 0; room < 60; room++) {
    const parts = fitHeader("0.4.5", "0.5.0", "sdlc:build · feature/x", "anthropic/claude-sonnet-4-5", room)
    if (room >= 12) expect(width(parts)).toBeLessThanOrEqual(room)
  }
})

test("fitReadout drops cache, then tokens, then cost", () => {
  const parts = { context: "~62%", input: "↑123.5K", cache: "[100.2K]", output: "↓23.5K", cost: "$1.2345" }
  expect(fitReadout(parts, 100)).toBe("~62% ↑123.5K[100.2K] ↓23.5K $1.2345")
  expect(fitReadout(parts, 30)).toBe("~62% ↑123.5K ↓23.5K $1.2345")
  expect(fitReadout(parts, 15)).toBe("~62% $1.2345")
  expect(fitReadout(parts, 6)).toBe("~62%")
  expect(fitReadout(parts, 3)).toBe("")
})

test("fitReadout with an empty cost slot leaves no trailing space", () => {
  const parts = { context: "62%", input: "↑1K", cache: "", output: "↓2K", cost: "" }
  expect(fitReadout(parts, 100)).toBe("62% ↑1K ↓2K")
  expect(fitReadout(parts, 4)).toBe("62%")
})

const FUTURE = 4_000_000_000
const planWindows = (kinds: [string, number][]) => ({ windows: kinds.map(([kind, pct]) => ({ kind, pct, resets_at: FUTURE, status: "allowed" })), overage: false })

test("a Plan session shows its limit windows in the cost slot; others keep dollars", () => {
  const base = snapOf({ ...wide, working: false, waiting: false }).sessions[0]!
  expect(usageParts(base)!.cost).toBe("$1.2345")
  const both = { ...base, plan_limits: planWindows([["seven_day", 62], ["five_hour", 12]]) }
  expect(usageParts(both)!.cost).toBe("5h 12% · week 62%")
  const week = { ...base, plan_limits: planWindows([["seven_day", 62]]) }
  expect(usageParts(week)!.cost).toBe("week 62%")
  // An expired window drops; nothing known shows no cost at all.
  const expired = { ...base, plan_limits: { windows: [{ kind: "five_hour", pct: 99, resets_at: 10, status: "allowed" }], overage: false } }
  expect(usageParts(expired)!.cost).toBe("")
  // A fresh Plan session with no usage yet still shows the readout.
  const fresh = snapOf({ plan_limits: planWindows([["seven_day", 5]]) }).sessions[0]!
  expect(usageParts(fresh)!.cost).toBe("week 5%")
  expect(usageParts(snapOf().sessions[0]!)).toBeNull()
})

for (const [kinds, text] of [[[["five_hour", 12], ["seven_day", 62]], "5h 12% · week 62%"], [[["seven_day", 62]], "week 62%"]] as [[string, number][], string][]) test(`the status row shows the plan readout: ${text}`, async () => {
  const m = await mount(snapOf({ ...wide, working: false, waiting: false, plan_limits: planWindows(kinds) }), 100, 24)
  try {
    const rows = m.rows()
    expect(rows.some((row) => row.includes(text))).toBe(true)
    expect(rows.some((row) => row.includes("$1.2345"))).toBe(false)
  } finally { await m.done() }
})

test("a non-Plan session shows no plan readout", async () => {
  const m = await mount(snapOf({ ...wide, working: false, waiting: false }), 100, 24)
  try {
    const rows = m.rows()
    expect(rows.some((row) => row.includes("$1.2345"))).toBe(true)
    expect(rows.some((row) => /week \d+%|5h \d+%/.test(row))).toBe(false)
  } finally { await m.done() }
})

const LONG_NAME = "Refactor the authentication middleware and add integration tests for refresh tokens"

for (const [width, height] of SIZES) test(`a long session name is shortened with an ellipsis, never dropped / ${width}x${height}`, async () => {
  const m = await mount(snapOf({ name: LONG_NAME }), width, height)
  try {
    const border = m.rows().find((row) => row.includes("╭") && row.includes("Refactor"))
    expect(border).toBeDefined()
    if (width - 12 < LONG_NAME.length) expect(border).toContain("…")
    else expect(border).toContain(LONG_NAME)
  } finally { await m.done() }
})

test("a tip that does not fit ends at a word with an ellipsis", async () => {
  const tip = "/update installs the latest koma and reopens this session"
  expect(fitTip(tip, 36)).toBe("/update installs the latest koma…")
  expect(fitTip(tip, 37)).toBe("/update installs the latest koma and…")
  expect(fitTip(tip, 100)).toBe(tip)
  expect(fitTip("abcdefghij", 5)).toBe("abcd…")
  expect(tipReveal(tip, 1000, 36)).toBe("/update installs the latest koma…")
  const m = await mount(snapOf(), 50, 24)
  try {
    // Wait for a tip longer than the row to finish typing.
    for (let i = 0; i < 400; i++) {
      await act(async () => { await m.view.waitForVisualIdle() })
      const row = m.rows().find((line) => line.includes("Tips:")) ?? ""
      if (row.includes("…")) {
        const text = row.slice(row.indexOf("Tips:") + 6).trimEnd()
        expect(text.endsWith("…")).toBe(true)
        expect(text.slice(0, -1)).toMatch(/\S$/)
        expect(row.trimEnd().length).toBeLessThanOrEqual(48)
        return
      }
      await act(async () => { await new Promise((resolve) => setTimeout(resolve, 50)) })
    }
    throw new Error("no shortened tip appeared")
  } finally { await m.done() }
}, 30_000)

for (const [width, height] of [[40, 14], ...SIZES] as [number, number][]) test(`a draft taller than the box shows its hidden rows in the border / ${width}x${height}`, async () => {
  const input = Array.from({ length: 12 }, (_, i) => `line ${i + 1}`).join("\n")
  const m = await mount(snapOf({}, { input, cursor: [...input].length }), width, height)
  try {
    await m.settle()
    const rows = m.rows()
    const cap = Math.max(1, Math.floor(height / 2) - 2)
    const top = rows.find((row) => row.includes("╭"))!
    if (cap < 12) expect(top).toContain(`↑ ${12 - cap} more`)
    else expect(top).not.toContain("more")
    expect(rows.some((row) => row.includes("line 12"))).toBe(true)
  } finally { await m.done() }
})
