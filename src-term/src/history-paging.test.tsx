import { afterEach, expect, test } from "bun:test"
import { act, useEffect, useMemo, useState } from "react"
import { SyntaxStyle, ScrollBoxRenderable } from "@opentui/core"
import { useRenderer } from "@opentui/react"
import { testRender } from "@opentui/react/test-utils"
import { HistoryPane, type HistoryAccess, type HistoryPager } from "./chat.tsx"
import { clipboard, type ClipboardDeps } from "./copy.ts"
import { LOADED_BYTES, loadedBytes, messageSize, TOOL_PREVIEW_CHARS } from "./history.ts"
import { decodeFrames, encodeFrame, type ChatMessage, type Snapshot } from "./protocol.ts"
import { SessionScreen, streamTranscript } from "./session.tsx"
import { DaemonLink, isStreamDelta, STREAM_FRAME_MS, type DaemonLinkOptions } from "./socket.ts"
import { themeFor } from "./theme.ts"
import type { DaemonTransport } from "./transport.ts"

// ─── a daemon that implements the history_window contract ────────────────────

type Window = { tail_messages: number; tail_bytes: number }

/** `ipc/snapshot/window.rs` `tail_start`, over the client's own `messageSize`. */
function tailStart(msgs: ChatMessage[], window: Window): number {
  const end = msgs.length
  let start = end
  let bytes = 0
  while (start > 0) {
    const size = messageSize(msgs[start - 1]!)
    const kept = end - start
    if (kept >= window.tail_messages || (kept > 0 && bytes + size > window.tail_bytes)) break
    bytes += size
    start--
  }
  let fwd = start
  while (fwd < end && msgs[fwd]!.role === "tool") fwd++
  if (fwd < end) return fwd
  return backToNonTool(msgs, start)
}

function backToNonTool(msgs: ChatMessage[], start: number): number {
  let s = start
  while (s < msgs.length && s > 0 && msgs[s]!.role === "tool") s--
  return s < msgs.length && msgs[s]!.role === "tool" ? start : s
}

/** `page_range`: exactly one of before / after. */
function pageRange(msgs: ChatMessage[], before: number | undefined, after: number | undefined, maxMessages: number, maxBytes: number): [number, number] {
  const len = msgs.length
  let start: number
  let end: number
  if (after != null && before == null) {
    start = Math.min(after, len)
    end = start
    let bytes = 0
    while (end < len) {
      const size = messageSize(msgs[end]!)
      const kept = end - start
      if (kept >= maxMessages || (kept > 0 && bytes + size > maxBytes)) break
      bytes += size
      end++
    }
  } else {
    end = Math.min(before ?? len, len)
    start = end
    let bytes = 0
    while (start > 0) {
      const size = messageSize(msgs[start - 1]!)
      const kept = end - start
      if (kept >= maxMessages || (kept > 0 && bytes + size > maxBytes)) break
      bytes += size
      start--
    }
  }
  return start < end ? [backToNonTool(msgs, start), end] : [start, end]
}

const RESULT = "r".repeat(25 * 1024)
/**
 * Reply text that keeps the loaded range heavy. The client keeps only a 4 KiB preview of
 * each 25 KiB result, so without it a turn would load about 17 KB and the range would
 * rarely reach `LOADED_BYTES`.
 */
const FILL = "Some content to wrap. ".repeat(190)

/** One turn of about 104 KB on the daemon (about 21 KB loaded): a prompt, four calls with their results, and a reply. */
function turn(i: number): ChatMessage[] {
  const calls = [0, 1, 2, 3].flatMap((k): ChatMessage[] => [
    { role: "assistant", content: `Reading ${k} for ${i}.`, tool_calls: [{ id: `c${i}_${k}`, type: "function", function: { name: "read_file", arguments: `{"path":"f${i}_${k}.rs"}` } }] },
    { role: "tool", content: RESULT, tool_call_id: `c${i}_${k}` },
  ])
  return [
    { role: "user", content: `Prompt ${i}.` },
    ...calls,
    { role: "assistant", content: `Reply ${i}.\n` + FILL },
  ]
}

/** Messages per turn. */
const PER_TURN = 10

class FakeDaemon implements DaemonTransport {
  readonly remote = true
  messages: ChatMessage[]
  epoch = 7_000_000
  window: Window | null = null
  capabilities = ["session_progress", "session_patch", "history_window"]
  requests: any[] = []
  turns: number
  /** Hold `GetHistory` answers until `release()`. */
  holdPages = false
  held: any[] = []
  /** Answer every `GetHistory` with no messages. */
  emptyPages = false
  private make: (i: number) => ChatMessage[]
  private receive: (bytes: Uint8Array) => void = () => {}
  private close: () => void = () => {}

  constructor(turns: number, make: (i: number) => ChatMessage[] = turn) {
    this.turns = turns
    this.make = make
    this.messages = Array.from({ length: turns }, (_, i) => make(i)).flat()
  }
  async open(_id: string, receive: (bytes: Uint8Array) => void, close: () => void) {
    this.receive = receive
    this.close = close
    this.emit({ Hello: { version: "fixture", capabilities: this.capabilities } })
  }
  emit(event: unknown) { this.receive(encodeFrame({ event })) }
  snapshot() {
    const windowed = this.window && this.capabilities.includes("history_window")
    const base = windowed ? tailStart(this.messages, this.window!) : 0
    const session = {
      id: "s",
      messages: this.messages.slice(base),
      ...(windowed ? { messages_base: base, messages_total: this.messages.length, history_epoch: this.epoch } : {}),
    }
    this.emit({ Snapshot: { foreground_id: "s", sessions: [session], global: { mode: "Chat" } } })
  }
  append(count: number) {
    for (let k = 0; k < count; k++) {
      const from_index = this.messages.length
      const added = this.make(this.turns++)
      this.messages.push(...added)
      this.emit({ Delta: { SessionProgress: { session_id: "s", from_index, messages: added, streaming: null, stream_reasoning: "", tokens_in: 1, tokens_out: 1, tokens_cached: 0, cost: 0 } } })
    }
  }
  rewind(turns: number) {
    this.messages = this.messages.slice(0, turns * PER_TURN)
    this.turns = turns
    this.epoch++
    this.snapshot()
  }
  write(bytes: Uint8Array) {
    for (const request of decodeFrames(bytes) as any[]) {
      this.requests.push(request)
      if (request?.Attach) {
        this.window = this.capabilities.includes("history_window") ? request.Attach.sync?.history_window ?? null : null
        this.snapshot()
      }
      if (request === "GetMenuCapabilities") this.emit({ MenuCapabilities: { version: 1 } })
      const ask = request?.GetHistory
      if (ask) this.answer(ask)
    }
    return bytes.length
  }
  release() {
    const held = this.held
    this.held = []
    for (const page of held) this.emit(page)
  }
  /** The page as the daemon builds it when the request arrives; a held one is sent later as it was. */
  private answer(ask: any) {
    const [from, to] = pageRange(this.messages, ask.before ?? undefined, ask.after ?? undefined, ask.max_messages, ask.max_bytes)
    const messages = this.emptyPages ? [] : this.messages.slice(from, to)
    const page = { HistoryPage: { request_id: ask.request_id, session_id: ask.session_id, from_index: this.emptyPages ? ask.before ?? from : from, total: this.messages.length, history_epoch: this.epoch, messages } }
    if (this.holdPages) this.held.push(page)
    else this.emit(page)
  }
  end() { this.close() }
  get pages() { return this.requests.filter((r) => r?.GetHistory).length }
}

// ─── harness ─────────────────────────────────────────────────────────────────

const turnBoxes = (box: ScrollBoxRenderable) => box.getChildren()[0]!.getChildren().filter((n) => String(n.id).startsWith("turn-"))
const rowBoxes = (box: ScrollBoxRenderable) =>
  turnBoxes(box).flatMap((t) => t.getChildren().filter((n) => /^(user|row)-/.test(String(n.id))))
const find = (node: any): ScrollBoxRenderable | undefined => node instanceof ScrollBoxRenderable ? node : node.getChildren().map(find).find(Boolean)

async function frame(view: { captureCharFrame: () => string; waitForVisualIdle: () => Promise<unknown> }): Promise<string> {
  for (let attempt = 0; ; attempt++) {
    try {
      return view.captureCharFrame()
    } catch (err) {
      if (attempt >= 50 || !String(err).includes("OutputBusy")) throw err
      await act(async () => { await Bun.sleep(10); await view.waitForVisualIdle() })
    }
  }
}

async function paneWith(daemon: FakeDaemon, size = { width: 80, height: 24 }) {
  let current: Snapshot | null = null
  let push: (snap: Snapshot | null) => void = (snap) => { current = snap }
  const link = new DaemonLink((snap) => push(snap), () => {}, daemon)
  await link.start("s")
  const access: HistoryAccess = {
    fetch: (id, at) => link.fetchHistory(id, at).then((page) => page != null),
    view: (id, view) => link.setView(id, view),
  }
  const latest: { current: (() => void) | null } = { current: null }
  const pager: { current: HistoryPager | null } = { current: null }
  function Screen() {
    const [snap, setSnap] = useState<Snapshot | null>(current ?? link.snap)
    useEffect(() => { push = (next) => setSnap(next); return () => { push = () => {} } }, [])
    const renderer = useRenderer()
    const style = useMemo(() => SyntaxStyle.fromStyles({}, renderer.nativeScene), [renderer])
    const session = snap?.sessions[0]
    return session ? <HistoryPane session={session} theme={themeFor("dark")} syntaxStyle={style} history={access} latestRef={latest} pagerRef={pager} /> : null
  }
  const view = await testRender(<Screen />, size)
  const idle = async (passes = 2) => {
    for (let i = 0; i < passes; i++) await act(async () => { await Bun.sleep(5); await view.waitForVisualIdle() })
  }
  await idle()
  const box = find(view.renderer.root)!
  const session = () => link.snap!.sessions[0]!
  const loaded = () => loadedBytes(session())
  const detached = () => session().base + session().messages.length < session().total
  const shows = async (text: string) => {
    // A body paints once the highlighter answers, which takes a while on a cold or loaded run.
    for (const end = Date.now() + 3000; Date.now() < end && !(await frame(view)).includes(text);) await idle(1)
    return await frame(view)
  }
  /** One page up from the top of the mounted rows; returns how far the anchor row moved. */
  const pageUp = async () => {
    await act(async () => { box.scrollTo(0) })
    await idle(1)
    const anchor = rowBoxes(box).find((n) => n.y + n.height > box.viewport.y)!
    const before = { id: anchor.id, y: anchor.y - box.viewport.y }
    await act(async () => { await view.mockMouse.scroll(box.x + 2, box.y + 2, "up") })
    await idle(3)
    const after = rowBoxes(box).find((n) => n.id === before.id)
    return after ? after.y - box.viewport.y - before.y : null
  }
  const pageDown = async () => {
    await act(async () => { box.scrollTo(box.scrollHeight); await view.mockMouse.scroll(box.x + 2, box.y + box.height - 3, "down") })
    await idle(3)
  }
  return { link, view, box, idle, session, loaded, detached, shows, pageUp, pageDown, latest, pager }
}

const saved: ClipboardDeps = { ...clipboard }
afterEach(() => { Object.assign(clipboard, saved) })

// ─── tests ───────────────────────────────────────────────────────────────────

test("a 30 MB history pages from the daemon with the loaded range bounded", async () => {
  const daemon = new FakeDaemon(300)
  const full = loadedBytes({ messages: daemon.messages })
  expect(full).toBeGreaterThan(29 * 1024 * 1024)
  const t = await paneWith(daemon)
  try {
    // Attach brings only the tail.
    expect(t.session().total).toBe(300 * PER_TURN)
    expect(t.session().base).toBeGreaterThan(0)
    expect(t.loaded()).toBeLessThanOrEqual(LOADED_BYTES)
    expect(await t.shows("Prompt 299.")).toContain("Prompt 299.")

    // Following the tail while 200 more turns arrive.
    const attachBase = t.session().base
    for (let batch = 0; batch < 20; batch++) {
      await act(async () => { daemon.append(10) })
      await t.idle(1)
      expect(t.loaded()).toBeLessThanOrEqual(LOADED_BYTES)
      expect(t.detached()).toBe(false)
    }
    expect(t.session().total).toBe(500 * PER_TURN)
    expect(await t.shows("Prompt 499.")).toContain("Prompt 499.")
    expect(daemon.pages).toBe(0)
    // The range filled up and its head was trimmed.
    expect(t.session().base).toBeGreaterThan(attachBase)
    expect(t.loaded()).toBeGreaterThan(LOADED_BYTES / 2)

    // All the way up to the first message, a page at a time.
    let steps = 0
    for (; steps < 400 && !(t.session().base === 0 && rowBoxes(t.box).some((n) => n.id === "user-0")); steps++) {
      const moved = await t.pageUp()
      expect(moved).toBe(0)
      expect(t.loaded()).toBeLessThanOrEqual(LOADED_BYTES)
    }
    expect(t.session().base).toBe(0)
    expect(t.detached()).toBe(true)
    expect(daemon.pages).toBeGreaterThan(10)
    await act(async () => { t.box.scrollTo(0) })
    expect(await t.shows("Prompt 0.")).toContain("Prompt 0.")

    // Back down: pages forward and follows the tail again.
    for (let i = 0; i < 600 && t.detached(); i++) {
      await t.pageDown()
      expect(t.loaded()).toBeLessThanOrEqual(LOADED_BYTES)
    }
    expect(t.detached()).toBe(false)
    // A scroll that lands on the bottom row follows the tail; a slow frame can need one more.
    for (let i = 0; i < 60 && !((await frame(t.view)).includes("Prompt 499.") && t.box.stickyScroll); i++) await t.pageDown()
    expect(t.box.stickyScroll).toBe(true)
    expect(await t.shows("Prompt 499.")).toContain("Prompt 499.")
    await act(async () => { daemon.append(1) })
    expect(await t.shows("Prompt 500.")).toContain("Prompt 500.")
    expect(t.loaded()).toBeLessThanOrEqual(LOADED_BYTES)
  } finally {
    t.link.detach()
    await act(async () => { await t.view.dispose() })
  }
}, 240_000)

test("Latest from the first message returns to the tail in one step, and a rewind while detached resets", async () => {
  const daemon = new FakeDaemon(300)
  const t = await paneWith(daemon)
  try {
    for (let i = 0; i < 400 && t.session().base > 0; i++) await t.pageUp()
    expect(t.session().base).toBe(0)
    expect(t.detached()).toBe(true)
    // Detached: the live reply is not drawn under the old rows.
    await act(async () => { daemon.emit({ Delta: { TokenAppended: { session_id: "s", text: "LIVE TOKENS" } } }) })
    await t.idle()
    expect(await frame(t.view)).not.toContain("LIVE TOKENS")

    const pages = daemon.pages
    await act(async () => { t.latest.current?.() })
    await t.idle(4)
    expect(daemon.pages).toBe(pages + 1)
    expect(t.detached()).toBe(false)
    expect(await t.shows("Prompt 299.")).toContain("Prompt 299.")
    expect(t.loaded()).toBeLessThanOrEqual(LOADED_BYTES)

    // Up again, then the daemon rewinds (a new epoch) while the reader is far back.
    for (let i = 0; i < 400 && t.session().base > 0; i++) await t.pageUp()
    expect(t.detached()).toBe(true)
    await act(async () => { daemon.rewind(150) })
    await t.idle(4)
    expect(t.detached()).toBe(false)
    expect(t.session().total).toBe(150 * PER_TURN)
    expect(await t.shows("Prompt 149.")).toContain("Prompt 149.")
    expect(rowBoxes(t.box).every((n) => Number(String(n.id).replace(/^\D+/, "")) < 150 * PER_TURN)).toBe(true)
    await act(async () => { daemon.append(1) })
    expect(await t.shows("Prompt 150.")).toContain("Prompt 150.")
  } finally {
    t.link.detach()
    await act(async () => { await t.view.dispose() })
  }
}, 240_000)

test("PgUp pages the transcript by keyboard and asks for the older page at the top; Latest returns", async () => {
  const daemon = new FakeDaemon(300)
  const t = await paneWith(daemon)
  try {
    expect(await t.shows("Prompt 299.")).toContain("Prompt 299.")
    expect(await frame(t.view)).not.toContain("Latest \u2193 (end)")
    const view = t.box.viewport.height
    const top = t.box.scrollTop
    await act(async () => { t.pager.current?.page(-1) })
    await t.idle(2)
    expect(t.box.scrollTop).toBe(top - (view - 1))
    expect(t.box.stickyScroll).toBe(false)
    expect(await frame(t.view)).toContain("Latest \u2193 (end)")
    expect(daemon.pages).toBe(0)

    // Keyboard paging reaches the first loaded row, then asks the daemon for the older page.
    const base = t.session().base
    for (let i = 0; i < 400 && daemon.pages === 0; i++) {
      await act(async () => { t.pager.current?.page(-1) })
      await t.idle(2)
    }
    expect(daemon.pages).toBeGreaterThan(0)
    await t.idle(4)
    expect(t.session().base).toBeLessThan(base)

    await act(async () => { t.latest.current?.() })
    await t.idle(4)
    expect(t.box.stickyScroll).toBe(true)
    expect(await t.shows("Prompt 299.")).toContain("Prompt 299.")
    expect(await frame(t.view)).not.toContain("Latest \u2193 (end)")
  } finally {
    t.link.detach()
    await act(async () => { await t.view.dispose() })
  }
}, 240_000)

test("Latest asked while an older page is in flight runs once the page lands", async () => {
  const daemon = new FakeDaemon(300)
  const t = await paneWith(daemon)
  try {
    expect(await t.shows("Prompt 299.")).toContain("Prompt 299.")
    daemon.holdPages = true
    for (let i = 0; i < 400 && daemon.pages === 0; i++) {
      await act(async () => { t.pager.current?.page(-1) })
      await t.idle(1)
    }
    expect(daemon.pages).toBe(1)
    await act(async () => { t.latest.current?.() })
    await t.idle(2)
    daemon.holdPages = false
    await act(async () => { daemon.release() })
    await t.idle(6)
    expect(t.box.stickyScroll).toBe(true)
    expect(await t.shows("Prompt 299.")).toContain("Prompt 299.")
    expect(await frame(t.view)).not.toContain("Latest \u2193 (end)")
  } finally {
    t.link.detach()
    await act(async () => { await t.view.dispose() })
  }
}, 240_000)

test("a daemon without history_window keeps the whole history and never pages", async () => {
  const daemon = new FakeDaemon(40)
  daemon.capabilities = ["session_progress", "session_patch"]
  const t = await paneWith(daemon)
  try {
    expect(t.session().base).toBe(0)
    expect(t.session().messages.length).toBe(40 * PER_TURN)
    expect(t.session().epoch).toBe(0)
    for (let i = 0; i < 30 && !rowBoxes(t.box).some((n) => n.id === "user-0"); i++) {
      expect(await t.pageUp()).toBe(0)
    }
    expect(rowBoxes(t.box).some((n) => n.id === "user-0")).toBe(true)
    expect(daemon.pages).toBe(0)
    expect(t.session().messages.length).toBe(40 * PER_TURN)
  } finally {
    t.link.detach()
    await act(async () => { await t.view.dispose() })
  }
}, 120_000)

test("the transcript streams page by page without loading it", async () => {
  const daemon = new FakeDaemon(300)
  const t = await paneWith(daemon)
  try {
    for (let i = 0; i < 40; i++) await t.pageUp()
    const before = t.session()
    const chunks: string[] = []
    const outcome = await streamTranscript(t.link, "s", { write: async (text) => { chunks.push(text); expect(t.loaded()).toBeLessThanOrEqual(LOADED_BYTES) } })
    expect(outcome).toBe("done")
    // Nothing was stored.
    expect(t.session()).toBe(before)
    const expected = daemon.messages.filter((m) => (m.role === "user" || m.role === "assistant") && m.content.trim()).map((m) => m.content).join("\n\n")
    expect(chunks.length).toBeGreaterThan(10)
    expect(chunks.join("")).toBe(expected)

    // A rewind in the middle interrupts it.
    let writes = 0
    const interrupted = await streamTranscript(t.link, "s", { write: async () => { if (++writes === 2) daemon.rewind(100) } })
    expect(interrupted).toBe("interrupted")
  } finally {
    t.link.detach()
    await act(async () => { await t.view.dispose() })
  }
}, 120_000)

test("/select while detached streams every user and assistant message to the clipboard", async () => {
  const daemon = new FakeDaemon(120)
  const written: string[] = []
  const osc: string[] = []
  let ended = false
  clipboard.start = () => ({
    write: (chunk: string) => { written.push(chunk); return true },
    end: () => { ended = true },
    once: () => {},
    off: () => {},
    on: () => {},
    abort: () => {},
  })
  clipboard.osc = (sequence) => { osc.push(sequence) }
  function Harness() {
    const renderer = useRenderer()
    const style = useMemo(() => SyntaxStyle.fromStyles({}, renderer.nativeScene), [renderer])
    useEffect(() => () => style.destroy(), [style])
    return <SessionScreen id="s" transport={daemon} syntaxStyle={style} onExit={() => {}} onHome={() => {}} onOpen={() => {}} onRemote={() => {}} onPalette={() => {}} />
  }
  let view!: Awaited<ReturnType<typeof testRender>>
  await act(async () => { view = await testRender(<Harness />, { width: 80, height: 30, exitOnCtrlC: false }) })
  try {
    for (let i = 0; i < 100 && !(await frame(view)).includes("Prompt 119."); i++) await act(async () => { await Bun.sleep(10); await view.waitForVisualIdle() })
    expect(await frame(view)).toContain("Prompt 119.")
    const pages = daemon.pages
    await act(async () => { daemon.emit("EnterSelect") })
    for (let i = 0; i < 40 && !ended; i++) await act(async () => { await Bun.sleep(10) })
    for (let i = 0; i < 3; i++) await act(async () => { await Bun.sleep(10); await view.waitForVisualIdle() })
    expect(ended).toBe(true)
    const expected = daemon.messages.filter((m) => (m.role === "user" || m.role === "assistant") && m.content.trim()).map((m) => m.content).join("\n\n")
    expect(written.join("")).toBe(expected)
    expect(daemon.pages).toBeGreaterThan(pages)
    expect(await frame(view)).toContain("copied the transcript")
    // Small enough for OSC 52 as well.
    expect(osc.length).toBe(1)
  } finally { await act(async () => { await view.dispose() }) }
}, 60_000)

test("heavy assistant replies above the window still page up to the first message", async () => {
  // Every reply is about 1.2 MB of text: three mounted replies outweigh LOADED_BYTES, and
  // each row above the window is heavier than the margin cap (half of CHAT_WINDOW_BYTES).
  const words = "lorem ipsum dolor sit amet ".repeat(45_000)
  const heavyTurn = (i: number): ChatMessage[] => [
    { role: "user", content: `Prompt ${i}.` },
    { role: "assistant", content: `Reply ${i}.\n${words}` },
  ]
  const turns = 12
  const daemon = new FakeDaemon(turns, heavyTurn)
  expect(messageSize(daemon.messages[1]!)).toBeGreaterThan(1024 * 1024)
  const t = await paneWith(daemon)
  try {
    expect(t.session().base).toBeGreaterThan(0)
    for (let step = 0; step < 300 && !(t.session().base === 0 && rowBoxes(t.box).some((n) => n.id === "user-0")); step++) {
      await act(async () => { t.box.scrollTo(0) })
      await act(async () => { await t.view.mockMouse.scroll(t.box.x + 2, t.box.y + 2, "up") })
      await t.idle(2)
    }
    expect(t.session().base).toBe(0)
    expect(rowBoxes(t.box).some((n) => n.id === "user-0")).toBe(true)
    // Each page is used: no page is trimmed away and asked for again.
    expect(daemon.pages).toBeLessThan(2 * turns * 2)
  } finally {
    t.link.detach()
    await act(async () => { await t.view.dispose() })
  }
}, 240_000)

test("150 KB tool results load as previews: the whole history fits and the first message is reached", async () => {
  const result = (i: number, k: number) => `result ${i}.${k}\n` + `${"x".repeat(119)}\n`.repeat(1250)
  const toolTurn = (i: number): ChatMessage[] => [
    { role: "user", content: `Prompt ${i}.` },
    ...[0, 1, 2, 3].flatMap((k): ChatMessage[] => [
      { role: "assistant", content: `Reading ${k} for ${i}.`, tool_calls: [{ id: `c${i}_${k}`, type: "function", function: { name: "read_file", arguments: `{"path":"f${i}_${k}.rs"}` } }] },
      { role: "tool", content: result(i, k), tool_call_id: `c${i}_${k}` },
    ]),
    // Tall enough that the attach tail (three or four results) overflows the viewport.
    { role: "assistant", content: `Reply ${i}.\n\n` + Array.from({ length: 30 }, (_, n) => `- point ${n}`).join("\n") },
  ]
  const turns = 60
  const daemon = new FakeDaemon(turns, toolTurn)
  expect(loadedBytes({ messages: daemon.messages })).toBeGreaterThan(30_000_000)
  const t = await paneWith(daemon)
  try {
    const tools = () => t.session().messages.filter((m) => m.role === "tool")
    expect(t.session().base).toBeGreaterThan(0)
    expect(tools().length).toBeGreaterThan(0)
    expect(tools().every((m) => m.content.length <= TOOL_PREVIEW_CHARS + 2 && m.content.startsWith("result "))).toBe(true)
    expect(t.loaded()).toBeLessThan(LOADED_BYTES / 8)
    for (let step = 0; step < 300 && !(t.session().base === 0 && rowBoxes(t.box).some((n) => n.id === "user-0")); step++) {
      await act(async () => { t.box.scrollTo(0) })
      await act(async () => { await t.view.mockMouse.scroll(t.box.x + 2, t.box.y + 2, "up") })
      await t.idle(2)
    }
    expect(t.session().base).toBe(0)
    expect(rowBoxes(t.box).some((n) => n.id === "user-0")).toBe(true)
    // 36 MB on the daemon, about 1 MB of previews here: nothing was trimmed, nothing detached.
    expect(t.detached()).toBe(false)
    expect(t.session().messages.length).toBe(turns * PER_TURN)
    expect(t.loaded()).toBeLessThan(LOADED_BYTES / 2)
    expect(daemon.pages).toBeLessThan(2 * turns)
  } finally {
    t.link.detach()
    await act(async () => { await t.view.dispose() })
  }
}, 240_000)

// ─── short tails: the attach tail does not fill the viewport ─────────────────

/** One line on the daemon-side budget: about 150 KB, so three results fill the 512 KiB attach tail. */
const heavyResult = (i: number, k: number) => `heavy ${i}.${k} ` + "y".repeat(150_000)
const lightTurn = (i: number): ChatMessage[] => [
  { role: "user", content: `Prompt ${i}.` },
  { role: "assistant", content: `Reply ${i}.` },
]
const heavyTurn = (i: number): ChatMessage[] => [
  { role: "user", content: `Prompt ${i}.` },
  ...[0, 1, 2, 3].flatMap((k): ChatMessage[] => [
    { role: "assistant", content: `Reading ${k} for ${i}.`, tool_calls: [{ id: `c${i}_${k}`, type: "function", function: { name: "read_file", arguments: `{"path":"f${i}_${k}.rs"}` } }] },
    { role: "tool", content: heavyResult(i, k), tool_call_id: `c${i}_${k}` },
  ]),
  { role: "assistant", content: `Reply ${i}.` },
]
/** `light` one-line turns, then heavy turns: the daemon's attach tail is a few messages of the last one. */
const shortTail = (light: number) => (i: number) => i < light ? lightTurn(i) : heavyTurn(i)

const viewHeight = (box: ScrollBoxRenderable) => box.viewport?.height ?? box.height
const overflows = (box: ScrollBoxRenderable) => box.scrollHeight > viewHeight(box)
const atBottom = (box: ScrollBoxRenderable) => box.scrollTop + viewHeight(box) >= box.scrollHeight - 1

async function settle(t: Awaited<ReturnType<typeof paneWith>>, daemon: FakeDaemon, frames = 8) {
  // Until the page count stops moving for `frames` passes.
  let pages = -1
  for (let quiet = 0, i = 0; quiet < frames && i < 200; i++) {
    await t.idle(1)
    quiet = daemon.pages === pages ? quiet + 1 : 0
    pages = daemon.pages
  }
}

for (const size of [{ width: 80, height: 24 }, { width: 100, height: 70 }]) {
  test(`a short attach tail fills the ${size.width}x${size.height} viewport and keeps following`, async () => {
    const daemon = new FakeDaemon(302, shortTail(300))
    // The daemon-side tail: a few messages of the last heavy turn.
    expect(daemon.messages.length - tailStart(daemon.messages, { tail_messages: 160, tail_bytes: 512 * 1024 })).toBeLessThanOrEqual(7)
    const t = await paneWith(daemon, size)
    try {
      await settle(t, daemon)
      expect(daemon.pages).toBeGreaterThan(0)
      expect(overflows(t.box)).toBe(true)
      expect(t.session().base).toBeGreaterThan(0)
      expect(t.detached()).toBe(false)
      // Still following the tail, at the bottom.
      expect(t.box.stickyScroll).toBe(true)
      expect(atBottom(t.box)).toBe(true)
      // The body paints a few frames after the row mounts, so wait for it.
      expect(await t.shows("Reply 301.")).toContain("Reply 301.")
      // Idle frames ask for nothing more.
      const pages = daemon.pages
      await t.idle(10)
      expect(daemon.pages).toBe(pages)
      // A new turn shows at the bottom without any scroll.
      await act(async () => { daemon.append(1) })
      expect(await t.shows("Reply 302.")).toContain("Reply 302.")
      expect(t.box.stickyScroll).toBe(true)
      expect(atBottom(t.box)).toBe(true)
      expect(daemon.pages).toBe(pages)
    } finally {
      t.link.detach()
      await act(async () => { await t.view.dispose() })
    }
  }, 120_000)
}

test("a wheel-up on a transcript shorter than a tall viewport pages older rows", async () => {
  // One-line rows: the whole tail window (48 rows) fits in 200 lines, so nothing overflows.
  const daemon = new FakeDaemon(400, lightTurn)
  const t = await paneWith(daemon, { width: 80, height: 200 })
  try {
    await t.idle(4)
    expect(overflows(t.box)).toBe(false)
    expect(t.session().base).toBeGreaterThan(0)
    // Rows are loaded above the window: no fill, nothing asked for yet.
    expect(daemon.pages).toBe(0)
    const first = () => Math.min(...rowBoxes(t.box).map((n) => Number(String(n.id).replace(/^\D+/, ""))))
    const top = first()
    await act(async () => { await t.view.mockMouse.scroll(t.box.x + 2, t.box.y + 2, "up") })
    await t.idle(3)
    expect(first()).toBeLessThan(top)
    for (let step = 0; step < 300 && !(t.session().base === 0 && rowBoxes(t.box).some((n) => n.id === "user-0")); step++) {
      await act(async () => { t.box.scrollTo(0) })
      await act(async () => { await t.view.mockMouse.scroll(t.box.x + 2, t.box.y + 2, "up") })
      await t.idle(2)
    }
    expect(daemon.pages).toBeGreaterThan(0)
    expect(t.session().base).toBe(0)
    expect(rowBoxes(t.box).some((n) => n.id === "user-0")).toBe(true)
  } finally {
    t.link.detach()
    await act(async () => { await t.view.dispose() })
  }
}, 120_000)

test("a wheel-up on a short tail asks for the older page when the fill stopped", async () => {
  const daemon = new FakeDaemon(302, shortTail(300))
  daemon.emptyPages = true
  const t = await paneWith(daemon)
  try {
    await settle(t, daemon)
    // The fill got nothing back: it never asks for the same base again.
    expect(daemon.pages).toBe(1)
    expect(overflows(t.box)).toBe(false)
    await act(async () => { t.view.resize(90, 30) })
    await settle(t, daemon)
    expect(daemon.pages).toBe(1)
    // The reader asks: one wheel-up sends a GetHistory and older rows mount.
    daemon.emptyPages = false
    const base = t.session().base
    const first = () => Math.min(...rowBoxes(t.box).map((n) => Number(String(n.id).replace(/^\D+/, ""))))
    const top = first()
    await act(async () => { await t.view.mockMouse.scroll(t.box.x + 2, t.box.y + 2, "up") })
    await t.idle(4)
    expect(daemon.pages).toBe(2)
    expect(t.session().base).toBeLessThan(base)
    expect(first()).toBeLessThan(top)
  } finally {
    t.link.detach()
    await act(async () => { await t.view.dispose() })
  }
}, 120_000)

test("a history shorter than the viewport never asks the daemon for pages", async () => {
  const daemon = new FakeDaemon(4, lightTurn)
  const t = await paneWith(daemon, { width: 80, height: 60 })
  try {
    await settle(t, daemon)
    expect(t.session().base).toBe(0)
    expect(overflows(t.box)).toBe(false)
    for (const direction of ["up", "down", "up", "down"] as const) {
      await act(async () => { await t.view.mockMouse.scroll(t.box.x + 2, t.box.y + 2, direction) })
      await t.idle(2)
    }
    await act(async () => { t.view.resize(80, 70) })
    await t.idle(4)
    expect(daemon.pages).toBe(0)
    expect(t.box.stickyScroll).toBe(true)
    await act(async () => { daemon.append(1) })
    expect(await t.shows("Reply 4.")).toContain("Reply 4.")
    expect(daemon.pages).toBe(0)
  } finally {
    t.link.detach()
    await act(async () => { await t.view.dispose() })
  }
}, 60_000)

test("a rewind while a fill is in flight drops its page and fills the new history", async () => {
  const daemon = new FakeDaemon(302, shortTail(300))
  daemon.holdPages = true
  const t = await paneWith(daemon)
  try {
    await t.idle(4)
    expect(daemon.pages).toBe(1)
    expect(daemon.held.length).toBe(1)
    // The daemon rewinds to another short-tail history (a new epoch) before answering.
    const make = shortTail(150)
    daemon.messages = Array.from({ length: 152 }, (_, i) => make(i)).flat()
    daemon.turns = 152
    daemon.epoch++
    await act(async () => { daemon.snapshot() })
    await t.idle(4)
    // The new history asks for its own page; the old request does not stand in for it.
    expect(daemon.pages).toBe(2)
    daemon.holdPages = false
    await act(async () => { daemon.release() })
    await settle(t, daemon)
    expect(t.session().total).toBe(daemon.messages.length)
    // Nothing of the replaced history merged in.
    expect(t.session().messages.every((m, i) => m.role === "tool" || m.content === daemon.messages[t.session().base + i]!.content)).toBe(true)
    expect(overflows(t.box)).toBe(true)
    expect(t.box.stickyScroll).toBe(true)
    expect(atBottom(t.box)).toBe(true)
    expect(await frame(t.view)).toContain("Reply 151.")
    expect(rowBoxes(t.box).every((n) => Number(String(n.id).replace(/^\D+/, "")) < daemon.messages.length)).toBe(true)
  } finally {
    t.link.detach()
    await act(async () => { await t.view.dispose() })
  }
}, 120_000)

test("returning to the latest messages from a detached view fills the short tail again", async () => {
  // A long history of ordinary turns, then two heavy ones: reading back far enough trims the newest part.
  const daemon = new FakeDaemon(302, (i) => i < 300 ? turn(i) : heavyTurn(i))
  const t = await paneWith(daemon)
  try {
    await settle(t, daemon)
    expect(overflows(t.box)).toBe(true)
    expect(t.box.stickyScroll).toBe(true)
    for (let i = 0; i < 400 && !t.detached(); i++) await t.pageUp()
    expect(t.detached()).toBe(true)
    // Latest: the daemon's attach tail replaces the range, a few rows of the last heavy turn.
    await act(async () => { t.latest.current?.() })
    await settle(t, daemon)
    expect(t.detached()).toBe(false)
    expect(overflows(t.box)).toBe(true)
    expect(t.box.stickyScroll).toBe(true)
    expect(atBottom(t.box)).toBe(true)
    expect(await frame(t.view)).toContain("Reply 301.")
    // Settled: idle frames ask for nothing more, and a new turn shows at the bottom.
    const pages = daemon.pages
    await t.idle(10)
    expect(daemon.pages).toBe(pages)
    await act(async () => { daemon.append(1) })
    expect(await t.shows("Reply 302.")).toContain("Reply 302.")
    expect(atBottom(t.box)).toBe(true)
    expect(daemon.pages).toBe(pages)
  } finally {
    t.link.detach()
    await act(async () => { await t.view.dispose() })
  }
}, 240_000)

test("a wheel-up while a fill is in flight becomes the older page when it lands, and is dropped when it does not", async () => {
  for (const empty of [false, true]) {
    const daemon = new FakeDaemon(302, shortTail(300))
    daemon.holdPages = true
    daemon.emptyPages = empty
    const t = await paneWith(daemon)
    try {
      await t.idle(4)
      expect(daemon.pages).toBe(1)
      const base = t.session().base
      const first = () => Math.min(...rowBoxes(t.box).map((n) => Number(String(n.id).replace(/^\D+/, ""))))
      const top = first()
      await act(async () => { await t.view.mockMouse.scroll(t.box.x + 2, t.box.y + 2, "up") })
      await t.idle(2)
      // One request in flight: the wheel-up does not send a second one.
      expect(daemon.pages).toBe(1)
      expect(t.box.stickyScroll).toBe(false)
      daemon.holdPages = false
      await act(async () => { daemon.release() })
      await settle(t, daemon)
      if (!empty) {
        // The fill's page served the wheel-up: older rows mount, the reader left the tail.
        expect(t.session().base).toBeLessThan(base)
        expect(first()).toBeLessThan(top)
        expect(t.box.stickyScroll).toBe(false)
        continue
      }
      // Nothing came back: the wheel-up was dropped, the next one asks for the older page.
      expect(daemon.pages).toBe(1)
      expect(t.session().base).toBe(base)
      daemon.emptyPages = false
      await act(async () => { await t.view.mockMouse.scroll(t.box.x + 2, t.box.y + 2, "up") })
      await t.idle(4)
      expect(daemon.pages).toBe(2)
      expect(t.session().base).toBeLessThan(base)
      expect(first()).toBeLessThan(top)
    } finally {
      t.link.detach()
      await act(async () => { await t.view.dispose() })
    }
  }
}, 120_000)

// ─── streaming updates are coalesced to one per frame ────────────────────────

type Logged = { kind: "update"; snap: Snapshot | null } | { kind: "control"; control: string }

async function streamLink(daemon: FakeDaemon, options: DaemonLinkOptions = {}) {
  const log: Logged[] = []
  const link = new DaemonLink((snap) => log.push({ kind: "update", snap }), (control) => log.push({ kind: "control", control: control.kind }), daemon, options)
  await link.start("s")
  // A quiet spell after the attach snapshot: the first token is delivered at once.
  await Bun.sleep(STREAM_FRAME_MS + 10)
  log.length = 0
  const updates = () => log.filter((entry): entry is Extract<Logged, { kind: "update" }> => entry.kind === "update")
  return { link, log, updates }
}

const token = (text: string) => ({ Delta: { TokenAppended: { session_id: "s", text } } })
const frameGap = () => Bun.sleep(STREAM_FRAME_MS * 3)

test("isStreamDelta matches only the streamed-text deltas", () => {
  expect(isStreamDelta(token("x"))).toBe(true)
  expect(isStreamDelta({ Delta: { ReasoningAppended: { session_id: "s", text: "x" } } })).toBe(true)
  expect(isStreamDelta({ Delta: { SubagentToken: { session_id: "s", id: 1, text: "x" } } })).toBe(true)
  expect(isStreamDelta({ Delta: { SessionProgress: { session_id: "s" } } })).toBe(false)
  expect(isStreamDelta({ Delta: { SessionPatch: { session_id: "s" } } })).toBe(false)
  expect(isStreamDelta({ Delta: { InputChanged: { text: "x" } } })).toBe(false)
  expect(isStreamDelta({ Snapshot: {} })).toBe(false)
  expect(isStreamDelta("Ack")).toBe(false)
  expect(isStreamDelta(null)).toBe(false)
  expect(isStreamDelta({ Delta: null })).toBe(false)
})

test("a burst of tokens in one tick is delivered in at most two updates holding all the text", async () => {
  const daemon = new FakeDaemon(4)
  const t = await streamLink(daemon)
  try {
    const parts = Array.from({ length: 20 }, (_, i) => `t${i} `)
    for (const part of parts) daemon.emit(token(part))
    // The first token after a quiet spell is not delayed.
    expect(t.updates().length).toBe(1)
    expect(t.updates()[0]!.snap!.sessions[0]!.streaming).toBe("t0 ")
    // The link's own state is always current.
    expect(t.link.snap!.sessions[0]!.streaming).toBe(parts.join(""))
    await frameGap()
    expect(t.updates().length).toBe(2)
    expect(t.updates().at(-1)!.snap!.sessions[0]!.streaming).toBe(parts.join(""))
    await frameGap()
    expect(t.updates().length).toBe(2)
  } finally {
    t.link.detach()
  }
})

test("a commit after streamed tokens is delivered at once, in order, and no stale update follows", async () => {
  const daemon = new FakeDaemon(4)
  const t = await streamLink(daemon)
  try {
    for (let i = 0; i < 5; i++) daemon.emit(token(`a${i}`))
    const total = daemon.messages.length
    // A control event between them keeps its place after the waiting update.
    daemon.emit({ Error: "boom" })
    expect(t.log.map((entry) => entry.kind)).toEqual(["update", "update", "control"])
    expect((t.log[1] as { snap: Snapshot }).snap.sessions[0]!.streaming).toBe("a0a1a2a3a4")
    daemon.emit(token("b"))
    const reply: ChatMessage = { role: "assistant", content: "a0a1a2a3a4b" }
    daemon.messages.push(reply)
    daemon.emit({ Delta: { SessionProgress: { session_id: "s", from_index: total, messages: [reply], streaming: null, stream_reasoning: "", tokens_in: 1, tokens_out: 1, tokens_cached: 0, cost: 0 } } })
    const committed = t.updates().at(-1)!.snap!.sessions[0]!
    expect(committed.streaming).toBe(null)
    expect(committed.messages.at(-1)!.content).toBe("a0a1a2a3a4b")
    const count = t.log.length
    await frameGap()
    expect(t.log.length).toBe(count)
  } finally {
    t.link.detach()
  }
})

test("a landed history page delivers the waiting tokens with it", async () => {
  const daemon = new FakeDaemon(40)
  const t = await streamLink(daemon)
  try {
    const base = t.link.snap!.sessions[0]!.base
    expect(base).toBeGreaterThan(0)
    for (let i = 0; i < 5; i++) daemon.emit(token(`p${i}`))
    expect(t.updates().length).toBe(1)
    const page = await t.link.fetchHistory("s", { before: base })
    expect(page).not.toBe(null)
    expect(t.updates().length).toBe(2)
    const landed = t.updates()[1]!.snap!.sessions[0]!
    expect(landed.base).toBeLessThan(base)
    expect(landed.streaming).toBe("p0p1p2p3p4")
    await frameGap()
    expect(t.updates().length).toBe(2)
  } finally {
    t.link.detach()
  }
})

test("a view change that trims delivers the waiting tokens with it", async () => {
  const daemon = new FakeDaemon(4)
  const t = await streamLink(daemon)
  try {
    // A view over everything: nothing can be trimmed while the range grows past the budget.
    t.link.setView("s", { keepFrom: 0, keepTo: Number.MAX_SAFE_INTEGER })
    for (let i = 0; i < 200; i++) daemon.append(1)
    expect(t.link.snap!.sessions[0]!.base).toBe(0)
    expect(loadedBytes(t.link.snap!.sessions[0]!)).toBeGreaterThan(LOADED_BYTES)
    await frameGap()
    t.log.length = 0
    for (let i = 0; i < 5; i++) daemon.emit(token(`v${i}`))
    expect(t.updates().length).toBe(1)
    const end = daemon.messages.length
    t.link.setView("s", { keepFrom: end, keepTo: end })
    expect(t.updates().length).toBe(2)
    const trimmed = t.updates()[1]!.snap!.sessions[0]!
    expect(trimmed.base).toBeGreaterThan(0)
    expect(trimmed.streaming).toBe("v0v1v2v3v4")
    await frameGap()
    expect(t.updates().length).toBe(2)
  } finally {
    t.link.detach()
  }
})

test("detach with a streaming update waiting delivers nothing more", async () => {
  const daemon = new FakeDaemon(4)
  const t = await streamLink(daemon)
  for (let i = 0; i < 5; i++) daemon.emit(token(`d${i}`))
  expect(t.updates().length).toBe(1)
  t.link.detach()
  await frameGap()
  expect(t.updates().length).toBe(1)
})

test("streamFrameMs 0 delivers every streaming delta at once", async () => {
  const daemon = new FakeDaemon(4)
  const t = await streamLink(daemon, { streamFrameMs: 0 })
  try {
    for (let i = 0; i < 10; i++) daemon.emit(token(`z${i}`))
    expect(t.updates().length).toBe(10)
    expect(t.updates()[9]!.snap!.sessions[0]!.streaming).toBe("z0z1z2z3z4z5z6z7z8z9")
  } finally {
    t.link.detach()
  }
})

test("reasoning and sub-agent tokens are coalesced too", async () => {
  const daemon = new FakeDaemon(2)
  const t = await streamLink(daemon)
  try {
    daemon.emit({ Delta: { SessionPatch: { session_id: "s", subagents: [{ id: 1, name: "helper" }] } } })
    expect(t.updates().length).toBe(1)
    await frameGap()
    t.log.length = 0
    for (let i = 0; i < 10; i++) daemon.emit({ Delta: { ReasoningAppended: { session_id: "s", text: `r${i}` } } })
    for (let i = 0; i < 10; i++) daemon.emit({ Delta: { SubagentToken: { session_id: "s", id: 1, text: `s${i}` } } })
    expect(t.updates().length).toBe(1)
    await frameGap()
    expect(t.updates().length).toBe(2)
    const session = t.updates()[1]!.snap!.sessions[0]!
    expect(session.stream_reasoning).toBe("r0r1r2r3r4r5r6r7r8r9")
    expect(String(session.subagents[0]!.live_text)).toBe("s0s1s2s3s4s5s6s7s8s9")
  } finally {
    t.link.detach()
  }
})

test("tokens while a resync is in flight are still ignored", async () => {
  const daemon = new FakeDaemon(4)
  const t = await streamLink(daemon)
  try {
    // Progress that does not continue the shadow: the link asks for a fresh snapshot.
    daemon.emit({ Delta: { SessionProgress: { session_id: "s", from_index: daemon.messages.length + 5, messages: [], streaming: null, stream_reasoning: "", tokens_in: 1, tokens_out: 1, tokens_cached: 0, cost: 0 } } })
    expect(daemon.requests.includes("Resync")).toBe(true)
    for (let i = 0; i < 10; i++) daemon.emit(token(`x${i}`))
    await frameGap()
    expect(t.updates().length).toBe(0)
    expect(t.link.snap!.sessions[0]!.streaming ?? "").toBe("")
  } finally {
    t.link.detach()
  }
})
