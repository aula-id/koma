import { expect, test } from "bun:test"
import { act } from "react"
import { testRender } from "@opentui/react/test-utils"
import { themeFor } from "../theme.ts"
import { AgentViewer, VIEWER_BYTES, VIEWER_LIVE_CHARS, VIEWER_MESSAGES, viewerTail } from "./subagents.tsx"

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
