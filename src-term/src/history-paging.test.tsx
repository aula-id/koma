import { afterEach, expect, test } from "bun:test"
import { act, useEffect, useMemo, useState } from "react"
import { SyntaxStyle, ScrollBoxRenderable } from "@opentui/core"
import { useRenderer } from "@opentui/react"
import { testRender } from "@opentui/react/test-utils"
import { HistoryPane, type HistoryAccess } from "./chat.tsx"
import { clipboard, type ClipboardDeps } from "./copy.ts"
import { LOADED_BYTES, loadedBytes, messageSize } from "./history.ts"
import { decodeFrames, encodeFrame, type ChatMessage, type Snapshot } from "./protocol.ts"
import { SessionScreen, streamTranscript } from "./session.tsx"
import { DaemonLink } from "./socket.ts"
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

/** One turn of about 100 KB: a prompt, four calls with their results, and a reply. */
function turn(i: number): ChatMessage[] {
  const calls = [0, 1, 2, 3].flatMap((k): ChatMessage[] => [
    { role: "assistant", content: `Reading ${k} for ${i}.`, tool_calls: [{ id: `c${i}_${k}`, type: "function", function: { name: "read_file", arguments: `{"path":"f${i}_${k}.rs"}` } }] },
    { role: "tool", content: RESULT, tool_call_id: `c${i}_${k}` },
  ])
  return [
    { role: "user", content: `Prompt ${i}.` },
    ...calls,
    { role: "assistant", content: `Reply ${i}.\n` + "Some content to wrap. ".repeat(8) },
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
  private receive: (bytes: Uint8Array) => void = () => {}
  private close: () => void = () => {}

  constructor(turns: number) {
    this.turns = turns
    this.messages = Array.from({ length: turns }, (_, i) => turn(i)).flat()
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
      const added = turn(this.turns++)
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
      if (ask) {
        const [from, to] = pageRange(this.messages, ask.before ?? undefined, ask.after ?? undefined, ask.max_messages, ask.max_bytes)
        this.emit({ HistoryPage: { request_id: ask.request_id, session_id: ask.session_id, from_index: from, total: this.messages.length, history_epoch: this.epoch, messages: this.messages.slice(from, to) } })
      }
    }
    return bytes.length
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

async function paneWith(daemon: FakeDaemon) {
  let current: Snapshot | null = null
  let push: (snap: Snapshot | null) => void = (snap) => { current = snap }
  const link = new DaemonLink((snap) => push(snap), () => {}, daemon)
  await link.start("s")
  const access: HistoryAccess = {
    fetch: (id, at) => link.fetchHistory(id, at).then((page) => page != null),
    view: (id, view) => link.setView(id, view),
  }
  const latest: { current: (() => void) | null } = { current: null }
  function Screen() {
    const [snap, setSnap] = useState<Snapshot | null>(current ?? link.snap)
    useEffect(() => { push = (next) => setSnap(next); return () => { push = () => {} } }, [])
    const renderer = useRenderer()
    const style = useMemo(() => SyntaxStyle.fromStyles({}, renderer.nativeScene), [renderer])
    const session = snap?.sessions[0]
    return session ? <HistoryPane session={session} theme={themeFor("dark")} syntaxStyle={style} history={access} latestRef={latest} /> : null
  }
  const view = await testRender(<Screen />, { width: 80, height: 24 })
  const idle = async (passes = 2) => {
    for (let i = 0; i < passes; i++) await act(async () => { await Bun.sleep(5); await view.waitForVisualIdle() })
  }
  await idle()
  const box = find(view.renderer.root)!
  const session = () => link.snap!.sessions[0]!
  const loaded = () => loadedBytes(session())
  const detached = () => session().base + session().messages.length < session().total
  const shows = async (text: string) => {
    for (let i = 0; i < 60 && !(await frame(view)).includes(text); i++) await idle(1)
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
  return { link, view, box, idle, session, loaded, detached, shows, pageUp, pageDown, latest }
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
    for (let batch = 0; batch < 20; batch++) {
      await act(async () => { daemon.append(10) })
      await t.idle(1)
      expect(t.loaded()).toBeLessThanOrEqual(LOADED_BYTES)
      expect(t.detached()).toBe(false)
    }
    expect(t.session().total).toBe(500 * PER_TURN)
    expect(await t.shows("Prompt 499.")).toContain("Prompt 499.")
    expect(daemon.pages).toBe(0)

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
