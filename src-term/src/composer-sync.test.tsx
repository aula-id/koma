import { expect, test } from "bun:test"
import { act, useMemo, useState } from "react"
import { SyntaxStyle, type TextareaRenderable } from "@opentui/core"
import { useRenderer } from "@opentui/react"
import { testRender } from "@opentui/react/test-utils"
import { Chat } from "./chat.tsx"
import { fold, type Snapshot } from "./protocol.ts"
import { themeFor } from "./theme.ts"

type Sent = { at: number; request: Record<string, any> }

function snapOf(input: string, cursor: number, session: Record<string, unknown> = {}): Snapshot {
  return fold(null, { Snapshot: {
    foreground_id: "s",
    sessions: [{ id: "s", name: "S", messages: [], resolved_model_id: "claude-sonnet-4-5", ...session }],
    global: { mode: "Chat", palette: "dark", input, cursor, status: "ready", current_version: "0.4.5", command_palette: [] },
  } })!
}

interface Wire {
  /** Delay before a ReplaceInput comes back as a snapshot input. */
  echo: number
  /** Delay before sendTracked answers. */
  ack: number
  /** What sendTracked answers. */
  answer: string
}

let setSnap: (update: (snap: Snapshot) => Snapshot) => void = () => {}
let setShown: (shown: boolean) => void = () => {}

function Harness({ initial, sent, wire, t0 }: { initial: Snapshot; sent: Sent[]; wire: Wire; t0: number }) {
  const renderer = useRenderer()
  const style = useMemo(() => SyntaxStyle.fromStyles({}, renderer.nativeScene), [renderer])
  const [snap, set] = useState(initial)
  const [shown, show] = useState(true)
  setSnap = set
  setShown = show
  const handlers = useMemo(() => ({
    send: (request: unknown) => { sent.push({ at: Date.now() - t0, request: request as Record<string, any> }) },
    sendTracked: (request: unknown) => {
      const body = request as Record<string, any>
      sent.push({ at: Date.now() - t0, request: body })
      if (body.ReplaceInput && wire.answer === "ack") {
        const { text, cursor } = body.ReplaceInput
        setTimeout(() => set((s) => ({ ...s, global: { ...s.global, input: text, cursor } })), wire.echo)
      }
      return new Promise<string>((resolve) => setTimeout(() => resolve(wire.answer), wire.ack))
    },
  }), [])
  if (!shown) return <box />
  return <Chat snap={snap} theme={themeFor("dark")} syntaxStyle={style} focused send={handlers.send} sendTracked={handlers.sendTracked} onFlushError={() => {}} />
}

async function mount(initial: Snapshot, wire: Partial<Wire> = {}) {
  const sent: Sent[] = []
  const t0 = Date.now()
  const full: Wire = { echo: 0, ack: 0, answer: "ack", ...wire }
  const view = await testRender(<Harness initial={initial} sent={sent} wire={full} t0={t0} />, { width: 80, height: 24, kittyKeyboard: true })
  await act(async () => { await view.waitForVisualIdle() })
  const area = () => view.renderer.currentFocusedRenderable as TextareaRenderable
  const wait = async (ms: number) => { await act(async () => { await new Promise((resolve) => setTimeout(resolve, ms)) }) }
  const settle = async (ms = 400) => { await wait(ms); await act(async () => { await view.waitForVisualIdle() }) }
  const replaces = () => sent.filter((item) => item.request.ReplaceInput).map((item) => item.request.ReplaceInput as { text: string; cursor: number })
  const keys = () => sent.filter((item) => item.request.SendKey)
  const composerRow = () => view.captureCharFrame().split("\n").find((line) => line.includes("[$]")) ?? ""
  const done = async () => { await act(async () => { await view.dispose() }) }
  return { view, sent, t0, area, wait, settle, replaces, keys, composerRow, done }
}

type Mounted = Awaited<ReturnType<typeof mount>>

async function typeSlow(m: Mounted, text: string, gap: number) {
  for (const char of text) {
    await act(async () => { await m.view.mockInput.typeText(char) })
    await m.wait(gap)
  }
}

async function press(m: Mounted, gap: number, fire: () => void) {
  await act(async () => { fire() })
  await m.wait(gap)
}

async function expectSynced(m: Mounted, text: string) {
  await m.settle()
  expect(m.area().plainText).toBe(text)
  expect(m.composerRow()).toContain(text)
  const last = m.replaces().at(-1)!
  expect(last.text).toBe(text)
  // Settled means settled: nothing more goes out while nothing changes.
  const count = m.sent.length
  await m.settle(200)
  expect(m.sent.length).toBe(count)
}

for (const gap of [40, 80, 150]) {
  for (const echo of [10, 50, 100]) {
    const wire = { echo, ack: Math.floor(echo / 2) }

    test(`typing mid-text keeps every letter / gap ${gap}ms echo ${echo}ms`, async () => {
      const m = await mount(snapOf("start end", 6), wire)
      try {
        await typeSlow(m, "middle ", gap)
        await expectSynced(m, "start middle end")
        expect(m.replaces().at(-1)!.cursor).toBe(13)
      } finally { await m.done() }
    }, 20000)

    test(`backspace then type is not undone by a stale echo / gap ${gap}ms echo ${echo}ms`, async () => {
      const m = await mount(snapOf("", 0), wire)
      try {
        await typeSlow(m, "hello worlx", gap)
        await press(m, gap, () => m.view.mockInput.pressBackspace())
        await typeSlow(m, "d", gap)
        await expectSynced(m, "hello world")
      } finally { await m.done() }
    }, 20000)

    test(`left then type lands where the caret is / gap ${gap}ms echo ${echo}ms`, async () => {
      const m = await mount(snapOf("", 0), wire)
      try {
        await typeSlow(m, "abc", gap)
        await press(m, gap, () => m.view.mockInput.pressArrow("left"))
        await typeSlow(m, "X", gap)
        await expectSynced(m, "abXc")
        expect(m.replaces().at(-1)!.cursor).toBe(3)
      } finally { await m.done() }
    }, 20000)
  }
}

test("a recall snapshot replaces a longer synced draft", async () => {
  const m = await mount(snapOf("", 0), { echo: 20, ack: 10 })
  try {
    await act(async () => { await m.view.mockInput.typeText("fix the bug") })
    await m.settle()
    expect(m.replaces().at(-1)!.text).toBe("fix the bug")
    const before = m.sent.length
    await act(async () => { setSnap((s) => ({ ...s, global: { ...s.global, input: "fix", cursor: 3 } })) })
    await m.settle()
    expect(m.area().plainText).toBe("fix")
    expect(m.composerRow()).not.toContain("the bug")
    // Applying the daemon's own text sends nothing back.
    expect(m.sent.slice(before)).toEqual([])
    await act(async () => { await m.view.mockInput.typeText("!") })
    await m.settle()
    expect(m.replaces().at(-1)).toEqual({ text: "fix!", cursor: 4 })
  } finally { await m.done() }
})

test("a sent message clears the draft even when the same text was typed twice", async () => {
  const m = await mount(snapOf("", 0), { echo: 20, ack: 10 })
  try {
    await act(async () => { await m.view.mockInput.typeText("go") })
    await m.settle()
    await act(async () => { setSnap((s) => ({ ...s, global: { ...s.global, input: "", cursor: 0 } })) })
    await m.settle()
    expect(m.area().plainText).toBe("")
    expect(m.replaces().at(-1)!.text).toBe("go")
  } finally { await m.done() }
})

test("ctrl+v that changes nothing releases Enter within about a second", async () => {
  const m = await mount(snapOf("", 0))
  try {
    await act(async () => { m.view.mockInput.pressKey("v", { ctrl: true }) })
    await m.wait(50)
    await act(async () => { await m.view.mockInput.typeText("hello") })
    await m.wait(50)
    const pressed = Date.now() - m.t0
    await act(async () => { m.view.mockInput.pressEnter() })
    // The wait is a one second timer; under a loaded run timers and renders
    // slip, so this polls for the release and allows a wide margin over it.
    const findEnter = () => m.keys().find((item) => item.request.SendKey.code === "Enter")
    const deadline = Date.now() + 5000
    while (!findEnter() && Date.now() < deadline) await m.wait(50)
    const enter = findEnter()
    expect(enter).toBeDefined()
    expect(enter!.at - pressed).toBeLessThan(2500)
    await m.settle(100)
    expect(m.replaces().at(-1)).toEqual({ text: "hello", cursor: 5 })
  } finally { await m.done() }
})

test("ctrl+v answered by a toast releases Enter at once", async () => {
  const m = await mount(snapOf("", 0))
  try {
    await act(async () => { m.view.mockInput.pressKey("v", { ctrl: true }) })
    await m.wait(30)
    await act(async () => { m.view.mockInput.pressEnter() })
    await m.wait(30)
    expect(m.keys().some((item) => item.request.SendKey.code === "Enter")).toBe(false)
    const toasted = Date.now() - m.t0
    await act(async () => { setSnap((s) => ({ ...s, global: { ...s.global, toast: ["warn", "No image on the clipboard"], toast_event_id: "t1" } })) })
    await m.settle(100)
    const enter = m.keys().find((item) => item.request.SendKey.code === "Enter")
    expect(enter).toBeDefined()
    expect(enter!.at - toasted).toBeLessThan(150)
  } finally { await m.done() }
})

test("an empty paste sends nothing and does not hold Enter", async () => {
  const m = await mount(snapOf("", 0))
  try {
    await act(async () => { await m.view.mockInput.pasteBracketedText("") })
    const pressed = Date.now() - m.t0
    await act(async () => { m.view.mockInput.pressEnter() })
    await m.settle(150)
    expect(m.sent.some((item) => item.request.Paste)).toBe(false)
    const enter = m.keys().find((item) => item.request.SendKey.code === "Enter")
    expect(enter).toBeDefined()
    expect(enter!.at - pressed).toBeLessThan(100)
  } finally { await m.done() }
})

for (const answer of ["ack", "daemon went away"]) {
  test(`esc while working goes out at once behind a slow flush (${answer})`, async () => {
    const m = await mount(snapOf("", 0, { working: true, waiting: true, streaming: "thinking" }), { ack: 400, echo: 400, answer })
    try {
      await act(async () => { await m.view.mockInput.typeText("more") })
      await m.wait(40)
      expect(m.replaces()).toEqual([{ text: "more", cursor: 4 }])
      const pressed = Date.now() - m.t0
      await act(async () => { m.view.mockInput.pressEscape() })
      await m.wait(20)
      const esc = m.keys().filter((item) => item.request.SendKey.code === "Esc")
      expect(esc).toHaveLength(1)
      expect(esc[0]!.at - pressed).toBeLessThan(50)
      await m.settle(600)
      expect(m.keys().filter((item) => item.request.SendKey.code === "Esc")).toHaveLength(1)
      // The draft already on its way is not sent a second time for the Esc.
      if (answer === "ack") expect(m.replaces()).toEqual([{ text: "more", cursor: 4 }])
    } finally { await m.done() }
  }, 10000)
}

test("enter while a flush of the same draft is in flight does not resend it", async () => {
  const m = await mount(snapOf("", 0), { ack: 200, echo: 200 })
  try {
    await act(async () => { await m.view.mockInput.typeText("hi") })
    await m.wait(40)
    await act(async () => { m.view.mockInput.pressEnter() })
    await m.settle(400)
    expect(m.replaces()).toEqual([{ text: "hi", cursor: 2 }])
    expect(m.keys().map((item) => item.request.SendKey.code)).toEqual(["Enter"])
  } finally { await m.done() }
})

test("keys typed just before the composer unmounts still reach the daemon", async () => {
  const m = await mount(snapOf("", 0))
  try {
    await act(async () => { await m.view.mockInput.typeText("last") })
    expect(m.replaces()).toEqual([])
    await act(async () => { setShown(false) })
    await m.settle(100)
    expect(m.replaces()).toEqual([{ text: "last", cursor: 4 }])
  } finally { await m.done() }
})

test("unmount after the draft is synced sends nothing", async () => {
  const m = await mount(snapOf("", 0))
  try {
    await act(async () => { await m.view.mockInput.typeText("done") })
    await m.settle(100)
    const before = m.sent.length
    await act(async () => { setShown(false) })
    await m.settle(100)
    expect(m.sent.slice(before)).toEqual([])
  } finally { await m.done() }
})
