import { expect, test } from "bun:test"
import { act, useMemo, useState } from "react"
import { SyntaxStyle, type TextareaRenderable } from "@opentui/core"
import { useRenderer } from "@opentui/react"
import { testRender } from "@opentui/react/test-utils"
import { COMPOSER_PALETTE_KEYS, COMPOSER_TIPS, Chat, ESC_CLEAR_NOTICE, STEER_REMOVE_NOTICE, fitNotice } from "./chat.tsx"
import { charIndexOf } from "./caret.ts"
import { PALETTE_VISIBLE, paletteTarget } from "./palette.ts"
import { fold, type Snapshot } from "./protocol.ts"
import { themeFor } from "./theme.ts"

type Request = Record<string, any>

function snapOf(global: Record<string, unknown> = {}, session: Record<string, unknown> = {}): Snapshot {
  return fold(null, { Snapshot: {
    foreground_id: "s",
    sessions: [{ id: "s", name: "S", messages: [], resolved_model_id: "claude-sonnet-4-5", ...session }],
    global: { mode: "Chat", palette: "dark", input: "", cursor: 0, status: "ready", current_version: "0.4.5", command_palette: [], file_palette: [], ...global },
  } })!
}

const commands = (names: string[]) => names.map((name) => ({ name, desc: "d" }))
const NAMES = ["/compact", "/clear", "/usage", "/rename", "/select", "/notification", "/help", "/update", "/quit"]

let setSnap: (update: (snap: Snapshot) => Snapshot) => void = () => {}

function Harness({ initial, sent }: { initial: Snapshot; sent: Request[] }) {
  const renderer = useRenderer()
  const style = useMemo(() => SyntaxStyle.fromStyles({}, renderer.nativeScene), [renderer])
  const [snap, set] = useState(initial)
  setSnap = set
  const handlers = useMemo(() => ({
    send: (request: unknown) => { sent.push(request as Request) },
    sendTracked: (request: unknown) => {
      const body = request as Request
      sent.push(body)
      if (body.ReplaceInput) {
        const { text, cursor } = body.ReplaceInput
        setTimeout(() => set((s) => ({ ...s, global: { ...s.global, input: text, cursor } })), 0)
      }
      return Promise.resolve("ack")
    },
  }), [])
  return <Chat snap={snap} theme={themeFor("dark")} syntaxStyle={style} focused send={handlers.send} sendTracked={handlers.sendTracked} onFlushError={() => {}} />
}

async function mount(initial: Snapshot, width = 80) {
  const sent: Request[] = []
  const view = await testRender(<Harness initial={initial} sent={sent} />, { width, height: 24, kittyKeyboard: true })
  for (let i = 0; i < 3; i++) await act(async () => { await view.waitForVisualIdle() })
  const wait = async (ms: number) => { await act(async () => { await new Promise((resolve) => setTimeout(resolve, ms)) }) }
  const settle = async () => { await wait(80); await act(async () => { await view.waitForVisualIdle() }) }
  const keys = () => sent.filter((item) => item.SendKey).map((item) => item.SendKey)
  const others = () => sent.filter((item) => !item.SendKey && !item.ReplaceInput)
  const area = () => view.renderer.currentFocusedRenderable as TextareaRenderable
  const frame = () => view.captureCharFrame()
  const press = async (fire: () => void, gap = 20) => { await act(async () => { fire() }); await wait(gap) }
  const done = async () => { await act(async () => { await view.dispose() }) }
  return { view, sent, keys, others, area, frame, wait, settle, press, done }
}

const key = (code: unknown, mods = 0) => ({ code, mods })

test("Ctrl+E on an empty composer toggles internet; with text it stays line-end and sends nothing", async () => {
  const m = await mount(snapOf())
  try {
    await m.press(() => m.view.mockInput.pressKey("e", { ctrl: true }))
    await m.settle()
    expect(m.keys()).toEqual([key({ Char: "e" }, 2)])
  } finally { await m.done() }

  const n = await mount(snapOf({ input: "abc", cursor: 0 }))
  try {
    expect(charIndexOf(n.area())).toBe(0)
    await n.press(() => n.view.mockInput.pressKey("e", { ctrl: true }))
    await n.settle()
    expect(n.keys()).toEqual([])
    expect(charIndexOf(n.area())).toBe(3)
  } finally { await n.done() }
})

test("Ctrl+P with nothing staged sends nothing", async () => {
  const m = await mount(snapOf())
  try {
    await m.press(() => m.view.mockInput.pressKey("p", { ctrl: true }))
    await m.settle()
    expect(m.keys()).toEqual([])
    expect(m.others()).toEqual([])
  } finally { await m.done() }
})

test("Up on an empty composer recalls; Down walks back; an edit ends recall", async () => {
  const m = await mount(snapOf())
  try {
    await m.press(() => m.view.mockInput.pressArrow("down"))
    await m.settle()
    expect(m.keys()).toEqual([])

    await m.press(() => m.view.mockInput.pressArrow("up"))
    await m.settle()
    expect(m.keys()).toEqual([key("Up")])
    // The daemon's recall arrives as a remote change and replaces the empty draft.
    await act(async () => { setSnap((s) => ({ ...s, global: { ...s.global, input: "earlier prompt", cursor: 14 } })) })
    await m.settle()
    expect(m.area().plainText).toBe("earlier prompt")
    expect(m.frame()).toContain("earlier prompt")

    await m.press(() => m.view.mockInput.pressArrow("up"))
    await m.settle()
    expect(m.keys()).toEqual([key("Up"), key("Up")])
    await act(async () => { setSnap((s) => ({ ...s, global: { ...s.global, input: "oldest prompt", cursor: 13 } })) })
    await m.settle()
    await m.press(() => m.view.mockInput.pressArrow("down"))
    await m.settle()
    expect(m.keys()).toEqual([key("Up"), key("Up"), key("Down")])
    await act(async () => { setSnap((s) => ({ ...s, global: { ...s.global, input: "earlier prompt", cursor: 14 } })) })
    await m.settle()

    // Editing the recalled prompt makes it an ordinary draft: Down no longer walks.
    await act(async () => { await m.view.mockInput.typeText("!") })
    await m.settle()
    await m.press(() => m.view.mockInput.pressArrow("down"))
    await m.settle()
    expect(m.keys()).toEqual([key("Up"), key("Up"), key("Down")])
    expect(m.area().plainText).toBe("earlier prompt!")
  } finally { await m.done() }
})

test("Up on a single-line draft flushes and recalls; Down restores the draft past the newest", async () => {
  const m = await mount(snapOf({ input: "draft", cursor: 5 }))
  try {
    await m.press(() => m.view.mockInput.pressArrow("up"))
    await m.settle()
    expect(m.keys()).toEqual([key("Up")])
    // The draft is flushed before the Up, so the daemon stashes what is on screen.
    const up = m.sent.findIndex((item) => item.SendKey)
    const flushed = m.sent.slice(0, up).filter((item) => item.ReplaceInput)
    expect(flushed.every((item) => item.ReplaceInput.text === "draft")).toBe(true)
    await act(async () => { setSnap((s) => ({ ...s, global: { ...s.global, input: "newest prompt", cursor: 13 } })) })
    await m.settle()
    expect(m.area().plainText).toBe("newest prompt")
    await m.press(() => m.view.mockInput.pressArrow("down"))
    await m.settle()
    expect(m.keys()).toEqual([key("Up"), key("Down")])
    // Past the newest prompt the daemon gives the stashed draft back.
    await act(async () => { setSnap((s) => ({ ...s, global: { ...s.global, input: "draft", cursor: 5 } })) })
    await m.settle()
    expect(m.area().plainText).toBe("draft")
    // Editing the restored draft keeps nothing to bring back.
    await act(async () => { await m.view.mockInput.typeText("!") })
    await m.settle()
    await m.press(() => m.view.mockInput.pressArrow("down"))
    await m.settle()
    expect(m.keys()).toEqual([key("Up"), key("Down")])
    expect(m.area().plainText).toBe("draft!")
  } finally { await m.done() }
})

test("Down on the bottom row of an ordinary draft sends nothing", async () => {
  const m = await mount(snapOf({ input: "one\ntwo", cursor: 7 }))
  try {
    await m.press(() => m.view.mockInput.pressArrow("down"))
    await m.press(() => m.view.mockInput.pressArrow("down"))
    await m.settle()
    expect(m.keys()).toEqual([])
    expect(m.area().plainText).toBe("one\ntwo")
  } finally { await m.done() }
})

test("a multi-line draft moves the caret up first and recalls from its top row", async () => {
  const m = await mount(snapOf({ input: "one\ntwo", cursor: 7 }))
  try {
    expect(m.area().visualCursor.visualRow).toBe(1)
    await m.press(() => m.view.mockInput.pressArrow("up"))
    await m.settle()
    expect(m.keys()).toEqual([])
    expect(m.area().visualCursor.visualRow).toBe(0)
    await m.press(() => m.view.mockInput.pressArrow("up"))
    await m.settle()
    expect(m.keys()).toEqual([key("Up")])
  } finally { await m.done() }
})

test("a wrapped single line takes two Ups: the caret to the top row, then recall", async () => {
  const long = "wrapped words ".repeat(8).trim()
  const m = await mount(snapOf({ input: long, cursor: [...long].length }))
  try {
    await m.settle()
    const rows = m.area().virtualLineCount
    expect(rows).toBe(2)
    expect(m.area().visualCursor.visualRow).toBe(1)
    await m.press(() => m.view.mockInput.pressArrow("up"))
    await m.settle()
    expect(m.keys()).toEqual([])
    await m.press(() => m.view.mockInput.pressArrow("up"))
    await m.settle()
    expect(m.keys()).toEqual([key("Up")])
  } finally { await m.done() }
})

test("editing a recalled prompt keeps the stashed draft for Up on the next empty composer", async () => {
  const m = await mount(snapOf({ input: "my draft", cursor: 8 }))
  try {
    await m.press(() => m.view.mockInput.pressArrow("up"))
    await m.settle()
    await act(async () => { setSnap((s) => ({ ...s, global: { ...s.global, input: "old prompt", cursor: 10 } })) })
    await m.settle()
    await act(async () => { await m.view.mockInput.typeText("!") })
    await m.settle()
    await m.press(() => m.view.mockInput.pressEnter())
    await m.settle()
    // The daemon sends the edited prompt and empties the composer.
    await act(async () => { setSnap((s) => ({ ...s, global: { ...s.global, input: "", cursor: 0 } })) })
    await m.settle()
    const before = m.keys().length
    await m.press(() => m.view.mockInput.pressArrow("up"))
    await m.settle()
    expect(m.area().plainText).toBe("my draft")
    expect(m.keys().length).toBe(before)
    // Only once: the next Up on an empty composer is recall again.
    await act(async () => { m.area().setText("") })
    await m.settle()
    await m.press(() => m.view.mockInput.pressArrow("up"))
    await m.settle()
    expect(m.keys().slice(before)).toEqual([key("Up")])
  } finally { await m.done() }
})

test("Up with no history replaces nothing: an edit and send keep no stale draft for Up", async () => {
  const m = await mount(snapOf({ input: "hello", cursor: 5 }))
  try {
    // The first prompt of a session: the daemon has no history and leaves the draft alone.
    await m.press(() => m.view.mockInput.pressArrow("up"))
    await m.settle()
    expect(m.keys()).toEqual([key("Up")])
    expect(m.area().plainText).toBe("hello")
    await act(async () => { await m.view.mockInput.typeText(" world") })
    await m.settle()
    await m.press(() => m.view.mockInput.pressEnter())
    await m.settle()
    await act(async () => { setSnap((s) => ({ ...s, global: { ...s.global, input: "", cursor: 0 } })) })
    await m.settle()
    const before = m.keys().length
    // Up on the empty composer is prompt recall, not a restored "hello".
    await m.press(() => m.view.mockInput.pressArrow("up"))
    await m.settle()
    expect(m.area().plainText).toBe("")
    expect(m.keys().slice(before)).toEqual([key("Up")])
  } finally { await m.done() }
})

test("Up with no history, then Enter unedited: Up on the empty composer recalls", async () => {
  const m = await mount(snapOf({ input: "hello", cursor: 5 }))
  try {
    await m.press(() => m.view.mockInput.pressArrow("up"))
    await m.settle()
    await m.press(() => m.view.mockInput.pressEnter())
    await m.settle()
    await act(async () => { setSnap((s) => ({ ...s, global: { ...s.global, input: "", cursor: 0 } })) })
    await m.settle()
    const before = m.keys().length
    await m.press(() => m.view.mockInput.pressArrow("up"))
    await m.settle()
    expect(m.area().plainText).toBe("")
    expect(m.keys().slice(before)).toEqual([key("Up")])
  } finally { await m.done() }
})

test("Enter on an unedited recalled prompt: Up brings the draft back once, the next Up recalls the sent prompt", async () => {
  const m = await mount(snapOf({ input: "my draft", cursor: 8 }))
  try {
    await m.press(() => m.view.mockInput.pressArrow("up"))
    await m.settle()
    await act(async () => { setSnap((s) => ({ ...s, global: { ...s.global, input: "old prompt", cursor: 10 } })) })
    await m.settle()
    await m.press(() => m.view.mockInput.pressEnter())
    await m.settle()
    expect(m.keys().at(-1)).toEqual(key("Enter"))
    // The daemon sends the recalled prompt and empties the composer.
    await act(async () => { setSnap((s) => ({ ...s, global: { ...s.global, input: "", cursor: 0 } })) })
    await m.settle()
    const before = m.keys().length
    // Draft protection: the draft recall started from is not lost.
    await m.press(() => m.view.mockInput.pressArrow("up"))
    await m.settle()
    expect(m.area().plainText).toBe("my draft")
    expect(m.keys().length).toBe(before)
    // The next Up, on the restored draft's top row, is prompt recall again (the
    // daemon stashes the draft and shows the prompt just sent).
    await m.press(() => m.view.mockInput.pressArrow("up"))
    await m.settle()
    expect(m.keys().slice(before)).toEqual([key("Up")])
    await act(async () => { setSnap((s) => ({ ...s, global: { ...s.global, input: "old prompt", cursor: 10 } })) })
    await m.settle()
    expect(m.area().plainText).toBe("old prompt")
  } finally { await m.done() }
})

test("Up with a queued follow-up and a draft goes to the queue; recall does not start", async () => {
  const m = await mount(snapOf({ input: "draft", cursor: 5 }, { working: true, waiting: true, pending_steer: ["also fix the tests"], pending_steer_attachments: [[]] }))
  try {
    await m.press(() => m.view.mockInput.pressArrow("up"))
    await m.settle()
    expect(m.keys()).toEqual([key("Up")])
    // Recall never started, so Down on the draft's bottom row sends nothing.
    await m.press(() => m.view.mockInput.pressArrow("down"))
    await m.settle()
    expect(m.keys()).toEqual([key("Up")])
    expect(m.area().plainText).toBe("draft")
  } finally { await m.done() }
})

test("Up with a queued follow-up focuses the queue and does not recall", async () => {
  const m = await mount(snapOf({}, { working: true, waiting: true, pending_steer: ["also fix the tests"], pending_steer_attachments: [[]] }))
  try {
    await m.press(() => m.view.mockInput.pressArrow("up"))
    await m.settle()
    expect(m.keys()).toEqual([key("Up")])
    await act(async () => { setSnap((s) => ({ ...s, global: { ...s.global, pending_steer_focus: true, pending_steer_sel: 0 } })) })
    await m.settle()
    expect(m.frame()).toContain("● also fix the tests")
  } finally { await m.done() }
})

test("six fast Downs in the palette send six Downs", async () => {
  const names = ["/a", "/b", "/c", "/d", "/e", "/f", "/g", "/h", "/i"]
  const m = await mount(snapOf({ input: "/", cursor: 1, command_palette: commands(names), palette_sel: 0 }))
  try {
    for (let i = 0; i < 6; i++) await m.press(() => m.view.mockInput.pressArrow("down"), 5)
    await m.settle()
    expect(m.keys()).toEqual(Array.from({ length: 6 }, () => key("Down")))
  } finally { await m.done() }
})

test("two quick Downs over the hidden /select row land on the second visible command", async () => {
  const m = await mount(snapOf({ input: "/", cursor: 1, command_palette: commands(NAMES), palette_sel: 3 }))
  try {
    await m.press(() => m.view.mockInput.pressArrow("down"), 60)
    await m.press(() => m.view.mockInput.pressArrow("down"), 60)
    await m.settle()
    // /rename (3) -> /notification (5) skips /select, then /help (6).
    expect(m.keys()).toEqual([key("Down"), key("Down"), key("Down")])
    // Once the daemon confirms, steps count from the snapshot again.
    await act(async () => { setSnap((s) => ({ ...s, global: { ...s.global, palette_sel: 6 } })) })
    await m.settle()
    await m.press(() => m.view.mockInput.pressArrow("up"))
    await m.settle()
    expect(m.keys().length).toBe(4)
    expect(m.keys().at(-1)).toEqual(key("Up"))
  } finally { await m.done() }
})

test("PgDn, End, PgUp and Home move the palette by a window and to the ends", async () => {
  const names = Array.from({ length: 20 }, (_, i) => `/cmd${String(i).padStart(2, "0")}`)
  const m = await mount(snapOf({ input: "/", cursor: 1, command_palette: commands(names), palette_sel: 0 }))
  try {
    const count = (code: string) => m.keys().filter((k) => k.code === code).length
    await m.press(() => m.view.mockInput.pressKey("\x1b[6~"))
    await m.settle()
    expect(count("Down")).toBe(PALETTE_VISIBLE)
    await m.press(() => m.view.mockInput.pressKey("END"))
    await m.settle()
    expect(count("Down")).toBe(19)
    await m.press(() => m.view.mockInput.pressKey("\x1b[5~"))
    await m.settle()
    expect(count("Up")).toBe(PALETTE_VISIBLE)
    await m.press(() => m.view.mockInput.pressKey("HOME"))
    await m.settle()
    expect(count("Up")).toBe(19)
    expect(m.keys().every((k) => k.code === "Up" || k.code === "Down")).toBe(true)
  } finally { await m.done() }

  const files = Array.from({ length: 30 }, (_, i) => `src/file${i}.ts`)
  const f = await mount(snapOf({ input: "@src", cursor: 4, file_palette: files, palette_sel: 0 }))
  try {
    await f.press(() => f.view.mockInput.pressKey("END"))
    await f.settle()
    expect(f.keys()).toEqual(Array.from({ length: 29 }, () => key("Down")))
  } finally { await f.done() }
})

test("Esc with the popup open closes only the popup and sends nothing", async () => {
  const files = ["src/a.ts", "src/b.ts"]
  const m = await mount(snapOf({ input: "fix @src", cursor: 8, file_palette: files, palette_sel: 0 }, { working: true, waiting: true }))
  try {
    expect(m.frame()).toContain("src/a.ts")
    await m.press(() => m.view.mockInput.pressEscape())
    await m.settle()
    expect(m.frame()).not.toContain("src/a.ts")
    expect(m.keys()).toEqual([])
    // The popup is gone, so arrows no longer drive it.
    await m.press(() => m.view.mockInput.pressArrow("down"))
    await m.settle()
    expect(m.keys()).toEqual([])
    // With no popup, Esc interrupts the running turn at once.
    await m.press(() => m.view.mockInput.pressEscape())
    expect(m.keys()).toEqual([key("Esc")])
    // A new trigger word brings the popup back.
    await act(async () => { await m.view.mockInput.typeText("/") })
    await m.settle()
    expect(m.frame()).toContain("src/a.ts")
  } finally { await m.done() }
})

test("double Esc clears a draft after a notice, and Up brings the draft back once", async () => {
  const m = await mount(snapOf({ input: "fix the bug", cursor: 11 }))
  try {
    await m.press(() => m.view.mockInput.pressEscape())
    await m.settle()
    expect(m.keys()).toEqual([key("Esc")])
    expect(m.frame()).toContain(ESC_CLEAR_NOTICE)
    await m.press(() => m.view.mockInput.pressEscape())
    await m.settle()
    expect(m.keys()).toEqual([key("Esc"), key("Esc")])
    expect(m.frame()).not.toContain(ESC_CLEAR_NOTICE)
    // The daemon clears the draft.
    await act(async () => { setSnap((s) => ({ ...s, global: { ...s.global, input: "", cursor: 0 } })) })
    await m.settle()
    expect(m.area().plainText).toBe("")
    await m.press(() => m.view.mockInput.pressArrow("up"))
    await m.settle()
    expect(m.area().plainText).toBe("fix the bug")
    expect(m.keys()).toEqual([key("Esc"), key("Esc")])
    // Once: the next Up, now on the restored draft's top row, is prompt recall.
    await m.press(() => m.view.mockInput.pressArrow("up"))
    await m.settle()
    expect(m.keys()).toEqual([key("Esc"), key("Esc"), key("Up")])
  } finally { await m.done() }
})

test("a caret move between two Esc presses disarms the clear on both sides", async () => {
  const m = await mount(snapOf({ input: "abc", cursor: 3 }))
  try {
    await m.press(() => m.view.mockInput.pressEscape())
    await m.press(() => m.view.mockInput.pressArrow("left"))
    await m.press(() => m.view.mockInput.pressEscape())
    await m.settle()
    // The caret move reaches the daemon as a cursor-only flush before the second Esc,
    // which disarms the daemon's double Esc just as Left disarmed the client's.
    const flow = m.sent.filter((item) => item.SendKey || item.ReplaceInput)
    const firstEsc = flow.findIndex((item) => item.SendKey)
    const secondEsc = flow.findLastIndex((item) => item.SendKey)
    const caret = flow.findIndex((item) => item.ReplaceInput?.text === "abc" && item.ReplaceInput.cursor === 2)
    expect(m.keys()).toEqual([key("Esc"), key("Esc")])
    expect(caret).toBeGreaterThan(firstEsc)
    expect(caret).toBeLessThan(secondEsc)
    // The client counts the second Esc as a first press again.
    expect(m.frame()).toContain(ESC_CLEAR_NOTICE)
    expect(m.area().plainText).toBe("abc")
  } finally { await m.done() }
})

test("the double-Esc notice fades with the daemon's window", async () => {
  const m = await mount(snapOf({ input: "draft", cursor: 5 }))
  try {
    await m.press(() => m.view.mockInput.pressEscape())
    await m.settle()
    expect(m.frame()).toContain(ESC_CLEAR_NOTICE)
    await m.wait(900)
    await m.settle()
    expect(m.frame()).not.toContain(ESC_CLEAR_NOTICE)
  } finally { await m.done() }
})

test("Backspace never removes a queued follow-up; Delete arms and Enter confirms", async () => {
  const steers = { working: true, waiting: true, pending_steer: ["one", "two"], pending_steer_attachments: [[], []] }
  const m = await mount(snapOf({ pending_steer_focus: true, pending_steer_sel: 1 }, steers))
  try {
    await m.press(() => m.view.mockInput.pressBackspace())
    await m.settle()
    expect(m.keys()).toEqual([])
    await m.press(() => m.view.mockInput.pressKey("DELETE"))
    await m.settle()
    expect(m.keys()).toEqual([])
    expect(m.frame()).toContain(STEER_REMOVE_NOTICE)
    await m.press(() => m.view.mockInput.pressEscape())
    await m.settle()
    expect(m.keys()).toEqual([])
    expect(m.frame()).not.toContain(STEER_REMOVE_NOTICE)
    await m.press(() => m.view.mockInput.pressKey("DELETE"))
    await m.press(() => m.view.mockInput.pressEnter())
    await m.settle()
    expect(m.keys()).toEqual([key("Delete")])
    expect(m.frame()).not.toContain(STEER_REMOVE_NOTICE)
  } finally { await m.done() }
})

test("arrows cancel an armed follow-up removal and still move", async () => {
  const steers = { working: true, waiting: true, pending_steer: ["one", "two"], pending_steer_attachments: [[], []] }
  const m = await mount(snapOf({ pending_steer_focus: true, pending_steer_sel: 1 }, steers))
  try {
    await m.press(() => m.view.mockInput.pressKey("DELETE"))
    await m.press(() => m.view.mockInput.pressArrow("up"))
    await m.settle()
    expect(m.keys()).toEqual([key("Up")])
    expect(m.frame()).not.toContain(STEER_REMOVE_NOTICE)
    await m.press(() => m.view.mockInput.pressEnter())
    await m.settle()
    // Not armed any more: Enter edits the follow-up as before.
    expect(m.keys()).toEqual([key("Up"), key("Enter")])
  } finally { await m.done() }
})

/** Count assignments to a renderable property, passing them through. */
function spyProp(target: object, prop: string): { count: number } {
  const counter = { count: 0 }
  let proto: object | null = Object.getPrototypeOf(target)
  let descriptor: PropertyDescriptor | undefined
  while (proto && !descriptor) {
    descriptor = Object.getOwnPropertyDescriptor(proto, prop)
    proto = Object.getPrototypeOf(proto)
  }
  if (!descriptor?.set) throw new Error(`no setter for ${prop}`)
  Object.defineProperty(target, prop, {
    configurable: true,
    get() { return descriptor!.get?.call(this) },
    set(value) { counter.count++; descriptor!.set!.call(this, value) },
  })
  return counter
}

test("composer key bindings and handlers keep their identity across stream re-renders", async () => {
  expect(COMPOSER_PALETTE_KEYS.length).toBeGreaterThan(0)
  const m = await mount(snapOf({ input: "/", cursor: 1, command_palette: commands(NAMES), palette_sel: 0 }, { streaming: "" }))
  try {
    const area = m.area()
    const spies = ["keyBindings", "onSubmit", "onPaste", "onContentChange", "onCursorChange"].map((prop) => [prop, spyProp(area, prop)] as const)
    for (let i = 0; i < 20; i++) {
      await act(async () => {
        setSnap((s) => ({ ...s, sessions: s.sessions.map((row) => ({ ...row, streaming: `${row.streaming ?? ""}token ${i} ` })) }))
      })
    }
    await m.settle()
    for (const [prop, spy] of spies) expect(`${prop}:${spy.count}`).toBe(`${prop}:0`)
  } finally { await m.done() }
})

test("tips describe the gated and recalled keys", () => {
  expect(COMPOSER_TIPS).toContain("Ctrl+E on an empty prompt toggles internet simple or full")
  expect(COMPOSER_TIPS).toContain("Up on the first line recalls earlier messages")
  expect(COMPOSER_TIPS).toContain("Esc Esc clears the draft, and Up brings it back")
  expect(COMPOSER_TIPS.some((tip) => tip === "Ctrl+E toggles internet simple or full")).toBe(false)
})

test("a recalled multi-line prompt moves the caret first and recalls again from its top row", async () => {
  const m = await mount(snapOf())
  try {
    await m.press(() => m.view.mockInput.pressArrow("up"))
    await m.settle()
    const recalled = `first line\nsecond line\n${"wrapped words ".repeat(12).trim()}`
    await act(async () => { setSnap((s) => ({ ...s, global: { ...s.global, input: recalled, cursor: [...recalled].length } })) })
    await m.settle()
    expect(m.area().plainText).toBe(recalled)
    const rows = m.area().virtualLineCount
    expect(rows).toBeGreaterThan(3)
    const before = m.sent.length
    for (let i = 0; i < rows - 1; i++) await m.press(() => m.view.mockInput.pressArrow("up"))
    await m.settle()
    expect(m.keys()).toEqual([key("Up")])
    expect(m.area().visualCursor.visualRow).toBe(0)
    await m.press(() => m.view.mockInput.pressArrow("up"))
    await m.settle()
    expect(m.keys()).toEqual([key("Up"), key("Up")])
    // Caret moves flush cursor-only drafts before the Up. The daemon keeps recall for
    // those (requests_turn.rs replace_input), so that Up reaches the older prompt.
    const flushed = m.sent.slice(before).filter((item) => item.ReplaceInput)
    expect(flushed.length).toBeGreaterThan(0)
    expect(flushed.every((item) => item.ReplaceInput.text === recalled)).toBe(true)
  } finally { await m.done() }
})

test("palette targets skip the hidden /select row, stop at the ends and never wrap", () => {
  const rows = commands(NAMES)
  expect(paletteTarget(rows, 0, 3, 1)).toBe(5)
  expect(paletteTarget(rows, 0, 5, -1)).toBe(3)
  expect(paletteTarget(rows, 0, 3, 2)).toBe(6)
  expect(paletteTarget(rows, 0, 8, 1)).toBe(8)
  expect(paletteTarget(rows, 0, 0, -1)).toBe(0)
  expect(paletteTarget(rows, 0, 0, 100)).toBe(8)
  expect(paletteTarget(rows, 0, 4, 0)).toBe(5)
  expect(paletteTarget(rows, 0, 6, "home")).toBe(0)
  expect(paletteTarget(rows, 0, 0, "end")).toBe(8)
  expect(paletteTarget([], 30, 25, PALETTE_VISIBLE)).toBe(29)
  expect(paletteTarget([], 30, 3, -PALETTE_VISIBLE)).toBe(0)
  expect(paletteTarget([], 0, 0, 1)).toBe(0)
})

test("Enter after Esc hid the / popup brings it back and runs nothing", async () => {
  const m = await mount(snapOf({ input: "/c", cursor: 2, command_palette: commands(["/compact", "/clear"]), palette_sel: 0 }))
  try {
    expect(m.frame()).toContain("/compact")
    await m.press(() => m.view.mockInput.pressEscape())
    await m.settle()
    expect(m.frame()).not.toContain("/compact")
    await m.press(() => m.view.mockInput.pressEnter())
    await m.settle()
    expect(m.keys()).toEqual([])
    expect(m.frame()).toContain("/compact")
    // With the popup showing again, Enter runs the row the user can see.
    await m.press(() => m.view.mockInput.pressEnter())
    await m.settle()
    expect(m.keys()).toEqual([key("Enter")])
  } finally { await m.done() }
})

test("a foreground switch drops the cleared draft so Up never restores another session's text", async () => {
  const m = await mount(snapOf({ input: "secret A", cursor: 8 }))
  try {
    await m.press(() => m.view.mockInput.pressEscape())
    await m.press(() => m.view.mockInput.pressEscape())
    await m.settle()
    await act(async () => { setSnap((s) => ({ ...s, global: { ...s.global, input: "", cursor: 0 } })) })
    await m.settle()
    await act(async () => {
      setSnap((s) => ({ ...s, foreground_id: "t", sessions: [...s.sessions, { ...s.sessions[0]!, id: "t", name: "T" }] }))
    })
    await m.settle()
    const before = m.keys().length
    await m.press(() => m.view.mockInput.pressArrow("up"))
    await m.settle()
    expect(m.area().plainText).toBe("")
    expect(m.frame()).not.toContain("secret A")
    // Up on t's empty composer is prompt recall for t, handled by the daemon.
    expect(m.keys().slice(before)).toEqual([key("Up")])
  } finally { await m.done() }
})

test("Ctrl+B backgrounds work only while a turn runs; idle it stays caret-left", async () => {
  const m = await mount(snapOf({ input: "abc", cursor: 3 }))
  try {
    await m.press(() => m.view.mockInput.pressKey("b", { ctrl: true }))
    await m.settle()
    expect(m.keys()).toEqual([])
    expect(charIndexOf(m.area())).toBe(2)
  } finally { await m.done() }

  const n = await mount(snapOf({ input: "abc", cursor: 3 }, { working: true, waiting: true }))
  try {
    await n.press(() => n.view.mockInput.pressKey("b", { ctrl: true }))
    await n.settle()
    expect(n.keys()).toEqual([key({ Char: "b" }, 2)])
    expect(charIndexOf(n.area())).toBe(3)
  } finally { await n.done() }
})

test("the follow-up removal notice shortens but always keeps Esc and never cuts a word", async () => {
  expect(fitNotice(STEER_REMOVE_NOTICE, 80)).toBe(STEER_REMOVE_NOTICE)
  expect(fitNotice(STEER_REMOVE_NOTICE, 40)).toBe("Remove follow-up? Enter · Esc cancels")
  expect(fitNotice(STEER_REMOVE_NOTICE, 30)).toBe("Enter remove · Esc cancel")
  expect(fitNotice(STEER_REMOVE_NOTICE, 15)).toBe("Esc cancel")
  // Without shorter forms, Esc segments still drop last.
  expect(fitNotice("Delete this? Enter confirms · Esc cancels", 30)).toBe("Delete this? Esc cancels")
  expect(fitNotice(ESC_CLEAR_NOTICE, 18)).toBe("Esc again clears")
  const steers = { working: true, waiting: true, pending_steer: ["one", "two"], pending_steer_attachments: [[], []] }
  for (const [width, shown] of [[50, "Remove follow-up? Enter · Esc cancels"], [40, "Enter remove · Esc cancel"]] as const) {
    const m = await mount(snapOf({ pending_steer_focus: true, pending_steer_sel: 1 }, steers), width)
    try {
      await m.press(() => m.view.mockInput.pressKey("DELETE"))
      await m.settle()
      const row = m.frame().split("\n").find((line) => line.includes(shown))
      expect(row).toBeDefined()
      expect(row).toContain("Esc")
      expect(m.keys()).toEqual([])
    } finally { await m.done() }
  }
})

test("idle Ctrl+A, Ctrl+F and Ctrl+B are editor moves and send nothing", async () => {
  const m = await mount(snapOf({ input: "abc", cursor: 3 }))
  try {
    await m.press(() => m.view.mockInput.pressKey("a", { ctrl: true }))
    await m.press(() => m.view.mockInput.pressKey("f", { ctrl: true }))
    await m.press(() => m.view.mockInput.pressKey("b", { ctrl: true }))
    await act(async () => { await m.view.mockInput.typeText("X") })
    await m.settle()
    expect(m.area().plainText).toBe("Xabc")
    expect(m.keys()).toEqual([])
  } finally { await m.done() }
})

test("a running sub-agent makes Ctrl+B background it; a detached one leaves it caret-left", async () => {
  const m = await mount(snapOf({ input: "abc", cursor: 3 }, { subagents: [{ id: 1, label: "scout", status: "running" }] }))
  try {
    await m.press(() => m.view.mockInput.pressKey("b", { ctrl: true }))
    await m.settle()
    expect(m.keys()).toEqual([key({ Char: "b" }, 2)])
    expect(charIndexOf(m.area())).toBe(3)
  } finally { await m.done() }

  const n = await mount(snapOf({ input: "abc", cursor: 3 }, { subagents: [{ id: 1, label: "scout", status: "running", detached: true }] }))
  try {
    await n.press(() => n.view.mockInput.pressKey("b", { ctrl: true }))
    await n.settle()
    expect(n.keys()).toEqual([])
    expect(charIndexOf(n.area())).toBe(2)
  } finally { await n.done() }
})

test("Ctrl+Z undoes a clear the daemon made; a sent message stays gone", async () => {
  const m = await mount(snapOf())
  try {
    await act(async () => { await m.view.mockInput.typeText("hello") })
    await m.settle()
    // The daemon clears the draft (a double Esc, /clear) without a submit.
    await act(async () => { setSnap((s) => ({ ...s, global: { ...s.global, input: "", cursor: 0 } })) })
    await m.settle()
    expect(m.area().plainText).toBe("")
    await m.press(() => m.view.mockInput.pressKey("z", { ctrl: true }))
    await m.settle()
    expect(m.area().plainText).toBe("hello")
    expect(m.keys()).toEqual([])
  } finally { await m.done() }

  const n = await mount(snapOf())
  try {
    await act(async () => { await n.view.mockInput.typeText("sent") })
    await n.settle()
    await n.press(() => n.view.mockInput.pressEnter())
    await n.settle()
    expect(n.keys()).toEqual([key("Enter")])
    await act(async () => { setSnap((s) => ({ ...s, global: { ...s.global, input: "", cursor: 0 } })) })
    await n.settle()
    await n.press(() => n.view.mockInput.pressKey("z", { ctrl: true }))
    await n.settle()
    expect(n.area().plainText).toBe("")
  } finally { await n.done() }
})

test("Ctrl+_ and Ctrl+- undo a local edit", async () => {
  for (const press of [(m: Awaited<ReturnType<typeof mount>>) => m.view.mockInput.pressKeys(["\u001f"]), (m: Awaited<ReturnType<typeof mount>>) => m.view.mockInput.pressKey("-", { ctrl: true })]) {
    const m = await mount(snapOf({ input: "abc", cursor: 3 }))
    try {
      await m.press(() => m.view.mockInput.pressKey("w", { ctrl: true }))
      await m.settle()
      expect(m.area().plainText).toBe("")
      await m.press(() => press(m))
      await m.settle()
      expect(m.area().plainText).toBe("abc")
      expect(m.keys()).toEqual([])
    } finally { await m.done() }
  }
})

test("Home and End stay on the caret's line; Ctrl+Home goes to the top", async () => {
  const m = await mount(snapOf({ input: "l1\nl2", cursor: 4 }))
  try {
    expect(m.area().logicalCursor).toMatchObject({ row: 1, col: 1 })
    await m.press(() => m.view.mockInput.pressKey("HOME"))
    expect(m.area().logicalCursor).toMatchObject({ row: 1, col: 0 })
    await m.press(() => m.view.mockInput.pressKey("END"))
    expect(m.area().logicalCursor).toMatchObject({ row: 1, col: 2 })
    await m.press(() => m.view.mockInput.pressKey("HOME", { ctrl: true }))
    expect(m.area().logicalCursor).toMatchObject({ row: 0, col: 0 })
    await m.settle()
    expect(m.keys()).toEqual([])
    expect(m.area().plainText).toBe("l1\nl2")
  } finally { await m.done() }
})

test("End on an empty draft still returns the transcript to the newest message", async () => {
  const messages = Array.from({ length: 12 }, (_, i) => [
    { role: "user", content: `question ${i}` },
    { role: "assistant", content: `answer ${i}\n\nmore text ${i}\n\nand more ${i}` },
  ]).flat()
  const m = await mount(snapOf({}, { messages }))
  try {
    await m.press(() => m.view.mockInput.pressKey("\x1b[5~"))
    await m.settle()
    expect(m.frame()).toContain("Latest ↓ (end)")
    await m.press(() => m.view.mockInput.pressKey("END"))
    await m.settle()
    expect(m.frame()).not.toContain("Latest ↓ (end)")
    expect(m.keys()).toEqual([])
  } finally { await m.done() }
})

test("Ctrl+Y puts back what Ctrl+U, Ctrl+K or Ctrl+W cut", async () => {
  const m = await mount(snapOf({ input: "hello world", cursor: 11 }))
  try {
    await m.press(() => m.view.mockInput.pressKey("u", { ctrl: true }))
    await m.settle()
    expect(m.area().plainText).toBe("")
    await m.press(() => m.view.mockInput.pressKey("y", { ctrl: true }))
    await m.settle()
    expect(m.area().plainText).toBe("hello world")
    expect(charIndexOf(m.area())).toBe(11)

    // Ctrl+K from the middle, then yank twice at the end.
    await m.press(() => m.view.mockInput.pressKey("a", { ctrl: true }))
    for (let i = 0; i < 5; i++) await m.press(() => m.view.mockInput.pressArrow("right"), 5)
    await m.press(() => m.view.mockInput.pressKey("k", { ctrl: true }))
    await m.settle()
    expect(m.area().plainText).toBe("hello")
    await m.press(() => m.view.mockInput.pressKey("y", { ctrl: true }))
    await m.press(() => m.view.mockInput.pressKey("y", { ctrl: true }))
    await m.settle()
    expect(m.area().plainText).toBe("hello world world")
    expect(m.keys()).toEqual([])
    // The daemon sees the yanked draft.
    expect(m.sent.filter((r) => r.ReplaceInput).at(-1)?.ReplaceInput.text).toBe("hello world world")
  } finally { await m.done() }
})
