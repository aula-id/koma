import { expect, test, beforeEach, afterEach } from "bun:test"
import { act, useMemo, useState } from "react"
import { CodeRenderable, ScrollBoxRenderable, SyntaxStyle, rgbToHex, type Renderable } from "@opentui/core"
import { useRenderer } from "@opentui/react"
import { testRender } from "@opentui/react/test-utils"
import { Chat, backgroundAgentId, emptySessionLine, paletteHint, sessionTitle } from "./chat.tsx"
import { fold, type ChatMessage, type Snapshot } from "./protocol.ts"
import { syntaxStyles } from "./syntax.ts"
import { themeFor } from "./theme.ts"
import { withTips } from "./tips-test-helper.ts"

// These tests look at the tips line, which is off unless /tips turned it on.
let restoreTips = () => {}
beforeEach(() => { restoreTips = withTips(true) })
afterEach(() => restoreTips())

const theme = themeFor("dark")

function snapOf(messages: ChatMessage[], session: Record<string, unknown> = {}, global: Record<string, unknown> = {}): Snapshot {
  return fold(null, { Snapshot: {
    foreground_id: "s",
    sessions: [{ id: "s", name: "S", cwd: "/work/app", messages, resolved_model_id: "claude-sonnet-4-5", ...session }],
    global: { mode: "Chat", palette: "dark", input: "", cursor: 0, status: "ready", current_version: "0.4.5", command_palette: [], file_palette: [], ...global },
  } })!
}

/** Turns whose answers are taller than a viewport, so a prompt can scroll halfway out. */
function tallTurns(count: number): ChatMessage[] {
  return Array.from({ length: count }, (_, i): ChatMessage[] => [
    { role: "user", content: `question number ${i}` },
    { role: "assistant", content: Array.from({ length: 30 }, (_, line) => `answer ${i} line ${line}`).join("\n\n") },
  ]).flat()
}

const find = (node: Renderable): ScrollBoxRenderable | undefined =>
  node instanceof ScrollBoxRenderable ? node : node.getChildren().map(find).find(Boolean)

/** The chat inside the root's two-column padding. */
async function mount(initial: Snapshot, width: number, height: number) {
  function Harness() {
    const renderer = useRenderer()
    const style = useMemo(() => SyntaxStyle.fromStyles(syntaxStyles(theme), renderer.nativeScene), [renderer])
    const [snap] = useState(initial)
    const handlers = useMemo(() => ({ send: () => {}, sendTracked: () => Promise.resolve("ack") }), [])
    return (
      <box flexDirection="column" flexGrow={1} paddingLeft={2} paddingRight={2}>
        <Chat snap={snap} theme={theme} syntaxStyle={style} focused send={handlers.send} sendTracked={handlers.sendTracked} onFlushError={() => {}} />
      </box>
    )
  }
  const view = await testRender(<Harness />, { width, height })
  const wait = async (ms: number) => { await act(async () => { await new Promise((resolve) => setTimeout(resolve, ms)) }) }
  const settle = async (passes = 3) => {
    for (let i = 0; i < passes; i++) { await wait(30); await act(async () => { await view.waitForVisualIdle() }) }
    await act(async () => {
      const highlight = async (node: Renderable): Promise<void> => {
        if (node instanceof CodeRenderable) await node.highlightingDone
        await Promise.all(node.getChildren().map(highlight))
      }
      await highlight(view.renderer.root)
      await view.waitForVisualIdle()
    })
  }
  await settle()
  // The sticky prompt is measured on a 150 ms timer.
  await wait(200)
  await settle()
  const rows = () => view.captureCharFrame().split("\n")
  /** The first column on `row` painted with background `hex`, or -1. */
  const bgColumn = (row: number, hex: string) => {
    let x = 0
    for (const span of view.captureSpans().lines[row]?.spans ?? []) {
      if (rgbToHex(span.bg) === hex) return x
      x += span.width
    }
    return -1
  }
  /** The last column on `row` painted with background `hex`, or -1. */
  const bgEnd = (row: number, hex: string) => {
    let x = 0
    let end = -1
    for (const span of view.captureSpans().lines[row]?.spans ?? []) {
      if (rgbToHex(span.bg) === hex) end = x + span.width - 1
      x += span.width
    }
    return end
  }
  const scrollTo = async (top: number) => {
    await act(async () => { find(view.renderer.root)!.scrollTop = top })
    await wait(200)
    await settle()
  }
  const done = async () => { await act(async () => { await view.dispose() }) }
  return { view, rows, settle, wait, bgColumn, bgEnd, scrollTo, box: () => find(view.renderer.root)!, done }
}

for (const [width, height] of [[120, 45], [80, 24]] as const) {
  test(`the sticky row names the turn being read and only once its band text is gone / ${width}x${height}`, async () => {
    const m = await mount(snapOf(tallTurns(4)), width, height)
    try {
      const box = m.box()
      await m.scrollTo(0)
      // Content rows: the scrollbox starts at the chat's top padding row (1).
      const contentTop = box.y
      const at = m.rows().findIndex((row) => row.includes("question number 0"))
      expect(at).toBe(contentTop + 1)
      const inlineBar = m.bgColumn(at, theme.accent)
      const inlineText = m.rows()[at]!.indexOf("question number 0")
      const inlineEnd = m.bgEnd(at, theme.panel)
      // The second prompt's band (pad, text, pad) in content coordinates.
      const root = box.getChildren()[0]!
      const second = root.getChildren().find((turn) => String(turn.id) === "turn-2")!
      const bandTop = second.y - root.y
      const count = (rows: string[], text: string) => rows.filter((row) => row.includes(text)).length

      // Rows of the older turn show under the sticky row: it still names that turn.
      await m.scrollTo(bandTop - 3)
      let rows = m.rows()
      expect(rows[contentTop]).toContain("question number 0")
      expect(rows[contentTop + 4]).toContain("question number 1")

      // Under the sticky row only the older turn's gap would be left: no sticky names hidden rows.
      for (const above of [2, 1]) {
        await m.scrollTo(bandTop - above)
        rows = m.rows()
        expect(rows.join("\n")).not.toContain("question number 0")
        expect(rows[contentTop + above + 1]).toContain("question number 1")
      }

      // The band's top padding at the top row: the band labels itself, nothing stacks on it.
      await m.scrollTo(bandTop)
      rows = m.rows()
      expect(rows.join("\n")).not.toContain("question number 0")
      expect(count(rows, "question number 1")).toBe(1)
      expect(rows[contentTop + 1]).toContain("question number 1")

      // The band's text on the top row: still the band itself.
      await m.scrollTo(bandTop + 1)
      rows = m.rows()
      expect(rows.join("\n")).not.toContain("question number 0")
      expect(count(rows, "question number 1")).toBe(1)
      expect(rows[contentTop]).toContain("question number 1")
      expect(m.bgColumn(contentTop + 1, theme.panel)).toBe(inlineBar + 1)

      // The band's text is gone: the sticky takes its last row, so no sliver shows under it.
      await m.scrollTo(bandTop + 2)
      rows = m.rows()
      expect(rows[contentTop]).toContain("question number 1")
      expect(count(rows, "question number 1")).toBe(1)
      expect(rows.join("\n")).not.toContain("question number 0")
      // Same grid as the inline band: bar column and colour, text column, right edge.
      expect(m.bgColumn(contentTop, theme.accent)).toBe(inlineBar)
      expect(rows[contentTop]!.indexOf("question number 1")).toBe(inlineText)
      expect(m.bgEnd(contentTop, theme.panel)).toBe(inlineEnd)
      // Height 1 and nothing of the band below it (the scrollbar track right of the grid aside).
      expect(m.bgColumn(contentTop + 1, theme.panel)).not.toBe(inlineBar + 1)
      expect(m.bgColumn(contentTop + 1, theme.accent)).not.toBe(inlineBar)
    } finally { await m.done() }
  })
}

test("the sticky row is cut with an ellipsis on one line / 80x24", async () => {
  const long = `${"a very long prompt that keeps going ".repeat(4)}\nsecond line`
  const messages: ChatMessage[] = [
    { role: "user", content: long },
    { role: "assistant", content: Array.from({ length: 40 }, (_, line) => `answer line ${line}`).join("\n\n") },
  ]
  const m = await mount(snapOf(messages), 80, 24)
  try {
    await m.scrollTo(20)
    const top = m.box().y
    const row = m.rows()[top]!
    expect(row).toContain("a very long prompt")
    expect(row.trimEnd()).toMatch(/…$/)
    expect(m.rows()[top + 1]).not.toContain("second line")
  } finally { await m.done() }
})

test("Latest sits in the status row between mode and model, and the transcript keeps every row / 80x24", async () => {
  const code = Array.from({ length: 40 }, (_, i) => `let value${i} = ${i};`).join("\n")
  const messages: ChatMessage[] = [
    { role: "user", content: "show code" },
    { role: "assistant", content: `Here:\n\n\`\`\`rust\n${code}\n\`\`\`\n\nDone.` },
  ]
  const m = await mount(snapOf(messages), 80, 24)
  try {
    const before = m.rows().findIndex((row) => row.includes("Koma"))
    // Wheel up into the middle of the frame: the reader no longer follows.
    const box = m.box()
    for (let i = 0; i < 4; i++) await act(async () => { await m.view.mockMouse.scroll(box.x + 4, box.y + 4, "up") })
    await m.wait(200)
    await m.settle()
    const rows = m.rows()
    const hint = rows.findIndex((row) => row.includes("Latest ↓ (end)"))
    // The hint is on the status row, which did not move: the transcript gave up no row for it.
    expect(rows[hint]).toContain("Koma")
    expect(hint).toBe(before)
    const row = rows[hint]!
    const at = row.indexOf("Latest")
    const mode = row.indexOf("|")
    const modelAt = row.trimEnd().lastIndexOf(" ") + 1
    expect(at).toBeGreaterThan(mode + 4)
    expect(at + "Latest ↓ (end)".length).toBeLessThan(modelAt)
    // Roughly centred on the 80-column row.
    expect(Math.abs(at + 7 - 40)).toBeLessThanOrEqual(3)
    // The transcript's last row keeps the frame's right border.
    const last = rows.slice(0, hint).reverse().find((r) => r.includes("│"))!
    expect(last.lastIndexOf("│")).toBeGreaterThan(70)
  } finally { await m.done() }
})

test("a slash palette with two matches is four rows tall and names its keys / 80x24", async () => {
  const command_palette = [{ name: "/settings", desc: "Open settings" }, { name: "/security", desc: "Security console" }]
  const m = await mount(snapOf(tallTurns(2), {}, { input: "/se", cursor: 3, command_palette, palette_sel: 0 }), 80, 24)
  try {
    const rows = m.rows()
    const top = rows.findIndex((row) => row.includes("╭") && row.includes("commands"))
    expect(top).toBeGreaterThan(0)
    expect(rows[top + 1]).toContain("/settings")
    expect(rows[top + 2]).toContain("/security")
    expect(rows[top + 3]).toMatch(/╰─+╯/)
    // The tips row gives way to the popup's keys; at 80 columns paging drops first.
    expect(rows[top - 1]).toContain("Run (enter) · Complete (tab) · Select (↑↓) · Close (esc)")
    expect(rows.join("\n")).not.toContain("Tips:")
  } finally { await m.done() }
})

test("palette descriptions start in one column", async () => {
  const command_palette = [
    { name: "/new", desc: "Spawn a session" },
    { name: "/resume remote", desc: "Resume a remote session" },
    { name: "/help", desc: "List commands" },
  ]
  const m = await mount(snapOf([], {}, { input: "/", cursor: 1, command_palette, palette_sel: 0 }), 80, 24)
  try {
    const rows = m.rows()
    const columns = ["Spawn a session", "Resume a remote session", "List commands"].map((text) => rows.find((row) => row.includes(text))!.indexOf(text))
    expect(new Set(columns).size).toBe(1)
  } finally { await m.done() }
})

test("the palette hint drops paging first and keeps Close (esc)", () => {
  expect(paletteHint(120)).toBe("Run (enter) · Complete (tab) · Select (↑↓) · Page (pgup/pgdn) · Close (esc)")
  expect(paletteHint(80)).toBe("Run (enter) · Complete (tab) · Select (↑↓) · Close (esc)")
  expect(paletteHint(60)).toBe("Run (enter) · Complete (tab) · Close (esc)")
  expect(paletteHint(40)).toBe("Run (enter) · Close (esc)")
  expect(paletteHint(26)).toBe("Close (esc)")
  expect(paletteHint(80, true)).toContain("Pick (enter)")
})

test("an unnamed session is titled briefly and its cwd loses its head", () => {
  const uuid = "68a41f4f-f4e6-481f-b2a8-a1e043e71f7f"
  expect(sessionTitle({ id: uuid, name: uuid, messages: [] })).toBe("new session")
  expect(sessionTitle({ id: uuid, name: uuid, messages: [{ role: "user", content: "hi" }] })).toBe("68a41f4f")
  expect(sessionTitle({ id: uuid, name: "frame scheduler", messages: [] })).toBe("frame scheduler")
  const cwd = "/private/tmp/claude-501/s/757826880506/scratchpad/vqa/world/project"
  const line = emptySessionLine(cwd, 73)
  expect(line.startsWith("New session in …")).toBe(true)
  expect(line.endsWith("vqa/world/project")).toBe(true)
  expect([...line].length).toBe(73)
  expect(emptySessionLine("/work/app", 73)).toBe("New session in /work/app")
})

test("a new session's composer title and cwd line fit at 80 columns", async () => {
  const uuid = "68a41f4f-f4e6-481f-b2a8-a1e043e71f7f"
  const cwd = "/private/tmp/claude-501/s/757826880506/scratchpad/vqa/world/project"
  const m = await mount(snapOf([], { id: uuid, name: uuid, cwd }, {}), 80, 24)
  try {
    const frame = m.rows().join("\n")
    expect(frame).not.toContain(uuid)
    expect(frame).toContain(" new session ")
    const line = m.rows().find((row) => row.includes("New session in"))!
    expect(line).toContain("…")
    expect(line).toContain("world/project")
  } finally { await m.done() }
})

test("a background task card reads running until its sub-agent finishes", async () => {
  const call = { id: "c1", type: "function", function: { name: "task", arguments: JSON.stringify({ agent: "explore", prompt: "map", run_in_background: true }) } }
  const messages: ChatMessage[] = [
    { role: "user", content: "::subagent map the repo" },
    { role: "assistant", content: "Delegating.", tool_calls: [call] } as ChatMessage,
    { role: "tool", content: "started background sub-agent #3 (explore). It runs on its own.", tool_call_id: "c1" } as ChatMessage,
    { role: "assistant", content: "Waiting." },
  ]
  expect(backgroundAgentId(messages[2])).toBe(3)
  expect(backgroundAgentId({ role: "tool", content: "ok" })).toBeNull()
  const running = await mount(snapOf(messages, { subagents: [{ id: 3, name: "explore", label: "explore", status: "running", steps: 1, transcript: [], messages: [] }] }), 80, 24)
  try {
    const row = running.rows().find((line) => line.includes("task"))!
    expect(row).toContain("running in background")
    expect(row).not.toContain("✓")
  } finally { await running.done() }
  const finished = await mount(snapOf(messages, { subagents: [{ id: 3, name: "explore", label: "explore", status: "done", steps: 4, transcript: [], messages: [] }] }), 80, 24)
  try {
    const row = finished.rows().find((line) => line.includes("task"))!
    expect(row).toContain("✓")
    expect(row).not.toContain("running in background")
  } finally { await finished.done() }
})

test("a paste-only prompt is drawn in a user band", async () => {
  const messages: ChatMessage[] = [
    { role: "user", content: "", attachments: [{ kind: "pasted_text", marker_n: 1, rel_path: "pastes/1.txt" }] } as ChatMessage,
    { role: "assistant", content: "Got it." },
  ]
  const m = await mount(snapOf(messages), 80, 24)
  try {
    const rows = m.rows()
    const at = rows.findIndex((row) => row.includes("Pasted Text #1"))
    expect(at).toBeGreaterThan(0)
    // The accent bar runs beside the chip, on the band's panel.
    expect(m.bgColumn(at, theme.accent)).toBe(3)
    expect(m.bgColumn(at, theme.panel)).toBeGreaterThan(3)
  } finally { await m.done() }
})
