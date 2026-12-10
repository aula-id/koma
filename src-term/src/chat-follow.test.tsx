import { expect, test } from "bun:test"
import { act, useMemo, useState } from "react"
import { ScrollBoxRenderable, SyntaxStyle } from "@opentui/core"
import { useRenderer } from "@opentui/react"
import { testRender } from "@opentui/react/test-utils"
import { Chat, submitFollows, type HistoryAccess } from "./chat.tsx"
import { fold, type ChatMessage, type Snapshot } from "./protocol.ts"
import { themeFor } from "./theme.ts"

type Request = Record<string, any>

const HINT = "Latest ↓ (end)"
const PGUP = "\x1b[5~"
const PGDN = "\x1b[6~"

function turns(count: number, from = 0): ChatMessage[] {
  return Array.from({ length: count }, (_, k): ChatMessage[] => {
    const i = from + k
    return [
      { role: "user", content: `question number ${i}` },
      { role: "assistant", content: `answer ${i}\n\nparagraph ${i}.0 with some words\n\nparagraph ${i}.1 with more words` },
    ]
  }).flat()
}

function snapOf(messages: ChatMessage[], session: Record<string, unknown> = {}, global: Record<string, unknown> = {}): Snapshot {
  return fold(null, { Snapshot: {
    foreground_id: "s",
    sessions: [{ id: "s", name: "S", messages, resolved_model_id: "claude-sonnet-4-5", ...session }],
    global: { mode: "Chat", palette: "dark", input: "", cursor: 0, status: "ready", current_version: "0.4.5", command_palette: [], file_palette: [], ...global },
  } })!
}

const find = (node: any): ScrollBoxRenderable | undefined => node instanceof ScrollBoxRenderable ? node : node.getChildren().map(find).find(Boolean)

/**
 * A chat whose daemon echoes drafts and, on Enter with a prompt while idle, appends it and
 * starts a streaming reply.
 */
async function mount(initial: Snapshot, options: { width?: number; height?: number; history?: HistoryAccess } = {}) {
  const sent: Request[] = []
  let setSnap: (update: (snap: Snapshot) => Snapshot) => void = () => {}
  let latest = initial
  function Harness() {
    const renderer = useRenderer()
    const style = useMemo(() => SyntaxStyle.fromStyles({}, renderer.nativeScene), [renderer])
    const [snap, set] = useState(initial)
    latest = snap
    setSnap = (update) => set((current) => { latest = update(current); return latest })
    const handlers = useMemo(() => ({
      send: (request: unknown) => {
        const body = request as Request
        sent.push(body)
        if (body.SendKey?.code !== "Enter") return
        setTimeout(() => set((s) => {
          const text = s.global.input
          if (text.trim() === "" || text.startsWith("/")) return s
          const session = s.sessions[0]!
          if (session.waiting) return { ...s, global: { ...s.global, input: "", cursor: 0 } }
          const reply = { streaming: "streaming reply tokens", waiting: true, working: true }
          if ((session.base ?? 0) + session.messages.length < session.total) {
            // Detached: the new prompt is beyond the loaded range.
            return { ...s, global: { ...s.global, input: "", cursor: 0 }, sessions: [{ ...session, total: session.total + 1, ...reply }] }
          }
          const messages = [...session.messages, { role: "user" as const, content: text }]
          const total = (session.base ?? 0) + messages.length
          return {
            ...s,
            global: { ...s.global, input: "", cursor: 0 },
            sessions: [{ ...session, messages, total, streaming: "streaming reply tokens", waiting: true, working: true }],
          }
        }), 0)
      },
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
    return <Chat snap={snap} theme={themeFor("dark")} syntaxStyle={style} focused send={handlers.send} sendTracked={handlers.sendTracked} onFlushError={() => {}} history={options.history} />
  }
  const view = await testRender(<Harness />, { width: options.width ?? 80, height: options.height ?? 18, kittyKeyboard: true })
  const wait = async (ms: number) => { await act(async () => { await new Promise((resolve) => setTimeout(resolve, ms)) }) }
  const settle = async (passes = 3) => {
    for (let i = 0; i < passes; i++) { await wait(30); await act(async () => { await view.waitForVisualIdle() }) }
  }
  await settle()
  const box = find(view.renderer.root)!
  const frame = () => view.captureCharFrame()
  /** The frame once `text` is on it. Markdown bodies paint a few frames late, later on a loaded run. */
  const shows = async (text: string) => {
    const end = Date.now() + 3000
    while (!frame().includes(text) && Date.now() < end) await settle(1)
    return frame()
  }
  // Wait for the newest reply's body before any test reads the frame.
  const tail = initial.sessions[0]?.messages.at(-1)
  if (!options.history && tail?.role === "assistant" && typeof tail.content === "string") await shows(tail.content.split("\n").at(-1)!.slice(0, 20))
  const atBottom = () => box.scrollTop >= box.scrollHeight - (box.viewport?.height ?? box.height) - 1
  const wheel = async (direction: "up" | "down", times: number) => {
    for (let i = 0; i < times; i++) {
      await act(async () => { await view.mockMouse.scroll(box.x + 2, box.y + 2, direction) })
      await wait(5)
    }
    await settle()
  }
  const press = async (fire: () => void) => { await act(async () => { fire() }); await settle() }
  const type = async (text: string) => { await act(async () => { await view.mockInput.typeText(text) }); await settle() }
  const done = async () => { await act(async () => { await view.dispose() }) }
  const requests = () => sent.filter((item) => !item.ReplaceInput)
  return { view, box, sent, requests, frame, shows, atBottom, wheel, press, type, settle, done, setSnap: (update: (snap: Snapshot) => Snapshot) => act(async () => { setSnap(update) }), snap: () => latest }
}

test("submitFollows: only a submit that starts a turn jumps", () => {
  const rows: [string, boolean, boolean, number, boolean][] = [
    ["next", false, false, 0, true],
    ["  next", false, false, 0, true],
    ["next", true, false, 0, false],
    ["next", false, true, 0, false],
    ["", false, false, 0, false],
    ["   ", false, false, 0, false],
    ["", false, false, 1, true],
    ["", true, false, 1, false],
    ["/help", false, false, 0, false],
    [" /clear", false, false, 0, false],
    ["!ls", false, false, 0, true],
    ["!ls", true, false, 0, false],
    ["!", false, false, 0, false],
    ["!  ", false, false, 0, false],
  ]
  for (const [text, waiting, palette, staged, want] of rows) expect([text, waiting, palette, staged, submitFollows(text, waiting, palette, staged)]).toEqual([text, waiting, palette, staged, want])
})

test("scrolled up: the hint shows without requests, and a send jumps to the new message and its reply", async () => {
  const m = await mount(snapOf(turns(12)))
  try {
    expect(m.frame()).toContain("paragraph 11.1")
    expect(m.frame()).not.toContain(HINT)
    await m.wheel("up", 6)
    const frame = m.frame()
    expect(frame).toContain(HINT)
    expect(frame).not.toContain("paragraph 11.1")
    expect(m.sent).toEqual([])

    await m.type("next")
    await m.press(() => m.view.mockInput.pressEnter())
    await m.settle(4)
    const after = await m.shows("streaming reply tokens")
    expect(after).toContain("next")
    expect(after).toContain("streaming reply tokens")
    expect(after).not.toContain(HINT)
    expect(m.atBottom()).toBe(true)
    expect(m.requests()).toEqual([{ SendKey: { code: "Enter", mods: 0 } }])
  } finally { await m.done() }
})

test("a follow-up queued while a turn runs keeps the reading position", async () => {
  const m = await mount(snapOf(turns(12), { waiting: true, working: true }))
  try {
    await m.wheel("up", 6)
    const top = m.box.scrollTop
    expect(m.frame()).toContain(HINT)
    await m.type("later")
    await m.press(() => m.view.mockInput.pressEnter())
    await m.settle(4)
    expect(m.box.scrollTop).toBe(top)
    expect(m.frame()).toContain(HINT)
    // Queue only: no interrupt from the composer.
    expect(m.requests().filter((r) => r.InterruptAndSubmit || r.InterruptTurn)).toEqual([])
    expect(m.requests()).toEqual([{ SendKey: { code: "Enter", mods: 0 } }])
  } finally { await m.done() }
})

test("a slash command while scrolled up leaves the offset alone", async () => {
  const m = await mount(snapOf(turns(12)))
  try {
    await m.wheel("up", 6)
    const top = m.box.scrollTop
    await m.type("/help")
    // No palette rows in this snapshot: Enter submits the command.
    await m.press(() => m.view.mockInput.pressEnter())
    await m.settle(3)
    expect(m.box.scrollTop).toBe(top)
    expect(m.frame()).toContain(HINT)
  } finally { await m.done() }
})

test("Ctrl+End and End on an empty draft return to the bottom; End with a draft stays line end", async () => {
  const m = await mount(snapOf(turns(12)))
  try {
    await m.wheel("up", 6)
    expect(m.frame()).toContain(HINT)
    await m.press(() => m.view.mockInput.pressKey("END"))
    expect(m.atBottom()).toBe(true)
    expect(m.frame()).not.toContain(HINT)
    expect(m.frame()).toContain("paragraph 11.1")

    await m.wheel("up", 6)
    expect(m.frame()).toContain(HINT)
    await m.press(() => m.view.mockInput.pressKey("END", { ctrl: true }))
    expect(m.atBottom()).toBe(true)
    expect(m.frame()).not.toContain(HINT)

    await m.wheel("up", 6)
    await m.type("draft")
    const top = m.box.scrollTop
    const before = m.requests().length
    // Move the caret off the end so End visibly works as line end.
    await m.press(() => m.view.mockInput.pressKey("HOME"))
    await m.press(() => m.view.mockInput.pressKey("END"))
    expect(m.box.scrollTop).toBe(top)
    expect(m.frame()).toContain(HINT)
    expect(m.requests().length).toBe(before)
    expect(m.sent.filter((r) => r.SendKey)).toEqual([])
  } finally { await m.done() }
})

test("clicking the Latest hint follows again", async () => {
  const m = await mount(snapOf(turns(12)))
  try {
    await m.wheel("up", 6)
    const frame = m.frame()
    const row = frame.split("\n").findIndex((line) => line.includes(HINT))
    expect(row).toBeGreaterThanOrEqual(0)
    const col = frame.split("\n")[row]!.indexOf(HINT)
    await m.press(() => { void m.view.mockMouse.click(col + 2, row) })
    await m.settle(3)
    expect(m.atBottom()).toBe(true)
    expect(m.frame()).not.toContain(HINT)
    expect(m.box.stickyScroll).toBe(true)
    expect(m.sent).toEqual([])
  } finally { await m.done() }
})

test("PgUp and PgDn move the transcript by one viewport less a row", async () => {
  const m = await mount(snapOf(turns(12)))
  try {
    // The sticky prompt band can take a row from the viewport after a step: measure each time.
    const step = async (key: string, sign: number) => {
      const top = m.box.scrollTop
      const view = m.box.viewport.height
      await m.press(() => m.view.mockInput.pressKey(key))
      expect(m.box.scrollTop).toBe(top + sign * (view - 1))
    }
    expect(m.box.scrollTop).toBeGreaterThan(2 * m.box.viewport.height)
    await step(PGUP, -1)
    expect(m.frame()).toContain(HINT)
    await step(PGUP, -1)
    await step(PGDN, 1)
    await m.press(() => m.view.mockInput.pressKey(PGDN))
    await m.press(() => m.view.mockInput.pressKey(PGDN))
    expect(m.atBottom()).toBe(true)
    expect(m.box.stickyScroll).toBe(true)
    expect(m.frame()).not.toContain(HINT)
    expect(m.sent).toEqual([])
  } finally { await m.done() }
})

test("a send from a detached view asks for the tail and shows it after it lands", async () => {
  const all = turns(100)
  const total = all.length
  const fetches: { id: string; at: unknown }[] = []
  let landTail: () => Promise<void> = async () => {}
  const access: HistoryAccess = {
    fetch: (id, at) => {
      fetches.push({ id, at })
      if (!("before" in at) || at.before !== total) return Promise.resolve(false)
      return new Promise((resolve) => {
        landTail = async () => {
          const grown = [...all, { role: "user" as const, content: "next" }]
          // The link resolves once the page is in the session the pane is given next.
          await m.setSnap((s) => ({ ...s, sessions: [{ ...s.sessions[0]!, base: grown.length - 20, total: grown.length, messages: grown.slice(-20) }] }))
          resolve(true)
        }
      })
    },
    view: () => {},
  }
  const m = await mount(snapOf(all.slice(0, 20), { messages_base: 0, messages_total: total, history_epoch: 1 }), { history: access })
  try {
    expect(m.snap().sessions[0]!.total).toBe(total)
    expect(m.frame()).not.toContain("question number 99")
    await m.type("next")
    await m.press(() => m.view.mockInput.pressEnter())
    expect(fetches).toEqual([{ id: "s", at: { before: total } }])
    await landTail()
    await m.settle(5)
    expect(fetches.length).toBe(1)
    const frame = m.frame()
    expect(frame).toContain("next")
    expect(frame).toContain("streaming reply tokens")
    expect(m.atBottom()).toBe(true)
    expect(m.box.stickyScroll).toBe(true)
  } finally { await m.done() }
})

test("Ctrl+R resend jumps when idle and keeps the position while a turn runs", async () => {
  const m = await mount(snapOf(turns(12)))
  try {
    await m.wheel("up", 6)
    await m.press(() => m.view.mockInput.pressKey("r", { ctrl: true }))
    expect(m.requests()).toEqual([{ SendKey: { code: { Char: "r" }, mods: 2 } }])
    expect(m.atBottom()).toBe(true)
    expect(m.frame()).not.toContain(HINT)
  } finally { await m.done() }

  const n = await mount(snapOf(turns(12), { waiting: true, working: true }))
  try {
    await n.wheel("up", 6)
    const top = n.box.scrollTop
    await n.press(() => n.view.mockInput.pressKey("r", { ctrl: true }))
    expect(n.requests()).toEqual([{ SendKey: { code: { Char: "r" }, mods: 2 } }])
    expect(n.box.scrollTop).toBe(top)
    expect(n.frame()).toContain(HINT)
  } finally { await n.done() }
})
