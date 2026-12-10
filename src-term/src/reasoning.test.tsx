import { expect, test } from "bun:test"
import { act, useMemo, useState } from "react"
import { SyntaxStyle } from "@opentui/core"
import { useRenderer } from "@opentui/react"
import { testRender } from "@opentui/react/test-utils"
import { Reasoning, reasoningTail } from "./chat.tsx"
import { themeFor } from "./theme.ts"

const theme = themeFor("dark")

async function mount(text: string, opts: { boxWidth?: number; streaming: boolean; defaultOpen: boolean }) {
  let setStreaming: (v: boolean) => void = () => {}
  function Harness() {
    const renderer = useRenderer()
    const style = useMemo(() => SyntaxStyle.fromStyles({}, renderer.nativeScene), [renderer])
    const [streaming, set] = useState(opts.streaming)
    setStreaming = set
    return (
      <box width={opts.boxWidth} flexDirection="column">
        <Reasoning text={text} theme={theme} syntaxStyle={style} defaultOpen={opts.defaultOpen} streaming={streaming} />
      </box>
    )
  }
  const view = await testRender(<Harness />, { width: 100, height: 20 })
  const settle = async () => { for (let i = 0; i < 3; i++) { await act(async () => { await new Promise((r) => setTimeout(r, 30)); await view.waitForVisualIdle() }) } }
  await settle()
  const frame = () => view.captureCharFrame()
  const click = async (needle: string) => {
    const lines = frame().split("\n")
    const y = lines.findIndex((l) => l.includes(needle))
    await act(async () => { await view.mockMouse.click(lines[y]!.indexOf(needle) + 1, y) })
    await settle()
  }
  const stream = async (v: boolean) => { await act(async () => { setStreaming(v) }); await settle() }
  // The markdown body paints a frame after the tail view goes, so wait for the text.
  const until = async (ok: () => boolean) => { for (let i = 0; i < 20 && !ok(); i++) await settle() }
  return { frame, click, stream, until, done: () => act(async () => { await view.dispose() }) }
}

test("the tail wraps to the box it is in, not the terminal", async () => {
  const words = Array.from({ length: 120 }, (_, i) => `w${i}`).join(" ")
  const m = await mount(words, { boxWidth: 30, streaming: true, defaultOpen: true })
  try {
    expect(m.frame()).toContain("w119")
    const rows = m.frame().split("\n").filter((l) => /w\d+/.test(l))
    expect(rows.length).toBe(4)
  } finally { await m.done() }
})

test("a streaming card that stops streaming in place collapses", async () => {
  const m = await mount("alpha\nbeta", { streaming: true, defaultOpen: true })
  try {
    expect(m.frame()).toContain("alpha")
    await m.stream(false)
    expect(m.frame()).toContain("▸ reasoning")
    expect(m.frame()).not.toContain("alpha")
  } finally { await m.done() }
})

test("a card the reader toggled during streaming stays open when streaming ends", async () => {
  const m = await mount("alpha\nbeta", { streaming: true, defaultOpen: true })
  try {
    await m.click("reasoning")
    expect(m.frame()).not.toContain("alpha")
    await m.click("reasoning")
    expect(m.frame()).toContain("alpha")
    await m.stream(false)
    await m.until(() => m.frame().includes("alpha"))
    expect(m.frame()).toContain("▾ reasoning")
    expect(m.frame()).toContain("alpha")
  } finally { await m.done() }
})

test("tabs expand to 4-cell stops", () => {
  expect(reasoningTail("a\tb", 40).lines).toEqual(["a   b"])
  expect(reasoningTail("\tx", 40).lines).toEqual(["    x"])
})

test("whitespace-only rows are dropped", () => {
  expect(reasoningTail("aaaa bbbb" + " ".repeat(30) + "cc", 9).lines.every((l) => l.trim() !== "")).toBe(true)
  expect(reasoningTail("a\n \t \nb", 20).lines).toEqual(["a", "b"])
})

test("a long unbroken run is cut on grapheme edges, keeping ZWJ emoji whole", () => {
  const family = "👨‍👩‍👧"
  const { lines } = reasoningTail(family.repeat(6), 5, 10)
  expect(lines.join("")).toBe(family.repeat(6))
  for (const l of lines) expect(l.length % family.length).toBe(0)
})
