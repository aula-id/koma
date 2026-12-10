import { expect, test } from "bun:test"
import { act, useState } from "react"
import { testRender } from "@opentui/react/test-utils"
import { CodeRenderable, type Renderable } from "@opentui/core"
import { themeFor } from "../theme.ts"
import { AgentViewer, latestLine, panelHint, plainLine, viewerHint, SubagentPanel, VIEWER_BYTES, VIEWER_LIVE_CHARS, VIEWER_MESSAGES, viewerTail } from "./subagents.tsx"

const theme = themeFor("koma" as never)
const msgs = (n: number, size = 5) => Array.from({ length: n }, (_, i) => ({ role: "assistant", content: `m${i}`.padEnd(size, ".") }))
type View = Awaited<ReturnType<typeof testRender>>
/** Markdown paints after the highlighter answers; wait for every code block before reading. */
const idle = async (view: View) => {
  for (let i = 0; i < 3; i++) {
    await act(async () => {
      const wait = async (node: Renderable): Promise<void> => {
        if (node instanceof CodeRenderable) await node.highlightingDone
        await Promise.all(node.getChildren().map(wait))
      }
      await view.renderOnce()
      await wait(view.renderer.root)
      await new Promise((r) => setTimeout(r, 20))
      await view.renderOnce()
      await view.waitForVisualIdle()
    })
  }
}
const draw = async (agent: Record<string, unknown>, height = 120) => {
  const view = await testRender(<AgentViewer agent={agent} theme={theme} />, { width: 100, height })
  await idle(view)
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

const settle = idle
const frame = async (node: React.ReactNode, width: number, height: number) => {
  const view = await testRender(node, { width, height })
  await idle(view)
  return view
}

test("viewer keeps title and hint when the transcript is taller than the screen", async () => {
  const view = await frame(<AgentViewer agent={{ name: "a", label: "Worker", messages: msgs(40) }} theme={theme} />, 80, 18)
  const text = view.captureCharFrame()
  view.renderer.destroy()
  expect(text).toContain("Worker")
  expect(text).toContain("Scroll (↑↓/pgup/pgdn) · Top/End (home/end) · Back (esc)")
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
  await act(async () => { view.mockInput.pressKey("HOME") }); await idle(view)
  expect(view.captureCharFrame()).toContain("m0")
  await act(async () => { setAgent({ name: "a", messages: msgs(38) }) })
  await settle(view)
  expect(view.captureCharFrame()).toContain("m0")
  expect(view.captureCharFrame()).not.toContain("m37")
  await act(async () => { view.mockInput.pressKey("END") }); await idle(view)
  await act(async () => { setAgent({ name: "a", messages: msgs(42) }) })
  await settle(view)
  expect(view.captureCharFrame()).toContain("m41")
  view.renderer.destroy()
})

test("home and end move the viewer", async () => {
  const view = await frame(<AgentViewer agent={{ name: "a", messages: msgs(30) }} theme={theme} />, 80, 18)
  await act(async () => { view.mockInput.pressKey("HOME") }); await idle(view)
  expect(view.captureCharFrame()).toContain("m0")
  await act(async () => { view.mockInput.pressKey("END") }); await idle(view)
  expect(view.captureCharFrame()).toContain("m29")
  view.renderer.destroy()
})

test("panel footer is built from the selected row", () => {
  expect(panelHint(undefined, false)).toBe(" Move (↑↓) · Close (esc)")
  expect(panelHint({ status: "done" }, false)).toBe(" Move (↑↓) · View (enter) · Close (esc)")
  expect(panelHint({ status: "running" }, false)).toBe(" Move (↑↓) · View (enter) · Background (ctrl+b) · Kill (ctrl+x) · Close (esc)")
  expect(panelHint({ status: "running", detached: true }, false)).toBe(" Move (↑↓) · View (enter) · Kill (ctrl+x) · Close (esc)")
  expect(panelHint({ status: "running", label: "Fix" }, true)).toBe(" Kill Fix? Confirm (enter) · Cancel (esc)")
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
  expect(panelHint(running, false, 60)).toBe(" Move (↑↓) · View (enter) · Kill (ctrl+x) · Close (esc)")
  expect(panelHint(running, false, 40)).toBe(" Move (↑↓) · Kill (ctrl+x) · Close (esc)")
  expect(panelHint(running, false, 28)).toBe(" Kill (ctrl+x) · Close (esc)")
  expect(panelHint(running, false, 12)).toBe(" Close (esc)")
  expect(panelHint({ label: "x".repeat(60), status: "running" }, true, 48).length).toBeLessThanOrEqual(48)
  expect(panelHint({ label: "x".repeat(60), status: "running" }, true, 48)).toContain("Cancel (esc)")
  expect(panelHint({ label: "x".repeat(60), status: "running" }, true, 20)).toBe(" Cancel (esc)")
  const view = await frame(<SubagentPanel agents={[running]} pending={[]} selected={0} theme={theme} onMove={() => {}} />, 50, 14)
  const text = view.captureCharFrame()
  view.renderer.destroy()
  expect(text).toContain("Close (esc)")
  expect(text).not.toMatch(/Kill \(ctrl\+x(?!\))/)
})

test("latestLine keeps the newest line as plain text", () => {
  expect(plainLine("- `src/frame.ts` defines `settle`")).toBe("src/frame.ts defines settle")
  expect(plainLine("## **Bold** [link](http://x)")).toBe("Bold link")
  expect(latestLine("Findings:\n\n- `a.ts` one\n- `b.ts` two\n\n")).toBe("b.ts two")
  expect(latestLine("")).toBe("")
})

test("panel prefers the daemon's latest line, keeps the row for finished agents, and keeps its height", async () => {
  const draw = async (agent: Record<string, unknown>) => {
    const view = await frame(<SubagentPanel agents={[agent]} pending={[]} selected={0} theme={theme} onMove={() => {}} />, 80, 24)
    await settle(view)
    const text = view.captureCharFrame()
    view.renderer.destroy()
    return text
  }
  const running = await draw({ label: "R", status: "running", live_text: "head only", latest: "newest line from daemon" })
  expect(running).toContain("Latest newest line from daemon")
  const done = await draw({ label: "R", status: "done", live_text: "", latest: "newest line from daemon" })
  expect(done).toContain("Latest newest line from daemon")
  const empty = await draw({ label: "R", status: "done" })
  expect(empty).toContain("Latest No output yet")
  const box = (t: string) => t.split("\n").findIndex((r) => r.includes("\u2570"))
  expect(box(done)).toBe(box(running))
  expect(box(empty)).toBe(box(running))
})

test("panel detail is labelled one-line rows, cut with an ellipsis, without a second status", async () => {
  const agent = { label: "Researcher", status: "running", live_text: "Sub-agent findings so far:\n\n- `src/frame.ts` defines `settle` and a very long explanation that cannot fit in the detail column at all" }
  const view = await frame(<SubagentPanel agents={[agent]} pending={[]} selected={0} theme={theme} onMove={() => {}} />, 80, 24)
  await settle(view)
  const text = view.captureCharFrame()
  view.renderer.destroy()
  const rows = text.split("\n")
  expect(text.split("running").length - 1).toBe(1)
  expect(text).toContain("Mode   attached")
  const latest = rows.find((r) => r.includes("Latest"))!
  expect(latest).toContain("src/frame.ts defines settle")
  expect(latest).toContain("…")
  expect(text).not.toContain("`")
  // Sized to content: one agent, two detail rows, border and hint.
  const top = rows.findIndex((r) => r.includes("sub-agents"))
  const bottom = rows.findIndex((r, i) => i > top && r.includes("╰"))
  expect(bottom - top + 1).toBe(5)
})

test("viewer frames the agent, collapses the system prompt and renders markdown", async () => {
  const agent = {
    name: "explore", label: "Map the repo", status: "done",
    messages: [
      { role: "system", content: "You are a sub-agent.\n\n        Your final message IS your report." },
      { role: "user", content: "List **files** as typed" },
      { role: "assistant", content: "# Reporting back\n\n- `src/frame.ts` defines `settle`" },
    ],
  }
  const text = await draw(agent, 40)
  expect(text).toContain("Map the repo · done")
  expect(text).toContain("╭")
  expect(text).toContain("▸ system prompt")
  expect(text).not.toContain("Your final message IS")
  expect(text).toContain("List **files** as typed")
  expect(text).toContain("Reporting back")
  expect(text).not.toContain("# Reporting back")
  expect(text).not.toContain("`src/frame.ts`")
  expect(text).toContain("src/frame.ts")
  expect(text).not.toMatch(/^\s*(user|assistant)\s*$/m)
})

test("viewer hint drops Top/End first and keeps Back", () => {
  expect(viewerHint()).toBe(" Scroll (↑↓/pgup/pgdn) · Top/End (home/end) · Back (esc)")
  expect(viewerHint(40)).toBe(" Scroll (↑↓/pgup/pgdn) · Back (esc)")
  expect(viewerHint(14)).toBe(" Back (esc)")
})

test("a finished agent shows its last reply line when live text is gone", async () => {
  const agent = { label: "Done one", status: "done", live_text: "", messages: [{ role: "assistant", content: "Report:\n\n- `a.ts` is the entry" }] }
  const view = await frame(<SubagentPanel agents={[agent]} pending={[]} selected={0} theme={theme} onMove={() => {}} />, 80, 24)
  const text = view.captureCharFrame()
  view.renderer.destroy()
  expect(text).toContain("Latest a.ts is the entry")
})

test("a running viewer streams live text through markdown and names the state", async () => {
  const text = await draw({ name: "explore", label: "Map", status: "running", messages: [{ role: "user", content: "go" }], live_text: "Findings:\n\n- `src/frame.ts` defines `settle`\n" }, 30)
  expect(text).toContain("Map · running")
  expect(text).toContain("src/frame.ts defines settle")
  expect(text).not.toContain("`")
  // Right padding: nothing touches the right border.
  for (const row of text.split("\n").filter((r) => r.startsWith("│"))) expect(row.at(-2)).toBe(" ")
})
