import { expect, test, beforeEach, afterEach } from "bun:test"
import { act, useMemo } from "react"
import { SyntaxStyle } from "@opentui/core"
import { useRenderer } from "@opentui/react"
import { testRender } from "@opentui/react/test-utils"
import { COMPOSER_TIPS, Chat, nextTipCount, Tips, TIP_PAUSE_MS, TIP_STEP_CHARS, TIP_STEP_MS, tipReveal } from "./chat.tsx"
import { fold } from "./protocol.ts"
import { themeFor } from "./theme.ts"
import { withTips } from "./tips-test-helper.ts"

// These tests look at the tips line, which is off unless /tips turned it on.
let restoreTips = () => {}
beforeEach(() => { restoreTips = withTips(true) })
afterEach(() => restoreTips())

test("composer tips start with help and reveal one step at a time", () => {
  expect(COMPOSER_TIPS[0]).toContain("/help")
  expect(COMPOSER_TIPS.some((tip) => tip.includes("Shift+Tab"))).toBe(true)
  expect(COMPOSER_TIPS.length).toBe(35)
  expect(COMPOSER_TIPS).toContain("Ctrl+End, or End on an empty prompt, returns to the newest message")
  expect(COMPOSER_TIPS).toContain("PgUp and PgDn scroll the conversation")
  // Editor keys that work are shown (INPUT-05..08).
  expect(COMPOSER_TIPS).toContain("Ctrl+Z undoes")
  expect(COMPOSER_TIPS).toContain("Shift+Enter, Ctrl+J, or \\ then Enter starts a new line")
  expect(COMPOSER_TIPS).toContain("Home and End move within a line; Ctrl+Home goes to the top")
  expect(COMPOSER_TIPS).toContain("Ctrl+Y puts back what Ctrl+U, Ctrl+K, or Ctrl+W cut")
  expect(COMPOSER_TIPS.some((tip) => tip.includes("$"))).toBe(false)
  expect(tipReveal("/help lists commands", 5, 40)).toBe("/help")
  expect(tipReveal("/help lists commands", 100, 6)).toBe("/help…")
  expect(tipReveal(COMPOSER_TIPS[0] ?? "", 2, 80)).toBe("/h")
  expect((COMPOSER_TIPS[0] ?? "").length).toBeGreaterThan(2)
})

test("a composer tip keeps typing past the first character", async () => {
  const theme = themeFor("dark")
  const snapshot = fold(null, { Snapshot: {
    foreground_id: "s",
    sessions: [{ id: "s", name: "S", messages: [] }],
    global: { mode: "Chat", palette: "dark", input: "" },
  } })!
  function Harness() {
    const renderer = useRenderer()
    const style = useMemo(() => SyntaxStyle.fromStyles({}, renderer.nativeScene), [renderer])
    return <Chat snap={snapshot} theme={theme} syntaxStyle={style} focused send={() => {}} sendTracked={async () => "ack"} onFlushError={() => {}} />
  }
  const view = await testRender(<Harness />, { width: 80, height: 24 })
  try {
    await act(async () => { await view.waitForVisualIdle() })
    for (let step = 0; step < 8; step++) {
      await act(async () => { await new Promise((resolve) => setTimeout(resolve, 25)) })
    }
    expect(view.captureCharFrame()).toContain("/help")
  } finally {
    await act(async () => { await view.dispose() })
  }
})

/** Milliseconds until a tip of `length` characters is fully typed. */
function revealMs(length: number): number {
  let count = 0
  let ms = 0
  while (count < length) {
    count = nextTipCount(count, length)
    ms += TIP_STEP_MS
  }
  return ms
}

test("a tip types at the old speed in half the steps and ends exactly at its length", () => {
  expect(TIP_STEP_CHARS).toBe(2)
  expect(TIP_STEP_MS).toBe(36)
  expect(TIP_PAUSE_MS).toBe(3000)
  // The same speed as one character every 18 ms, within one step.
  for (const tip of COMPOSER_TIPS) {
    const length = [...tip].length
    expect(Math.abs(revealMs(length) - length * 18)).toBeLessThan(TIP_STEP_MS)
  }
  // An odd-length tip stops at its length, not one past it.
  expect(nextTipCount(4, 5)).toBe(5)
  expect(nextTipCount(5, 5)).toBe(5)
  expect(nextTipCount(0, 5)).toBe(2)
  expect(revealMs(5)).toBe(3 * TIP_STEP_MS)
})

test("a tip is typed in about its old time and the next starts after the pause", async () => {
  const theme = themeFor("dark")
  const tips = ["abcdefg", "XYZ"]
  const view = await testRender(<Tips theme={theme} width={60} tips={tips} />, { width: 60, height: 3 })
  const shown = async () => {
    await act(async () => { await view.waitForVisualIdle() })
    const line = view.captureCharFrame().split("\n").find((row) => row.includes("Tips:")) ?? ""
    return line.slice(line.indexOf("Tips:") + 6).replace(/[\s▍]+$/, "")
  }
  try {
    const start = performance.now()
    await act(async () => { await Bun.sleep(TIP_STEP_MS + 10) })
    const early = await shown()
    expect(early.length % 2).toBe(0)
    expect("abcdefg".startsWith(early)).toBe(true)
    // Seven characters: 4 steps (144 ms) against 126 ms before; allow scheduling slack.
    while ((await shown()) !== "abcdefg" && performance.now() - start < 1000) await act(async () => { await Bun.sleep(5) })
    expect(await shown()).toBe("abcdefg")
    expect(performance.now() - start).toBeLessThan(revealMs(7) + 250)
    const typed = performance.now()
    await act(async () => { await Bun.sleep(TIP_PAUSE_MS - 300) })
    expect(await shown()).toBe("abcdefg")
    while (!(await shown()).startsWith("X") && performance.now() - typed < TIP_PAUSE_MS + 1000) await act(async () => { await Bun.sleep(10) })
    expect(performance.now() - typed).toBeGreaterThanOrEqual(TIP_PAUSE_MS - 50)
    while ((await shown()) !== "XYZ" && performance.now() - typed < TIP_PAUSE_MS + 1500) await act(async () => { await Bun.sleep(5) })
    expect(await shown()).toBe("XYZ")
  } finally {
    await act(async () => { await view.dispose() })
  }
}, 10_000)
