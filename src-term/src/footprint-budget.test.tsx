/**
 * The memory budget of a long session: 30 MB of history served by a paging daemon.
 *
 * Hard checks (every run): the loaded range stays within `LOADED_BYTES` and the mounted
 * transcript within `CHAT_MOUNT_ROWS` row units at the tail, while 200 turns arrive, and
 * after scrolling back to the first message.
 *
 * The process-size check is opt-in (`KOMA_TERM_FOOTPRINT_TEST=1`): other suites share this
 * process, `bun test` runs React's development build and GC timing varies. It reruns the
 * append scenario in a child `bun test` with the perf guard preloaded and checks the
 * footprint growth there. The real-app numbers come from the pty bench
 * (docs/implementation/terminal-memory.md).
 */
import { expect, test } from "bun:test"
import { mkdtempSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { act, useEffect, useMemo, useState } from "react"
import { SyntaxStyle, ScrollBoxRenderable } from "@opentui/core"
import { useRenderer } from "@opentui/react"
import { testRender } from "@opentui/react/test-utils"
import { HistoryPane, type HistoryAccess } from "./chat.tsx"
import { memoryFootprint } from "./footprint.ts"
import { CHAT_MOUNT_ROWS, LOADED_BYTES, loadedBytes, messageSize, rowCost, historyRows } from "./history.ts"
import { fullSweep } from "./pressure.ts"
import { decodeFrames, encodeFrame, type ChatMessage, type Snapshot } from "./protocol.ts"
import { DaemonLink } from "./socket.ts"
import { themeFor } from "./theme.ts"
import type { DaemonTransport } from "./transport.ts"

const MIB = 1024 * 1024
const CHILD = process.env.KOMA_TERM_FOOTPRINT_CHILD === "1"
const OPT_IN = process.env.KOMA_TERM_FOOTPRINT_TEST === "1"
/** Footprint growth allowed from the first paint to 200 appended turns plus a full sweep. */
const GROWTH_BUDGET = 32 * MIB

// ─── a paging daemon (the `history_window` contract of ipc/snapshot/window.rs) ───

type Window = { tail_messages: number; tail_bytes: number }

function backToNonTool(msgs: ChatMessage[], start: number): number {
  let s = start
  while (s < msgs.length && s > 0 && msgs[s]!.role === "tool") s--
  return s < msgs.length && msgs[s]!.role === "tool" ? start : s
}

function walkBack(msgs: ChatMessage[], end: number, maxMessages: number, maxBytes: number): number {
  let start = end
  let bytes = 0
  while (start > 0) {
    const size = messageSize(msgs[start - 1]!)
    const kept = end - start
    if (kept >= maxMessages || (kept > 0 && bytes + size > maxBytes)) break
    bytes += size
    start--
  }
  return start
}

function tailStart(msgs: ChatMessage[], window: Window): number {
  const start = walkBack(msgs, msgs.length, Math.max(1, window.tail_messages), Math.max(64 * 1024, window.tail_bytes))
  let fwd = start
  while (fwd < msgs.length && msgs[fwd]!.role === "tool") fwd++
  return fwd < msgs.length ? fwd : backToNonTool(msgs, start)
}

function pageRange(msgs: ChatMessage[], before: number | undefined, after: number | undefined, maxMessages: number, maxBytes: number): [number, number] {
  const len = msgs.length
  const most = Math.min(Math.max(1, maxMessages), 2000)
  const cap = Math.min(maxBytes, 4 * MIB)
  let start: number
  let end: number
  if (after != null && before == null) {
    start = Math.min(after, len)
    end = start
    let bytes = 0
    while (end < len) {
      const size = messageSize(msgs[end]!)
      const kept = end - start
      if (kept >= most || (kept > 0 && bytes + size > cap)) break
      bytes += size
      end++
    }
  } else {
    end = Math.min(before ?? len, len)
    start = walkBack(msgs, end, most, cap)
  }
  return start < end ? [backToNonTool(msgs, start), end] : [start, end]
}

const RESULT = "r".repeat(25 * 1024)
/**
 * Reply text that keeps the loaded range heavy. The client keeps only a 4 KiB preview of
 * each 25 KiB result, so without it a turn would load about 17 KB and the 200 appended
 * turns would barely reach `LOADED_BYTES`.
 */
const FILL = "Some content to wrap. ".repeat(190)
const CODE = "```rust\n" + "fn main() { let x = vec![1, 2, 3]; }\n".repeat(6) + "```\n"

/** One turn of about 104 KB on the daemon (about 21 KB loaded): a prompt, four calls with their results, and a reply (every third with a code block). */
function turn(i: number): ChatMessage[] {
  const calls = [0, 1, 2, 3].flatMap((k): ChatMessage[] => [
    { role: "assistant", content: `Reading ${k} for ${i}.`, tool_calls: [{ id: `c${i}_${k}`, type: "function", function: { name: "read_file", arguments: `{"path":"f${i}_${k}.rs"}` } }] },
    { role: "tool", content: RESULT, tool_call_id: `c${i}_${k}` },
  ])
  const reply = `Reply ${i}.\n\n` + FILL + (i % 3 === 0 ? `\n\n${CODE}` : "")
  return [{ role: "user", content: `Prompt ${i}.` }, ...calls, { role: "assistant", content: reply }]
}

class PagingDaemon implements DaemonTransport {
  readonly remote = true
  messages: ChatMessage[]
  epoch = 9_000_000
  window: Window | null = null
  pages = 0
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
    this.emit({ Hello: { version: "fixture", capabilities: ["session_progress", "session_patch", "history_window"] } })
  }
  emit(event: unknown) { this.receive(encodeFrame({ event })) }
  snapshot() {
    const base = this.window ? tailStart(this.messages, this.window) : 0
    const session = {
      id: "s",
      messages: this.messages.slice(base),
      ...(this.window ? { messages_base: base, messages_total: this.messages.length, history_epoch: this.epoch } : {}),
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
  write(bytes: Uint8Array) {
    for (const request of decodeFrames(bytes) as any[]) {
      if (request?.Attach) {
        this.window = request.Attach.sync?.history_window ?? null
        this.snapshot()
      }
      if (request === "GetMenuCapabilities") this.emit({ MenuCapabilities: { version: 1 } })
      const ask = request?.GetHistory
      if (ask) {
        this.pages++
        const [from, to] = pageRange(this.messages, ask.before ?? undefined, ask.after ?? undefined, ask.max_messages, ask.max_bytes)
        this.emit({ HistoryPage: { request_id: ask.request_id, session_id: ask.session_id, from_index: from, total: this.messages.length, history_epoch: this.epoch, messages: this.messages.slice(from, to) } })
      }
    }
    return bytes.length
  }
  end() { this.close() }
}

// ─── harness ─────────────────────────────────────────────────────────────────

const find = (node: any): ScrollBoxRenderable | undefined => node instanceof ScrollBoxRenderable ? node : node.getChildren().map(find).find(Boolean)
const rowIds = (box: ScrollBoxRenderable): number[] =>
  box.getChildren()[0]!.getChildren()
    .filter((t) => String(t.id).startsWith("turn-"))
    .flatMap((t) => t.getChildren().map((n) => /^(?:user|row)-(\d+)$/.exec(String(n.id))?.[1]).filter((id): id is string => id != null).map(Number))

async function mount(daemon: PagingDaemon) {
  let current: Snapshot | null = null
  let push: (snap: Snapshot | null) => void = (snap) => { current = snap }
  const link = new DaemonLink((snap) => push(snap), () => {}, daemon)
  await link.start("s")
  const access: HistoryAccess = {
    fetch: (id, at) => link.fetchHistory(id, at).then((page) => page != null),
    view: (id, view) => link.setView(id, view),
  }
  function Screen() {
    const [snap, setSnap] = useState<Snapshot | null>(current ?? link.snap)
    useEffect(() => { push = (next) => setSnap(next); return () => { push = () => {} } }, [])
    const renderer = useRenderer()
    const style = useMemo(() => SyntaxStyle.fromStyles({}, renderer.nativeScene), [renderer])
    const session = snap?.sessions[0]
    return session ? <HistoryPane session={session} theme={themeFor("dark")} syntaxStyle={style} history={access} /> : null
  }
  const view = await testRender(<Screen />, { width: 100, height: 40 })
  const idle = async (passes = 2) => {
    for (let i = 0; i < passes; i++) await act(async () => { await Bun.sleep(5); await view.waitForVisualIdle() })
  }
  await idle(3)
  const box = find(view.renderer.root)!
  const session = () => link.snap!.sessions[0]!
  /** Row units mounted, counted from the widgets on screen against the loaded messages. */
  const mountedUnits = () => {
    const live = session()
    const rows = historyRows(live.messages, live.base)
    const bySource = new Map(rows.map((row) => [row.sourceIndex, row]))
    let units = 0
    for (const id of rowIds(box)) {
      const row = bySource.get(id)
      units += row ? rowCost(row) : 1
    }
    return units
  }
  const check = () => {
    expect(loadedBytes(session())).toBeLessThanOrEqual(LOADED_BYTES)
    expect(rowIds(box).length).toBeLessThanOrEqual(CHAT_MOUNT_ROWS)
    expect(mountedUnits()).toBeLessThanOrEqual(CHAT_MOUNT_ROWS)
  }
  const dispose = async () => {
    link.detach()
    await act(async () => { await view.dispose() })
  }
  return { link, view, box, idle, session, check, dispose }
}

async function appendTurns(daemon: PagingDaemon, t: Awaited<ReturnType<typeof mount>>, turns: number, check: boolean) {
  for (let batch = 0; batch < turns / 10; batch++) {
    await act(async () => { daemon.append(10) })
    await t.idle(1)
    if (check) t.check()
  }
}

// ─── tests ───────────────────────────────────────────────────────────────────

test.skipIf(CHILD)("30 MB session: loaded bytes and mounted rows stay in budget at the tail, over 200 turns, and at the first message", async () => {
  const daemon = new PagingDaemon(300)
  expect(loadedBytes({ messages: daemon.messages })).toBeGreaterThan(30_000_000)
  const t = await mount(daemon)
  try {
    expect(t.session().base).toBeGreaterThan(0)
    t.check()

    const attachBase = t.session().base
    await appendTurns(daemon, t, 200, true)
    expect(t.session().total).toBe(500 * 10)
    expect(t.session().base + t.session().messages.length).toBe(t.session().total)
    // The range filled up and its head was trimmed while following the tail.
    expect(t.session().base).toBeGreaterThan(attachBase)
    expect(loadedBytes(t.session())).toBeGreaterThan(LOADED_BYTES / 2)
    expect(daemon.pages).toBe(0)

    // Up to the first message, one wheel step at a time from the top of the mounted rows.
    for (let step = 0; step < 1500 && !(t.session().base === 0 && rowIds(t.box).includes(0)); step++) {
      await act(async () => { t.box.scrollTo(0) })
      await act(async () => { await t.view.mockMouse.scroll(t.box.x + 2, t.box.y + 2, "up") })
      await t.idle(2)
      t.check()
    }
    expect(t.session().base).toBe(0)
    expect(rowIds(t.box)).toContain(0)
    expect(daemon.pages).toBeGreaterThan(10)
    // Reading far back dropped the newest part: the view is detached.
    expect(t.session().base + t.session().messages.length).toBeLessThan(t.session().total)
    t.check()
  } finally {
    await t.dispose()
  }
}, 600_000)

test.skipIf(!OPT_IN || CHILD)("footprint growth over 200 appended turns stays under 32 MiB (child bun process, perf guard)", async () => {
  const env: Record<string, string> = {}
  for (const [key, value] of Object.entries(process.env)) if (value !== undefined) env[key] = value
  delete env.KOMA_TERM_PROFILE
  delete env.NODE_ENV
  // The guard must load before React does, as it does in the app. bunfig.toml's preload
  // imports React first, so the child reads an empty config and preloads both in order.
  const dir = mkdtempSync(join(tmpdir(), "footprint-budget-"))
  const config = join(dir, "bunfig.toml")
  writeFileSync(config, "")
  const proc = Bun.spawn(
    [process.execPath, `--config=${config}`, "test", "--preload", "./src/perf-guard-install.ts", "--preload", "./test-preload.ts", "./src/footprint-budget.test.tsx", "-t", "child footprint"],
    { cwd: `${import.meta.dir}/..`, env: { ...env, KOMA_TERM_FOOTPRINT_CHILD: "1" }, stdout: "pipe", stderr: "pipe" },
  )
  const [out, err] = await Promise.all([new Response(proc.stdout).text(), new Response(proc.stderr).text()])
  const code = await proc.exited
  rmSync(dir, { recursive: true, force: true })
  const report = /footprint-budget: (.*)/.exec(out + err)?.[1] ?? "no report"
  console.log(`child ${report}`)
  if (code !== 0) console.log((out + err).slice(-4000))
  expect(report).not.toBe("no report")
  expect(code).toBe(0)
}, 900_000)

test.skipIf(!CHILD)("child footprint: 200 appended turns", async () => {
  expect(typeof performance.measure).toBe("undefined")
  const daemon = new PagingDaemon(300)
  const t = await mount(daemon)
  try {
    await t.idle(4)
    fullSweep()
    await t.idle(2)
    const first = memoryFootprint()
    await appendTurns(daemon, t, 200, true)
    await t.idle(4)
    fullSweep()
    await Bun.sleep(500)
    fullSweep()
    const after = memoryFootprint()
    const growth = after - first
    console.log(`footprint-budget: first paint ${(first / MIB).toFixed(1)} MiB, after 200 turns + sweep ${(after / MIB).toFixed(1)} MiB, growth ${(growth / MIB).toFixed(1)} MiB (budget ${GROWTH_BUDGET / MIB} MiB)`)
    expect(growth).toBeLessThan(GROWTH_BUDGET)
  } finally {
    await t.dispose()
  }
}, 600_000)
