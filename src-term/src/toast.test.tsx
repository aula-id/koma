import { expect, test } from "bun:test"
import { act, Profiler, useEffect, useState } from "react"
import { testRender } from "@opentui/react/test-utils"
import { themeFor } from "./theme.ts"
import { Toast, toastLifetime, toastRows } from "./toast.tsx"

const theme = themeFor("dark")

test("notification countdown expires despite fresh payloads and callbacks", async () => {
  let dismissed = 0
  function Harness() {
    const [, refresh] = useState(0)
    useEffect(() => {
      const timer = setInterval(() => refresh((n) => n + 1), 50)
      return () => clearInterval(timer)
    }, [])
    const payload = ["info", "copied the transcript"]
    return <Toast id="copy-event" kind={payload[0]!} text={payload[1]!} theme={theme} onDismiss={() => { dismissed++ }} />
  }
  const view = await testRender(<Harness />, { width: 50, height: 6 })
  const advance = async (ms: number) => {
    await act(async () => { await new Promise((resolve) => setTimeout(resolve, ms)) })
    await act(async () => { await view.waitForVisualIdle() })
  }
  try {
    await act(async () => { await view.waitForVisualIdle() })
    expect(view.captureCharFrame()).toContain("3s [x]")
    await advance(1200)
    expect(view.captureCharFrame()).toContain("2s [x]")
    await advance(1000)
    expect(view.captureCharFrame()).toContain("1s [x]")
    await advance(1000)
    expect(view.captureCharFrame()).not.toContain("copied the transcript")
    expect(dismissed).toBe(1)
  } finally { await act(async () => { await view.dispose() }) }
})

test("clicking [x] dismisses immediately and an identical new event can appear", async () => {
  let dismissed = 0
  let notify = () => {}
  let refresh = () => {}
  function Harness() {
    const [id, setId] = useState(0)
    const [, setRefresh] = useState(0)
    notify = () => setId((n) => n + 1)
    refresh = () => setRefresh((n) => n + 1)
    return <Toast key={id} id={String(id)} kind="error" text="Connection interrupted" theme={theme} onDismiss={() => { dismissed++ }} />
  }
  const view = await testRender(<Harness />, { width: 50, height: 6 })
  try {
    await act(async () => { await view.waitForVisualIdle() })
    const lines = view.captureCharFrame().split("\n")
    const y = lines.findIndex((line) => line.includes("[x]"))
    await act(async () => { await view.mockMouse.click(lines[y]!.indexOf("[x]") + 1, y) })
    expect(dismissed).toBe(1)
    await act(async () => { await view.waitForVisualIdle() })
    expect(view.captureCharFrame()).not.toContain("Connection interrupted")
    await act(async () => { refresh(); await view.waitForVisualIdle() })
    expect(view.captureCharFrame()).not.toContain("Connection interrupted")
    await act(async () => { notify(); await view.waitForVisualIdle() })
    await act(async () => { await view.waitForVisualIdle() })
    expect(view.captureCharFrame()).toContain("Connection interrupted")
    expect(view.captureCharFrame()).toContain("6s [x]")
  } finally { await act(async () => { await view.dispose() }) }
})

test("error toasts live longer with length and are capped; info stays at three seconds", () => {
  expect(toastLifetime("info", "x".repeat(500))).toBe(3000)
  expect(toastLifetime("error", "short")).toBe(6000)
  expect(toastLifetime("error", "x".repeat(150))).toBe(9000)
  expect(toastLifetime("error", "x".repeat(2000))).toBe(20000)
})

test("a long body is clamped to three rows ending in an ellipsis", () => {
  const rows = toastRows("word ".repeat(80), 30)
  expect(rows.length).toBe(3)
  expect(rows[2]!.endsWith("\u2026")).toBe(true)
  expect(rows.every((row) => row.length <= 30)).toBe(true)
  expect(toastRows("one\n\ntwo", 30)).toEqual(["one", "two"])
})

test("a long error draws three rows and keeps the countdown", async () => {
  const view = await testRender(<Toast id="long" kind="error" text={"failure ".repeat(60)} theme={theme} />, { width: 50, height: 12 })
  try {
    await act(async () => { await view.waitForVisualIdle() })
    const frame = view.captureCharFrame()
    expect(frame.split("\n").filter((line) => line.includes("failure")).length).toBe(3)
    expect(frame).toContain("[x]")
    expect(frame).toContain("\u2026")
  } finally { await act(async () => { await view.dispose() }) }
})

test("the countdown pauses while the toast is hovered", async () => {
  const view = await testRender(<Toast id="hover" kind="info" text="hold on" theme={theme} />, { width: 50, height: 6 })
  const advance = async (ms: number) => {
    await act(async () => { await new Promise((resolve) => setTimeout(resolve, ms)) })
    await act(async () => { await view.waitForVisualIdle() })
  }
  try {
    await act(async () => { await view.waitForVisualIdle() })
    await act(async () => { await view.mockMouse.moveTo(5, 1) })
    await advance(3600)
    expect(view.captureCharFrame()).toContain("hold on")
    await act(async () => { await view.mockMouse.moveTo(40, 5) })
    await advance(3300)
    expect(view.captureCharFrame()).not.toContain("hold on")
  } finally { await act(async () => { await view.dispose() }) }
}, 15000)

test("the countdown commits once a second, not on every tick", async () => {
  let commits = 0
  const view = await testRender(<Profiler id="t" onRender={() => { commits++ }}><Toast id="rate" kind="info" text="steady" theme={theme} /></Profiler>, { width: 50, height: 6 })
  try {
    await act(async () => { await view.waitForVisualIdle() })
    const base = commits
    await act(async () => { await new Promise((resolve) => setTimeout(resolve, 2500)) })
    // Two second boundaries pass in 2.5 s; ten ticks of 100 ms would be far more.
    expect(commits - base).toBeLessThanOrEqual(4)
  } finally { await act(async () => { await view.dispose() }) }
})
