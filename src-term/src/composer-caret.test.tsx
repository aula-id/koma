import { expect, test } from "bun:test"
import { act, useMemo, useState } from "react"
import { SyntaxStyle, type TextareaRenderable } from "@opentui/core"
import { useRenderer } from "@opentui/react"
import { testRender } from "@opentui/react/test-utils"
import { Chat } from "./chat.tsx"
import { fold, type Snapshot } from "./protocol.ts"
import { themeFor } from "./theme.ts"

// OpenTUI's cursorOffset counts display cells (CJK and emoji are two wide), while
// the daemon's ReplaceInput cursor counts Unicode scalars. These drafts make the two differ.

function snapOf(input: string, cursor: number, extra: Record<string, unknown> = {}): Snapshot {
  return fold(null, { Snapshot: {
    foreground_id: "s",
    sessions: [{ id: "s", name: "S", messages: [], resolved_model_id: "claude-sonnet-4-5" }],
    global: { mode: "Chat", palette: "dark", input, cursor, status: "ready", current_version: "0.4.5", command_palette: [], ...extra },
  } })!
}

let setSnap: (update: (snap: Snapshot) => Snapshot) => void = () => {}

function Harness({ initial, requests }: { initial: Snapshot; requests: Record<string, any>[] }) {
  const renderer = useRenderer()
  const style = useMemo(() => SyntaxStyle.fromStyles({}, renderer.nativeScene), [renderer])
  const [snap, set] = useState(initial)
  setSnap = set
  const handlers = useMemo(() => ({
    send: (request: unknown) => { requests.push(request as Record<string, any>) },
    sendTracked: async (request: unknown) => {
      const body = request as Record<string, any>
      requests.push(body)
      if (body.ReplaceInput) set((s) => ({ ...s, global: { ...s.global, input: body.ReplaceInput.text, cursor: body.ReplaceInput.cursor } }))
      return "ack"
    },
  }), [])
  return <Chat snap={snap} theme={themeFor("dark")} syntaxStyle={style} focused send={handlers.send} sendTracked={handlers.sendTracked} onFlushError={() => {}} />
}

async function mount(initial: Snapshot) {
  const requests: Record<string, any>[] = []
  const view = await testRender(<Harness initial={initial} requests={requests} />, { width: 80, height: 24, kittyKeyboard: true })
  await act(async () => { await view.waitForVisualIdle() })
  const settle = async (ms = 80) => {
    await act(async () => { await new Promise((resolve) => setTimeout(resolve, ms)) })
    await act(async () => { await view.waitForVisualIdle() })
  }
  const area = () => view.renderer.currentFocusedRenderable as TextareaRenderable
  const replaces = () => requests.filter((request) => request.ReplaceInput).map((request) => request.ReplaceInput as { text: string; cursor: number })
  const row = () => view.captureCharFrame().split("\n").find((line) => line.includes("[$]")) ?? ""
  const done = async () => { await act(async () => { await view.dispose() }) }
  return { view, requests, settle, area, replaces, row, done }
}

const DRAFT = "修正 👍🏽 ok"

test("the daemon caret lands at the end of a wide draft on mount", async () => {
  const m = await mount(snapOf(DRAFT, [...DRAFT].length))
  try {
    await m.settle()
    // Nothing to correct: the caret already matches the daemon.
    expect(m.replaces()).toEqual([])
    await act(async () => { await m.view.mockInput.typeText("!") })
    await m.settle()
    expect(m.replaces().at(-1)).toEqual({ text: `${DRAFT}!`, cursor: 9 })
    expect(m.row()).toContain(`${DRAFT}!`)
  } finally { await m.done() }
})

test("moving left through CJK and emoji reports scalar cursors", async () => {
  const m = await mount(snapOf(DRAFT, [...DRAFT].length))
  try {
    await m.settle()
    // 修 正 ␠ 👍 🏽 ␠ o k. OpenTUI lays the skin-tone emoji out four cells wide and
    // may need two Left presses to cross it; the cursor sent must still never split it.
    const seen: number[] = []
    for (let press = 0; press < 12 && seen.at(-1) !== 0; press++) {
      await act(async () => { m.view.mockInput.pressArrow("left") })
      await m.settle(60)
      const cursor = m.replaces().at(-1)!.cursor
      if (seen.at(-1) !== cursor) seen.push(cursor)
    }
    expect(seen).toEqual([7, 6, 5, 3, 2, 1, 0])
    expect(m.replaces().every((request) => request.text === DRAFT)).toBe(true)
  } finally { await m.done() }
})

test("a completion snapshot with CJK puts the caret after the trailing space", async () => {
  const m = await mount(snapOf("修正 @sr", 6))
  try {
    await m.settle()
    await act(async () => { setSnap((s) => ({ ...s, global: { ...s.global, input: "修正 @src/main.rs ", cursor: 16 } })) })
    await m.settle()
    await act(async () => { await m.view.mockInput.typeText("X") })
    await m.settle()
    expect(m.area().plainText).toBe("修正 @src/main.rs X")
    expect(m.replaces().at(-1)).toEqual({ text: "修正 @src/main.rs X", cursor: 17 })
    expect(m.row()).toContain("修正 @src/main.rs X")
  } finally { await m.done() }
})

test("typing between CJK characters inserts at the caret", async () => {
  const m = await mount(snapOf("修正文", 1))
  try {
    await m.settle()
    await act(async () => { await m.view.mockInput.typeText("a") })
    await m.settle()
    expect(m.area().plainText).toBe("修a正文")
    expect(m.replaces().at(-1)).toEqual({ text: "修a正文", cursor: 2 })
  } finally { await m.done() }
})

test("an attachment chip puts the caret on its marker after wide text", async () => {
  const input = "修正 👍🏽 [Image #1] tail"
  const m = await mount(snapOf(input, [...input].length, { pending_attachments: [{ kind: "image", marker_n: 1, label: "shot.png" }] }))
  try {
    await m.settle()
    const lines = m.view.captureCharFrame().split("\n")
    const y = lines.findIndex((line) => line.includes("shot.png"))
    expect(y).toBeGreaterThanOrEqual(0)
    await act(async () => { await m.view.mockMouse.click(lines[y]!.indexOf("shot.png") + 1, y) })
    await m.settle()
    expect(m.replaces().at(-1)).toEqual({ text: input, cursor: 6 })
    expect(m.requests.at(-1)).toEqual({ SendKey: { code: { Char: "e" }, mods: 4 } })
  } finally { await m.done() }
})
