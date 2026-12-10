import { expect, test } from "bun:test"
import { act, useEffect, useMemo, useState } from "react"
import { SyntaxStyle } from "@opentui/core"
import { useRenderer } from "@opentui/react"
import { testRender } from "@opentui/react/test-utils"
import { approvalDetail, Chat, fitSegments } from "./chat.tsx"
import { fitRow, paletteRows } from "./palette.ts"
import { SessionScreen } from "./session.tsx"
import { decodeFrames, encodeFrame, fold, type Snapshot } from "./protocol.ts"
import { themeFor } from "./theme.ts"
import type { DaemonTransport } from "./transport.ts"

type Request = Record<string, any>

// The daemon's real command list (src-agent/src/controller/command.rs), so widths are honest.
const COMMANDS: [string, string][] = [
  ["/new", "Start a new session"],
  ["/resume", "Resume a saved session"],
  ["/settings", "Open settings"],
  ["/internet", "Toggle internet mode (simple / full)"],
  ["/extension", "Manage extensions"],
  ["/store", "Browse and install extensions from the koma.run marketplace"],
  ["/security", "Hand this session to the secure room"],
  ["/remote", "Manage remote SSH hosts and sessions"],
  ["/task", "Run an agent on a task, or open the sub-agents viewer (no args)"],
  ["/model", "Choose a role and switch its model (/model help for docs)"],
  ["/bash", "Manage bash jobs (FG + background)"],
  ["/todo", "View the session task list"],
  ["/skill", "Load or unload agent skills"],
  ["/cd", "Change the session working directory"],
  ["/adddir", "Add a directory to the workspace roots"],
  ["/compact", "Summarize and compact the conversation"],
  ["/clear", "Clear the chat history (keeps system prompt + archive)"],
  ["/usage", "Show the cost and token usage dashboard"],
  ["/rename", "Rename the current session"],
  ["/select", "Print the full history to the terminal for native copy"],
  ["/notification", "Search saved session and App notifications"],
  ["/help", "List the available commands"],
  ["/update", "Install the latest koma and reopen this session"],
  ["/quit", "Quit koma"],
]
const palette = COMMANDS.map(([name, desc]) => ({ name, desc }))
const visibleNames = COMMANDS.map(([name]) => name).filter((name) => name !== "/select")

function snapOf(global: Record<string, unknown> = {}, session: Record<string, unknown> = {}): Snapshot {
  return fold(null, { Snapshot: {
    foreground_id: "s",
    sessions: [{ id: "s", name: "S", messages: [], resolved_model_id: "claude-sonnet-4-5", ...session }],
    global: { mode: "Chat", palette: "dark", input: "", cursor: 0, status: "ready", current_version: "0.4.5", command_palette: [], file_palette: [], ...global },
  } })!
}

let setSnap: (update: (snap: Snapshot) => Snapshot) => void = () => {}

function Harness({ initial, sent, rewind }: { initial: Snapshot; sent: Request[]; rewind?: { entries: string[]; selected: number } }) {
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
  // The app root pads two columns on each side.
  return (
    <box paddingLeft={2} paddingRight={2} flexGrow={1}>
      <Chat snap={snap} theme={themeFor("dark")} syntaxStyle={style} focused={!rewind} rewind={rewind ?? null} send={handlers.send} sendTracked={handlers.sendTracked} onFlushError={() => {}} />
    </box>
  )
}

async function mount(initial: Snapshot, width: number, height: number, rewind?: { entries: string[]; selected: number }) {
  const sent: Request[] = []
  const view = await testRender(<Harness initial={initial} sent={sent} rewind={rewind} />, { width, height, kittyKeyboard: true })
  const wait = async (ms: number) => { await act(async () => { await new Promise((resolve) => setTimeout(resolve, ms)) }) }
  const settle = async () => { await wait(60); for (let i = 0; i < 2; i++) await act(async () => { await view.waitForVisualIdle() }) }
  await settle()
  const keys = () => sent.filter((item) => item.SendKey).map((item) => item.SendKey)
  const frame = () => view.captureCharFrame()
  const lines = () => frame().split("\n")
  const done = async () => { await act(async () => { await view.dispose() }) }
  return { view, sent, keys, frame, lines, settle, done }
}

/** The rows between the popup's top and bottom border. */
function popupRows(lines: string[], title: string): string[] {
  const top = lines.findIndex((line) => line.includes(title))
  const bottom = lines.findIndex((line, index) => index > top && line.includes("╰"))
  return lines.slice(top + 1, bottom)
}

for (const [width, height] of [[50, 24], [80, 18]] as const) {
  test(`slash palette rows are one line each and the highlight stays visible / ${width}×${height}`, async () => {
    const visible = paletteRows(height)
    for (const selected of [0, palette.length - 1, palette.findIndex((row) => row.name === "/resume")]) {
      const m = await mount(snapOf({ input: "/", cursor: 1, command_palette: palette, palette_sel: selected }), width, height)
      try {
        const rows = popupRows(m.lines(), "commands")
        expect(rows.length).toBe(visible)
        // Each row starts with its own command name: no wrapped description tails.
        for (const row of rows) expect(row).toMatch(/│ \/[a-z]+/)
        const names = rows.map((row) => row.match(/\/[a-z]+/)![0])
        const wanted = palette[selected]!.name
        expect(names).toContain(wanted)
        // Names are consecutive in the list, so nothing vanished from the window.
        const first = visibleNames.indexOf(names[0]!)
        expect(names).toEqual(visibleNames.slice(first, first + visible))
        // At 50 columns long descriptions are cut, and end in an ellipsis inside the frame.
        if (width === 50) expect(rows.some((row) => row.includes("…"))).toBe(true)
        for (const row of rows) expect(row.trimEnd().endsWith("│")).toBe(true)
      } finally { await m.done() }
    }
  })
}

test("the popup never squeezes the transcript below three rows at 80×18", async () => {
  const m = await mount(snapOf({ input: "/", cursor: 1, command_palette: palette, palette_sel: 0 }, { messages: [{ role: "user", content: "first" }, { role: "assistant", content: "one\ntwo\nthree\nfour\nfive" }] }), 80, 18)
  try {
    const lines = m.lines()
    const popupTop = lines.findIndex((line) => line.includes("commands"))
    // Everything above the popup: the transcript (and the top padding row).
    expect(popupTop).toBeGreaterThanOrEqual(4)
  } finally { await m.done() }
})

test("@ file palette cuts paths at the head so the file names stay apart", async () => {
  const files = [
    "src-agent/src/app/runtime/event_loop/daemon/hub/requests_turn.rs",
    "src-agent/src/app/runtime/event_loop/daemon/hub/requests_menu.rs",
  ]
  const m = await mount(snapOf({ input: "@src", cursor: 4, file_palette: files, palette_sel: 0 }), 50, 24)
  try {
    const rows = popupRows(m.lines(), "files").filter((row) => row.includes("…"))
    expect(rows.length).toBe(2)
    expect(rows[0]).toMatch(/│ …\S*requests_turn\.rs +│/)
    expect(rows[1]).toMatch(/│ …\S*requests_menu\.rs +│/)
  } finally { await m.done() }
})

test("popup and rewind titles show the position when rows are clipped", async () => {
  const m = await mount(snapOf({ input: "/", cursor: 1, command_palette: palette, palette_sel: 2 }), 80, 24)
  try {
    expect(m.frame()).toContain(` commands 3/${visibleNames.length} `)
  } finally { await m.done() }
  const entries = Array.from({ length: 12 }, (_, index) => `message ${index}`)
  const r = await mount(snapOf(), 80, 24, { entries, selected: 4 })
  try {
    expect(r.frame()).toContain(" edit a previous message · newest last 5/12 ")
  } finally { await r.done() }
  const few = await mount(snapOf({ input: "/he", cursor: 3, command_palette: [{ name: "/help", desc: "List" }], palette_sel: 0 }), 80, 24)
  try {
    expect(few.frame()).toContain(" commands ")
    expect(few.frame()).not.toContain("1/1")
  } finally { await few.done() }
})

test("the wheel moves the popup and rewind windows without sending anything", async () => {
  const m = await mount(snapOf({ input: "/", cursor: 1, command_palette: palette, palette_sel: 0 }), 80, 24)
  try {
    const before = popupRows(m.lines(), "commands")
    const at = m.lines().findIndex((line) => line.includes("commands")) + 2
    for (let i = 0; i < 3; i++) { await act(async () => { await m.view.mockMouse.scroll(10, at, "down") }); await m.settle() }
    await m.settle()
    const after = popupRows(m.lines(), "commands")
    expect(after[0]).toContain(before[3]!.match(/\/[a-z]+/)![0])
    expect(m.sent.filter((item) => !item.ReplaceInput)).toEqual([])
  } finally { await m.done() }
  const entries = Array.from({ length: 12 }, (_, index) => `message ${index}`)
  const r = await mount(snapOf(), 80, 24, { entries, selected: 0 })
  try {
    const at = r.lines().findIndex((line) => line.includes("edit a previous message")) + 2
    await act(async () => { await r.view.mockMouse.scroll(10, at, "down") })
    await act(async () => { await r.view.mockMouse.scroll(10, at, "down") })
    await r.settle()
    expect(r.frame()).not.toContain("message 0 ")
    expect(r.frame()).toContain("message 8")
    expect(r.sent).toEqual([])
  } finally { await r.done() }
})

test("a click on the highlighted palette row sends Enter; on another row it moves the highlight", async () => {
  const m = await mount(snapOf({ input: "/", cursor: 1, command_palette: palette, palette_sel: 0 }), 80, 24)
  try {
    const lines = m.lines()
    const second = lines.findIndex((line) => line.includes("/resume"))
    await act(async () => { await m.view.mockMouse.click(10, second) })
    await m.settle()
    expect(m.keys()).toEqual([{ code: "Down", mods: 0 }])
    await act(async () => { setSnap((s) => ({ ...s, global: { ...s.global, palette_sel: 1 } })) })
    await m.settle()
    m.sent.length = 0
    await act(async () => { await m.view.mockMouse.click(10, second) })
    await m.settle()
    expect(m.keys()).toEqual([{ code: "Enter", mods: 0 }])
  } finally { await m.done() }
})

test("a click on the highlighted rewind row rewinds; on another row it moves", async () => {
  const entries = ["first", "second", "third"]
  const r = await mount(snapOf(), 80, 24, { entries, selected: 0 })
  try {
    const lines = r.lines()
    await act(async () => { await r.view.mockMouse.click(10, lines.findIndex((line) => line.includes("third"))) })
    await r.settle()
    expect(r.keys()).toEqual([{ code: "Down", mods: 0 }, { code: "Down", mods: 0 }])
    r.sent.length = 0
    await act(async () => { await r.view.mockMouse.click(10, lines.findIndex((line) => line.includes("first"))) })
    await r.settle()
    // The move to "third" is still in flight, so "first" is not the highlighted row yet.
    expect(r.keys()).toEqual([{ code: "Up", mods: 0 }, { code: "Up", mods: 0 }])
  } finally { await r.done() }
  const h = await mount(snapOf(), 80, 24, { entries, selected: 1 })
  try {
    await act(async () => { await h.view.mockMouse.click(10, h.lines().findIndex((line) => line.includes("second"))) })
    await h.settle()
    expect(h.keys()).toEqual([{ code: "Enter", mods: 0 }])
  } finally { await h.done() }
})

test("rewind rows end in an ellipsis inside the frame and the hint fits the width", async () => {
  const long = `${"a shared prefix that runs on ".repeat(6)}and a different end`
  for (const width of [50, 80]) {
    const r = await mount(snapOf(), width, 24, { entries: [long, "short"], selected: 0 })
    try {
      const lines = r.lines()
      const row = lines.find((line) => line.includes("a shared prefix"))!
      expect(row).toMatch(/…\s*│/)
      const hint = lines.find((line) => line.includes("Cancel (esc)"))!
      expect(hint).toMatch(/│.*Cancel \(esc\)\s*│/)
      if (width === 80) expect(hint).toContain("Select (↑↓) · Page (pgup/pgdn) · Rewind (enter) · Cancel (esc)")
      else expect(hint).toContain("Rewind (enter) · Cancel (esc)")
    } finally { await r.done() }
  }
})

test("rewind rows are numbered, the newest is tagged, and the box fits a short list / 80x24", async () => {
  const r = await mount(snapOf(), 80, 24, { entries: ["Where is settle used?", "Refactor the paint loop", "Where is settle used?"], selected: 2 })
  try {
    const lines = r.lines()
    const top = lines.findIndex((line) => line.includes("edit a previous message · newest last"))
    expect(top).toBeGreaterThanOrEqual(0)
    expect(lines[top + 1]).toMatch(/│ #1 Where is settle used\? +│/)
    expect(lines[top + 2]).toContain("#2 Refactor the paint loop")
    expect(lines[top + 3]).toMatch(/#3 Where is settle used\? · latest +│/)
    // Three entries, the hint and the border: no empty rows.
    expect(lines[top + 4]).toContain("Cancel (esc)")
    expect(lines[top + 5]).toMatch(/╰─+╯/)
  } finally { await r.done() }
})

test("fitRow keeps the label and shortens the description first", () => {
  expect(fitRow("/help", "List the available commands", 40)).toEqual({ label: "/help", detail: "List the available commands" })
  expect(fitRow("/help", "List the available commands", 20)).toEqual({ label: "/help", detail: "List the ava…" })
  expect(fitRow("a/b/c/file.rs", "", 8, true)).toEqual({ label: "…file.rs", detail: "" })
  expect(fitRow("a long title here", "", 8)).toEqual({ label: "a long …", detail: "" })
  expect(fitSegments(["a", "bb", "Esc x"], [1, 0], 7)).toBe("Esc x")
})

test("approval payload reads as key lines with real newlines", () => {
  expect(approvalDetail(JSON.stringify({ path: "a.txt", content: "line one\nline two", n: 3 })))
    .toBe("path: a.txt\ncontent:\n  line one\n  line two\nn: 3")
  expect(approvalDetail("not json")).toBe("not json")
})

// ---- Approval through the session screen, so the real key routing runs. ----

class Transport implements DaemonTransport {
  readonly remote = true
  requests: any[] = []
  receive: (bytes: Uint8Array) => void = () => {}
  constructor(private readonly args: string, private readonly name = "write") {}
  async open(_id: string, receive: (bytes: Uint8Array) => void) {
    this.receive = receive
    this.emit({ Hello: { version: "fixture" } })
  }
  emit(event: unknown) { this.receive(encodeFrame({ event })) }
  write(bytes: Uint8Array) {
    for (const request of decodeFrames(bytes) as any[]) {
      this.requests.push(request)
      if (request.Attach) this.emit({ Snapshot: {
        foreground_id: "s",
        sessions: [{ id: "s", messages: [], awaiting_approval: true, tool_idx: 0, pending_tool_calls: [{ id: "call-1", function: { name: this.name, arguments: this.args } }] }],
        global: { mode: "Chat", input: "keep this draft", cursor: 15 },
      } })
      if (request === "GetMenuCapabilities") this.emit({ MenuCapabilities: { version: 1 } })
    }
    return bytes.length
  }
  end() {}
  close() {}
  /** What the user did: keys, edits and decisions, without the attach handshake. */
  actions() { return this.requests.filter((r) => r.SendKey || r.ReplaceInput || r.ApproveTool || r.PlanDecision) }
}

const pause = (ms = 40) => new Promise((resolve) => setTimeout(resolve, ms))

async function openApproval(args: string, width: number, height: number) {
  const transport = new Transport(args)
  function Screen() {
    const renderer = useRenderer()
    const style = useMemo(() => SyntaxStyle.fromStyles({}, renderer.nativeScene), [renderer])
    useEffect(() => () => style.destroy(), [style])
    return (
      <box paddingLeft={2} paddingRight={2} flexGrow={1}>
        <SessionScreen id="s" transport={transport} syntaxStyle={style} onExit={() => {}} onHome={() => {}} onOpen={() => {}} onRemote={() => {}} onPalette={() => {}} />
      </box>
    )
  }
  let view!: Awaited<ReturnType<typeof testRender>>
  await act(async () => { view = await testRender(<Screen />, { width, height, exitOnCtrlC: false, kittyKeyboard: true }); await pause(120) })
  for (let i = 0; i < 2; i++) await act(async () => { await view.waitForVisualIdle() })
  const press = async (name: string, modifiers?: { shift?: boolean }) => {
    const raw = name === "PAGEDOWN" ? "\x1b[6~" : name === "PAGEUP" ? "\x1b[5~" : null
    await act(async () => {
      if (raw) view.renderer.stdin.emit("data", Buffer.from(raw))
      else view.mockInput.pressKey(name as Parameters<typeof view.mockInput.pressKey>[0], modifiers)
      await pause()
    })
    await act(async () => { await view.waitForVisualIdle() })
  }
  return { transport, view, press, frame: () => view.captureCharFrame(), done: async () => { await act(async () => { await view.dispose() }) } }
}

const LONG_CONTENT = Array.from({ length: 30 }, (_, index) => `row ${index}`).join("\n")

for (const [width, height] of [[50, 24], [80, 18]] as const) {
  test(`approval scrolls its detail, commits only a moved highlight, and leaves the draft alone / ${width}×${height}`, async () => {
    const a = await openApproval(JSON.stringify({ path: "notes.txt", content: LONG_CONTENT }), width, height)
    try {
      const first = a.frame()
      // Real lines, not escaped JSON.
      expect(first).toContain("path: notes.txt")
      expect(first).not.toContain("\\n")
      expect(first).toContain("keep this draft")
      expect(first).not.toContain("row 20")
      await a.press("PAGEDOWN")
      await a.press("PAGEDOWN")
      await a.press("PAGEDOWN")
      expect(a.frame()).not.toContain("path: notes.txt")
      await a.press("END")
      expect(a.frame()).toContain("row 29")
      await a.press("HOME")
      expect(a.frame()).toContain("path: notes.txt")
      await a.press("ARROW_DOWN")
      await a.press("ARROW_UP")
      // Enter before the highlight moved commits nothing.
      await a.press("RETURN")
      expect(a.transport.actions()).toEqual([])
      // The highlight starts on Deny; Right moves it to Approve, then Enter commits.
      await a.press("ARROW_RIGHT")
      expect(a.transport.actions()).toEqual([])
      await a.press("RETURN")
      expect(a.transport.actions()).toEqual([{ ApproveTool: { approve: true, call_id: "call-1" } }])
      expect(a.frame()).toContain("keep this draft")
    } finally { await a.done() }
  })
}

test("approval Tab and Left move the highlight; Enter commits Deny after a full cycle", async () => {
  const a = await openApproval(JSON.stringify({ command: "ls" }), 80, 24)
  try {
    await a.press("TAB")
    await a.press("ARROW_LEFT")
    // Tab moved Deny to Approve, Left moved it back to Deny.
    await a.press("RETURN")
    expect(a.transport.actions()).toEqual([{ ApproveTool: { approve: false, call_id: "call-1" } }])
  } finally { await a.done() }
})

test("approval y/n/Esc still decide at once", async () => {
  const a = await openApproval(JSON.stringify({ command: "ls" }), 80, 24)
  try {
    await a.press("y")
    expect(a.transport.actions()).toEqual([{ ApproveTool: { approve: true, call_id: "call-1" } }])
  } finally { await a.done() }
})
