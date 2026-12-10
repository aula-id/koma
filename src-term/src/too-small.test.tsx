import { expect, test } from "bun:test"
import { act, useEffect, useState } from "react"
import { useKeyboard } from "@opentui/react"
import { testRender } from "@opentui/react/test-utils"
import { TooNarrow, coverLeaves, useTooSmallGuard } from "./too-small.tsx"
import { themeFor } from "./theme.ts"

const theme = themeFor("dark")
let mounts = 0
let unmounts = 0
let seen: string[] = []
let setSmall: (value: boolean) => void = () => {}
let left = 0

function Screen() {
  useEffect(() => { mounts++; return () => { unmounts++ } }, [])
  useKeyboard((key) => { seen.push(key.name) })
  return <text>session body</text>
}

function Harness() {
  const [small, set] = useState(false)
  setSmall = set
  useTooSmallGuard(small, () => { left++ })
  return <box flexGrow={1} flexDirection="column" position="relative">
    <box flexGrow={1} flexDirection="column" visible={!small}><Screen key="s1" /></box>
    {small ? <TooNarrow theme={theme} width={40} /> : null}
  </box>
}

test("the cover keeps the screen mounted, swallows Enter and Esc, and leaves only on q or ctrl+c", async () => {
  mounts = 0; unmounts = 0; seen = []; left = 0
  const view = await testRender(<Harness />, { width: 60, height: 14, exitOnCtrlC: false } as never)
  const settle = async () => { for (let n = 0; n < 3; n++) await act(async () => { await view.waitForVisualIdle() }) }
  try {
    await settle()
    expect(view.captureCharFrame()).toContain("session body")
    await act(async () => { setSmall(true) }); await settle()
    const frame = view.captureCharFrame()
    expect(frame).toContain("Terminal too small")
    expect(frame).toContain("40 columns, need at least 50")
    expect(frame).toContain("Widen the window, or Quit (q · ctrl+c)")
    expect(frame).not.toContain("session body")
    await act(async () => { view.mockInput.pressEnter() }); await settle()
    await act(async () => { view.mockInput.pressEscape() }); await settle()
    await act(async () => { await view.mockInput.typeText("x") }); await settle()
    expect(left).toBe(0)
    expect(seen).toEqual([])
    await act(async () => { setSmall(false) }); await settle()
    expect(view.captureCharFrame()).toContain("session body")
    expect(mounts).toBe(1)
    expect(unmounts).toBe(0)
    await act(async () => { setSmall(true) }); await settle()
    await act(async () => { await view.mockInput.typeText("q") }); await settle()
    expect(left).toBe(1)
    await act(async () => { view.mockInput.pressKey("c", { ctrl: true }) }); await settle()
    expect(left).toBe(2)
  } finally { await act(async () => { await view.dispose() }) }
})

test("only q and ctrl+c leave the cover", () => {
  expect(coverLeaves({ name: "q" })).toBe(true)
  expect(coverLeaves({ name: "c", ctrl: true })).toBe(true)
  expect(coverLeaves({ name: "return" })).toBe(false)
  expect(coverLeaves({ name: "escape" })).toBe(false)
})
