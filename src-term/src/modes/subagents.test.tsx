import { expect, test } from "bun:test"
import { act, useState } from "react"
import { testRender } from "@opentui/react/test-utils"
import { themeFor } from "../theme.ts"
import { AgentViewer, panelHint, SubagentPanel, VIEWER_BYTES, VIEWER_LIVE_CHARS, VIEWER_MESSAGES, viewerTail } from "./subagents.tsx"

const theme = themeFor("koma" as never)
const msgs = (n: number, size = 5) => Array.from({ length: n }, (_, i) => ({ role: "assistant", content: `m${i}`.padEnd(size, ".") }))
const draw = async (agent: Record<string, unknown>, height = 120) => {
  const view = await testRender(<AgentViewer agent={agent} theme={theme} />, { width: 100, height })
  await act(async () => { await view.waitForVisualIdle() })
  const text = view.captureCharFrame()
  view.renderer.destroy()
  return text
}

test("viewerTail limits by count and bytes, keeps at least one", () => {
  expect(viewerTail(msgs(100), 40, 1e9)).toMatchObject({ from: 60 })
  expect(viewerTail(msgs(100), 40, 1e9).rows.length).toBe(40)
  const t = viewerTail(msgs(10, 100), 40, 250)
  expect(t.rows.length).toBe(2)
  expect(t.from).toBe(8)
  expect(viewerTail([{ content: "x".repeat(1000) }], 40, 10).rows.length).toBe(1)
  expect(viewerTail([], 40, 10)).toEqual({ from: 0, rows: [] })
})

test("500 messages mount only the tail with an earlier notice", async () => {
  const text = await draw({ name: "a", messages: msgs(500) })
  expect(text).toContain("… 460 earlier messages")
  expect(text).toContain("m499")
  expect(text).not.toContain("m0.")
  expect(VIEWER_MESSAGES).toBe(40)
})

test("messages_base counts toward the notice", async () => {
  const text = await draw({ name: "a", messages: msgs(3), messages_base: 7 })
  expect(text).toContain("… 7 earlier messages")
})

test("huge live_text is cut to its last chars", async () => {
  const live = "X".repeat(1_000_000 - VIEWER_LIVE_CHARS) + "a".repeat(VIEWER_LIVE_CHARS)
  const text = await draw({ name: "a", messages: [], live_text: live }, 40)
  expect(text).toContain("aaaa")
  expect(text).not.toContain("X")
  expect(VIEWER_LIVE_CHARS).toBe(64 * 1024)
  expect(VIEWER_BYTES).toBe(256 * 1024)
})

test("3 messages render fully without notice", async () => {
  const text = await draw({ name: "a", messages: msgs(3) })
  expect(text).toContain("m0")
  expect(text).toContain("m2")
  expect(text).not.toContain("earlier messages")
})

const settle = async (view: Awaited<ReturnType<typeof testRender>>) => {
  for (let i = 0; i < 3; i++) await act(async () => { await new Promise((r) => setTimeout(r, 30)); await view.renderOnce(); await view.waitForVisualIdle() })
}
const frame = async (node: React.ReactNode, width: number, height: number) => {
  const view = await testRender(node, { width, height })
  await act(async () => { await view.waitForVisualIdle() })
  return view
}

test("viewer keeps title and hint when the transcript is taller than the screen", async () => {
  const view = await frame(<AgentViewer agent={{ name: "a", label: "Worker", messages: msgs(40) }} theme={theme} />, 80, 18)
  const text = view.captureCharFrame()
  view.renderer.destroy()
  expect(text).toContain("Worker")
  expect(text).toContain("↑↓ pgup/pgdn scroll · home/end · esc back")
})

test("viewer opens at the bottom and the same instance follows new output", async () => {
  let setAgent!: (agent: Record<string, unknown>) => void
  function Harness() {
    const [agent, set] = useState<Record<string, unknown>>({ name: "a", messages: msgs(30) })
    setAgent = set
    return <AgentViewer agent={agent} theme={theme} />
  }
  const view = await frame(<Harness />, 80, 18)
  expect(view.captureCharFrame()).toContain("m29")
  await act(async () => { setAgent({ name: "a", messages: msgs(34) }); })
  await settle(view)
  expect(view.captureCharFrame()).toContain("m33")
  await act(async () => { view.mockInput.pressKey("HOME"); await view.waitForVisualIdle() })
  expect(view.captureCharFrame()).toContain("m0")
  await act(async () => { setAgent({ name: "a", messages: msgs(38) }) })
  await settle(view)
  expect(view.captureCharFrame()).toContain("m0")
  expect(view.captureCharFrame()).not.toContain("m37")
  await act(async () => { view.mockInput.pressKey("END"); await view.waitForVisualIdle() })
  await act(async () => { setAgent({ name: "a", messages: msgs(42) }) })
  await settle(view)
  expect(view.captureCharFrame()).toContain("m41")
  view.renderer.destroy()
})

test("home and end move the viewer", async () => {
  const view = await frame(<AgentViewer agent={{ name: "a", messages: msgs(30) }} theme={theme} />, 80, 18)
  await act(async () => { view.mockInput.pressKey("HOME"); await view.waitForVisualIdle() })
  expect(view.captureCharFrame()).toContain("m0")
  await act(async () => { view.mockInput.pressKey("END"); await view.waitForVisualIdle() })
  expect(view.captureCharFrame()).toContain("m29")
  view.renderer.destroy()
})

test("panel footer is built from the selected row", () => {
  expect(panelHint(undefined, false)).toBe(" ↑↓ · esc close")
  expect(panelHint({ status: "done" }, false)).toBe(" ↑↓ · enter view · esc close")
  expect(panelHint({ status: "running" }, false)).toBe(" ↑↓ · enter view · ctrl+b background · ctrl+x kill · esc close")
  expect(panelHint({ status: "running", detached: true }, false)).toBe(" ↑↓ · enter view · ctrl+x kill · esc close")
  expect(panelHint({ status: "running", label: "Fix" }, true)).toBe(" kill Fix? enter confirm · esc cancel")
})

test("panel shows status at 50 cols, queued as a count, and a single empty text", async () => {
  const agents = [{ label: "Researcher with a long name", status: "running" }]
  let view = await frame(<SubagentPanel agents={agents} pending={[{ agent_name: "q1" }, { agent_name: "q2" }]} selected={0} theme={theme} onMove={() => {}} />, 50, 14)
  let text = view.captureCharFrame()
  view.renderer.destroy()
  expect(text).toContain("running")
  expect(text).toContain("+2 queued")
  expect(text).not.toContain("q1")
  view = await frame(<SubagentPanel agents={[]} pending={[]} selected={0} theme={theme} onMove={() => {}} />, 80, 14)
  text = view.captureCharFrame()
  view.renderer.destroy()
  expect(text.split("No sub-agents yet").length - 1).toBe(1)
  expect(text).not.toContain("Nothing here yet")
})

test("panel footer fits narrow widths by dropping segments, never cutting a word", async () => {
  const running = { label: "Fixer", status: "running" }
  expect(panelHint(running, false, 48)).toBe(" ↑↓ · enter view · ctrl+x kill · esc close")
  expect(panelHint(running, false, 30)).toBe(" ↑↓ · ctrl+x kill · esc close")
  expect(panelHint(running, false, 12)).toBe(" esc close")
  expect(panelHint({ label: "x".repeat(60), status: "running" }, true, 48).length).toBeLessThanOrEqual(48)
  expect(panelHint({ label: "x".repeat(60), status: "running" }, true, 48)).toContain("esc cancel")
  const view = await frame(<SubagentPanel agents={[running]} pending={[]} selected={0} theme={theme} onMove={() => {}} />, 50, 14)
  const text = view.captureCharFrame()
  view.renderer.destroy()
  expect(text).toContain("esc close")
  expect(text).not.toMatch(/ctrl\+x ki(?!ll)/)
})
