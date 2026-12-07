import { describe, expect, test } from "bun:test"
import { applyHistoryPage, controlOf, decodeFrames, encodeFrame, fold, FrameReader, invalidateRanges, modeName, needsRestart, needsResync, showImagePath, SUBAGENT_LIVE_CHARS, type HistoryPage, type Snapshot } from "./protocol.ts"
import { uuidV5Simple } from "./paths.ts"
import { themeFor } from "./theme.ts"

describe("frames", () => {
  test("EnterSecure is the room handoff", () => {
    expect(controlOf("EnterSecure")).toEqual({ kind: "secure" })
  })
  test("round-trips a replace-input request", () => {
    const request = { ReplaceInput: { text: "hi", cursor: 2 } }
    const frames = decodeFrames(encodeFrame(request))
    expect(frames).toEqual([request])
  })

  test("splits a length prefix across pushes", () => {
    const bytes = encodeFrame({ SendKey: { code: "Enter", mods: 0 } })
    const readerBytes = bytes.subarray(0, 3)
    const rest = bytes.subarray(3)
    const reader = new FrameReader()
    expect(reader.push(readerBytes)).toEqual([])
    expect(reader.push(rest)).toEqual([{ SendKey: { code: "Enter", mods: 0 } }])
  })

  test("reads fragmented and coalesced frames without losing the next header", () => {
    const first = encodeFrame({ text: "안녕 🌱" })
    const second = encodeFrame({ n: 2 })
    const all = new Uint8Array(first.length + second.length)
    all.set(first)
    all.set(second, first.length)
    const reader = new FrameReader()
    const frames: unknown[] = []
    for (let i = 0; i < all.length; i += 3) frames.push(...reader.push(all.subarray(i, i + 3)))
    expect(frames).toEqual([{ text: "안녕 🌱" }, { n: 2 }])
  })

  test("rejects an oversized length and invalid JSON", () => {
    expect(() => new FrameReader().push(new Uint8Array([4, 0, 0, 1]))).toThrow("over the")
    expect(() => new FrameReader().push(new Uint8Array([0, 0, 0, 1, 0xff]))).toThrow()
  })
})

describe("fold", () => {
  test("snapshots reuse unchanged messages and replace changed nested tool calls", () => {
    const raw = { sessions: [{ id: "s", messages: [{ role: "assistant", content: "ok", tool_calls: [{ id: "t", function: { name: "x", arguments: "{}" } }] }] }], global: {} }
    const first = fold(null, { Snapshot: raw })!
    const second = fold(first, { Snapshot: structuredClone(raw) })!
    expect(second.sessions[0].messages).toBe(first.sessions[0].messages)
    const changed = structuredClone(raw)
    changed.sessions[0].messages[0].tool_calls[0].function.arguments = "changed"
    expect(fold(second, { Snapshot: changed })!.sessions[0].messages[0]).not.toBe(first.sessions[0].messages[0])
  })
  test("history revision moves only when history is replaced", () => {
    const msg = (role: string, content: string) => ({ role, content })
    const base = [msg("system", "sys"), msg("user", "a"), msg("assistant", "b")]
    const snapOf = (messages: unknown[]) => ({ Snapshot: { sessions: [{ id: "s", messages }], global: {} } })
    const first = fold(null, snapOf(structuredClone(base)))!
    const appended = fold(first, snapOf([...structuredClone(base), msg("user", "c")]))!
    expect(appended.sessions[0]!.history_rev).toBe(0)
    expect(appended.sessions[0]!.messages[1]).toBe(first.sessions[0]!.messages[1])
    expect(appended.sessions[0]!.messages[3]!.content).toBe("c")

    const rewound = fold(appended, snapOf(structuredClone(base).slice(0, 2)))!
    expect(rewound.sessions[0]!.history_rev).toBe(1)
    expect(rewound.sessions[0]!.messages[1]).toBe(first.sessions[0]!.messages[1])

    const resent = fold(rewound, snapOf([msg("system", "sys"), msg("user", "a"), msg("assistant", "other")]))!
    expect(resent.sessions[0]!.history_rev).toBe(1)
    const replaced = fold(resent, snapOf([msg("system", "sys"), msg("user", "a"), msg("assistant", "edited")]))!
    expect(replaced.sessions[0]!.history_rev).toBe(2)

    const compacted = fold(replaced, snapOf([msg("system", "sys"), msg("assistant", "[summary]"), msg("assistant", "edited")]))!
    expect(compacted.sessions[0]!.history_rev).toBe(3)
    expect(fold(compacted, snapOf(structuredClone(compacted.sessions[0]!.messages)))!.sessions[0]!.messages).toBe(compacted.sessions[0]!.messages)
  })

  test("SessionPatch, SubagentToken and GlobalPatch fold without touching history", () => {
    const msgs = [{ role: "user", content: "a" }]
    const snap = fold(null, { Snapshot: { foreground_id: "s", sessions: [
      { id: "s", name: "n", cwd: "/c", messages: msgs, streaming: "x", effort: "high", pending_tool_calls: [{ id: "t" }], tool_idx: 2, awaiting_approval: true, approval_reason: "why", working: true,
        subagents: [{ id: 1, live_text: "a", messages: [{ role: "user", content: "m" }], messages_base: 3, committed_reasoning: [null] }, { id: 2, live_text: "b" }] },
      { id: "o", messages: [] }], global: { agent_viewer: 0, palette_sel: 4, file_palette: ["f"], command_palette: [["a", "b"]], subagents_open: true } } })!
    const s0 = snap.sessions[0]!
    const patched = fold(snap, { Delta: { SessionPatch: { session_id: "s", name: "n2", cwd: "/c", waiting: true, tool_idx: 0, resolved_model_id: "m" } } })!
    const p0 = patched.sessions[0]!
    expect(p0.messages).toBe(s0.messages)
    expect(p0.streaming).toBe("x")
    expect(p0.working).toBe(true)
    expect(p0.history_rev).toBe(s0.history_rev)
    expect(p0.name).toBe("n2")
    expect(p0.waiting).toBe(true)
    expect(p0.resolved_model_id).toBe("m")
    expect(p0.subagents).toBe(s0.subagents)
    // omitted optional fields mean cleared (the daemon skips empty values)
    expect(p0.pending_tool_calls).toEqual([])
    expect(p0.approval_reason).toBeNull()
    expect(p0.awaiting_approval).toBe(false)
    expect(p0.effort).toBe("")
    expect(patched.sessions[1]).toBe(snap.sessions[1]!)
    const again = fold(patched, { Delta: { SessionPatch: { session_id: "s", name: "n2", cwd: "/c" } } })!.sessions[0]!
    expect(again.pending_steer).toBe(p0.pending_steer)
    expect(again.plan_todos).toBe(p0.plan_todos)

    // rows-only patch: the viewed agent (index 0) keeps its body, the other drops to none
    const rows = fold(snap, { Delta: { SessionPatch: { session_id: "s", name: "n", cwd: "/c", subagents: [{ id: 1, live_text: "z" }, { id: 2, live_text: "q" }] } } })!.sessions[0]!
    expect(rows.messages).toBe(s0.messages)
    expect(rows.subagents[0]).toMatchObject({ live_text: "z", messages_base: 3 })
    expect(rows.subagents[0]!.messages).toBe(s0.subagents[0]!.messages)
    expect(rows.subagents[0]!.committed_reasoning).toBe(s0.subagents[0]!.committed_reasoning)
    expect(rows.subagents[1]!.messages).toBeUndefined()
    // a supplied body replaces it
    const body = fold(snap, { Delta: { SessionPatch: { session_id: "s", name: "n", cwd: "/c", subagents: [{ id: 1 }, { id: 2 }],
      subagent_bodies: [{ id: 1, messages_base: 7, messages: [{ role: "assistant", content: "new" }], committed_reasoning: ["r"] }] } } })!.sessions[0]!
    expect(body.subagents[0]).toMatchObject({ messages_base: 7, committed_reasoning: ["r"] })
    expect((body.subagents[0]!.messages as unknown[]).length).toBe(1)

    // tokens append to one row only and stay capped
    const tok = fold(snap, { Delta: { SubagentToken: { session_id: "s", id: 2, text: "++" } } })!.sessions[0]!
    expect(tok.subagents[1]!.live_text).toBe("b++")
    expect(tok.subagents[0]).toBe(s0.subagents[0]!)
    expect(tok.messages).toBe(s0.messages)
    const big = fold(snap, { Delta: { SubagentToken: { session_id: "s", id: 2, text: "x".repeat(SUBAGENT_LIVE_CHARS + 10) } } })!
    expect((big.sessions[0]!.subagents[1]!.live_text as string).length).toBe(SUBAGENT_LIVE_CHARS)
    const capped = fold(big, { Delta: { SubagentToken: { session_id: "s", id: 2, text: "yy" } } })!
    const live = capped.sessions[0]!.subagents[1]!.live_text as string
    expect(live.length).toBe(SUBAGENT_LIVE_CHARS)
    expect(live.startsWith("xxx")).toBe(true)
    expect(live.endsWith("yy")).toBe(true)

    // global patch replaces its fields and keeps sessions
    const g = fold(snap, { Delta: { GlobalPatch: { palette_sel: 1, command_palette: [["c", "d"]], subagents_open: false, agent_viewer: 1, subagent_sel: 2, agent_viewer_scroll: 9 } } })!
    expect(g.sessions).toBe(snap.sessions)
    expect(g.global).toMatchObject({ palette_sel: 1, file_palette: null, subagents_open: false, agent_viewer: 1, subagent_sel: 2, input: snap.global.input })
    expect(g.global.command_palette).toEqual([{ name: "c", desc: "d" }])

    // unknown session is a no-op
    for (const delta of [{ SessionPatch: { session_id: "zz", name: "q", cwd: "" } }, { SubagentToken: { session_id: "zz", id: 1, text: "t" } }]) {
      expect(fold(snap, { Delta: delta })).toBe(snap)
    }
    expect(needsResync(snap, { Delta: { SessionPatch: { session_id: "s" } } })).toBe(false)
  })

  test("progress deltas append history, keep old objects, and flag gaps for a resync", () => {
    const snap = fold(null, { Snapshot: { sessions: [{ id: "s", messages: [{ role: "user", content: "a" }], streaming: "" }], global: {} } })!
    const progress = (from_index: number, messages: unknown[], extra: Record<string, unknown> = {}) =>
      ({ Delta: { SessionProgress: { session_id: "s", from_index, messages, streaming: null, stream_reasoning: "", tokens_in: 4, tokens_out: 2, tokens_cached: 1, cost: 0.5, ...extra } } })
    const step = progress(1, [{ role: "assistant", content: "b" }])
    expect(needsResync(snap, step)).toBe(false)
    const next = fold(snap, step)!
    const session = next.sessions[0]!
    expect(session.messages.map((m) => m.content)).toEqual(["a", "b"])
    expect(session.messages[0]).toBe(snap.sessions[0]!.messages[0])
    expect(session.history_rev).toBe(0)
    expect(session.streaming).toBeNull()
    expect([session.tokens_in, session.tokens_out, session.tokens_cached, session.cost]).toEqual([4, 2, 1, 0.5])

    const counters = fold(next, progress(2, [], { streaming: "", tokens_out: 9 }))!
    expect(counters.sessions[0]!.messages).toBe(session.messages)
    expect(counters.sessions[0]!.streaming).toBe("")

    expect(needsResync(next, progress(1, []))).toBe(true)
    expect(needsResync(next, progress(5, []))).toBe(true)
    expect(needsResync(next, { Delta: { SessionProgress: { session_id: "missing", from_index: 0, messages: [] } } })).toBe(true)
    expect(needsResync(next, { Delta: { TokenAppended: { session_id: "s", text: "x" } } })).toBe(false)
    expect(fold(next, progress(5, [{ role: "assistant", content: "lost" }]))!.sessions[0]!.messages).toBe(session.messages)
  })

  test("snapshot then token and input", () => {
    const first = fold(null, {
      Snapshot: {
        foreground_id: "s1",
        sessions: [{ id: "s1", name: "one", cwd: "/tmp", messages: [] }],
        global: { input: "", cursor: 0, status: "ready", palette: "light", mode: "Chat" },
      },
    })
    expect(first?.global.palette).toBe("light")
    expect(first?.global.input).toBe("")
    const streamed = fold(first, { Delta: { TokenAppended: { session_id: "s1", text: "Hi" } } })
    expect(streamed?.sessions[0]?.streaming).toBe("Hi")
    const typed = fold(streamed, { Delta: { InputChanged: { text: "yo", cursor: 2 } } })
    expect(typed?.global.input).toBe("yo")
    expect(typed?.global.cursor).toBe(2)
    expect(typed?.sessions[0]?.streaming).toBe("Hi")
  })

  test("mode name reads a struct variant", () => {
    expect(modeName("Chat")).toBe("Chat")
    expect(modeName({ Settings: { tab: 1 } })).toBe("Settings")
  })
})

describe("images and session paths", () => {
  test("parses a show_image result", () => {
    expect(showImagePath("image resolved: /tmp/a.png (shot)\nRendered inline")).toBe("/tmp/a.png")
    expect(showImagePath("ok")).toBeNull()
  })

  test("uuid v5 matches the OID namespace", () => {
    expect(uuidV5Simple("6ba7b812-9dad-11d1-80b4-00c04fd430c8", "/tmp")).toBe("d19635b298845e6a98fe96538aac9d3f")
  })
})

describe("build skew", () => {
  test("restarts once when Hello disagrees with this binary", () => {
    expect(needsRestart("old", "new", false)).toBe(true)
    expect(needsRestart("new", "new", false)).toBe(false)
    expect(needsRestart(null, "new", false)).toBe(false)
    expect(needsRestart("old", "new", true)).toBe(false)
    expect(needsRestart("old", undefined, false)).toBe(false)
  })
})

describe("theme", () => {
  test("paints the named palette and falls back to dark", () => {
    const theme = themeFor("forest")
    expect(theme.name).toBe("forest")
    expect(theme.bg).toBe("#333d29")
    expect(theme.accent).toBe("#a68a64")
    const unknown = themeFor("nope")
    expect(unknown.name).toBe("nope")
    expect(unknown.bg).toBe("#000000")
    expect(themeFor(undefined).name).toBe("dark")
  })
})


test("queued media and build information survive snapshots, deltas, and old peers", () => {
  const attachment = { kind: "image", marker_n: 1, rel_path: "images/1.png" }
  const initial = { foreground_id: "s", sessions: [{ id: "s", pending_steer: ["queued [Image #1]"], pending_steer_attachments: [[attachment]] }], global: { current_version: "0.4.5", latest_version: "0.4.6" } }
  const snap = fold(null, { Snapshot: initial })!
  const delta = fold(snap, { Delta: { InputChanged: { text: "next", cursor: 4 } } })!
  expect(delta.sessions[0]!.pending_steer).toEqual(["queued [Image #1]"])
  expect(delta.sessions[0]!.pending_steer_attachments).toEqual([[attachment]])
  expect(delta.global.current_version).toBe("0.4.5")
  expect(delta.global.latest_version).toBe("0.4.6")
  expect(fold(null, { Snapshot: { sessions: [{ id: "old" }], global: {} } })!.sessions[0]!.pending_steer_attachments).toEqual([])
})

describe("windowed history", () => {
  const msg = (i: number) => ({ role: i % 2 === 0 ? "user" : "assistant", content: `m${i}` })
  const range = (from: number, to: number) => Array.from({ length: to - from }, (_, k) => msg(from + k))
  const snapOf = (base: number, to: number, total: number, epoch: number) =>
    ({ Snapshot: { sessions: [{ id: "s", messages: range(base, to), messages_base: base, messages_total: total, history_epoch: epoch }], global: {} } })
  const contents = (snap: Snapshot | null) => snap!.sessions[0]!.messages.map((m) => m.content)
  const progress = (from_index: number, messages: unknown[]) =>
    ({ Delta: { SessionProgress: { session_id: "s", from_index, messages, streaming: null, stream_reasoning: "", tokens_in: 7, tokens_out: 3, tokens_cached: 0, cost: 0 } } })
  const page = (from: number, to: number, epoch: number, total = 100): HistoryPage =>
    ({ request_id: "r", session_id: "s", from_index: from, total, history_epoch: epoch, messages: range(from, to) })

  test("a windowed snapshot carries base, total and epoch; an old daemon's is the whole history", () => {
    const windowed = fold(null, snapOf(60, 100, 100, 9))!.sessions[0]!
    expect([windowed.base, windowed.total, windowed.epoch, windowed.messages.length]).toEqual([60, 100, 9, 40])
    const old = fold(null, { Snapshot: { sessions: [{ id: "s", messages: range(0, 5) }], global: {} } })!.sessions[0]!
    expect([old.base, old.total, old.epoch]).toEqual([0, 5, 0])
  })

  test("same epoch: a range at the tail merges with the new tail and keeps its objects", () => {
    const first = fold(null, snapOf(60, 100, 100, 9))!
    const next = fold(first, snapOf(70, 110, 110, 9))!
    const session = next.sessions[0]!
    expect([session.base, session.total, session.history_rev]).toEqual([60, 110, 0])
    expect(contents(next)).toEqual(range(60, 110).map((m) => m.content))
    // The overlap reuses the old message objects, so memoized turns keep their render.
    expect(session.messages[0]).toBe(first.sessions[0]!.messages[0])
    expect(session.messages[35]).toBe(first.sessions[0]!.messages[35])
    // An identical snapshot keeps the very same array.
    expect(fold(next, snapOf(70, 110, 110, 9))!.sessions[0]!.messages).toBe(session.messages)
  })

  test("same epoch: an older loaded range below the incoming tail stays", () => {
    let snap = fold(null, snapOf(60, 100, 100, 9))
    snap = applyHistoryPage(snap, page(40, 60, 9), "older")!
    expect(snap.sessions[0]!.base).toBe(40)
    const kept = snap.sessions[0]!.messages[0]
    const next = fold(snap, snapOf(80, 105, 105, 9))!
    expect(next.sessions[0]!.base).toBe(40)
    expect(next.sessions[0]!.messages[0]).toBe(kept)
    expect(contents(next)).toEqual(range(40, 105).map((m) => m.content))
  })

  test("same epoch: a detached range without overlap stays and only total moves", () => {
    const detached: Snapshot = { ...fold(null, snapOf(10, 30, 100, 9))! }
    expect(detached.sessions[0]!.total).toBe(100)
    const next = fold(detached, snapOf(60, 120, 120, 9))!
    const session = next.sessions[0]!
    expect([session.base, session.total, session.history_rev]).toEqual([10, 120, 0])
    expect(session.messages).toBe(detached.sessions[0]!.messages)
  })

  test("same epoch: a detached range that overlaps the tail merges into it", () => {
    const detached = fold(null, snapOf(50, 70, 100, 9))!
    const next = fold(detached, snapOf(65, 100, 100, 9))!
    expect([next.sessions[0]!.base, next.sessions[0]!.messages.length]).toEqual([50, 50])
    expect(next.sessions[0]!.messages[0]).toBe(detached.sessions[0]!.messages[0])
  })

  test("a new epoch adopts the incoming tail and bumps the history revision", () => {
    let snap = fold(null, snapOf(60, 100, 100, 9))
    snap = applyHistoryPage(snap, page(40, 60, 9), "older")
    const next = fold(snap, snapOf(20, 50, 50, 10))!
    const session = next.sessions[0]!
    expect([session.base, session.total, session.epoch, session.history_rev]).toEqual([20, 50, 10, 1])
    expect(contents(next)).toEqual(range(20, 50).map((m) => m.content))
  })

  test("after invalidateRanges a snapshot with the same epoch value and new content is adopted", () => {
    const first = fold(null, snapOf(60, 100, 100, 9))!
    const untrusted = invalidateRanges(first)!
    expect(untrusted.sessions[0]!.epoch).toBe(-1)
    // The daemon rewound and the new connection happens to report the same epoch number.
    const rewound = { Snapshot: { sessions: [{ id: "s", messages: [{ role: "user", content: "fresh" }], messages_base: 60, messages_total: 61, history_epoch: 9 }], global: {} } }
    const next = fold(untrusted, rewound)!
    expect(contents(next)).toEqual(["fresh"])
    expect(next.sessions[0]!.history_rev).toBe(1)
    // An old daemon's shadow is not touched.
    const old = fold(null, { Snapshot: { sessions: [{ id: "s", messages: range(0, 3) }], global: {} } })
    expect(invalidateRanges(old)).toBe(old)
  })

  test("a daemon without the fields keeps the content comparison", () => {
    const raw = { Snapshot: { sessions: [{ id: "s", messages: range(0, 4) }], global: {} } }
    const first = fold(null, raw)!
    const same = fold(first, structuredClone(raw))!
    expect(same.sessions[0]!.messages).toBe(first.sessions[0]!.messages)
    const appended = fold(first, { Snapshot: { sessions: [{ id: "s", messages: range(0, 6) }], global: {} } })!
    expect(appended.sessions[0]!.history_rev).toBe(0)
    expect(appended.sessions[0]!.messages[3]).toBe(first.sessions[0]!.messages[3])
    expect(appended.sessions[0]!.total).toBe(6)
    const shorter = fold(appended, { Snapshot: { sessions: [{ id: "s", messages: range(0, 2) }], global: {} } })!
    expect(shorter.sessions[0]!.history_rev).toBe(1)
  })

  test("SessionProgress at the tail appends by absolute index", () => {
    const snap = fold(null, snapOf(60, 100, 100, 9))!
    expect(needsResync(snap, progress(100, [msg(100)]))).toBe(false)
    expect(needsResync(snap, progress(40, [msg(40)]))).toBe(true)
    const next = fold(snap, progress(100, [msg(100), msg(101)]))!
    const session = next.sessions[0]!
    expect([session.base, session.total, session.messages.length]).toEqual([60, 102, 42])
    expect(session.messages[0]).toBe(snap.sessions[0]!.messages[0])
    // An in-place replacement of loaded messages truncates there.
    const replaced = fold(next, progress(101, [{ role: "assistant", content: "edited" }]))!
    expect(replaced.sessions[0]!.total).toBe(102)
    expect(contents(replaced).at(-1)).toBe("edited")
  })

  test("SessionProgress while detached moves total and counters but stores nothing", () => {
    const snap = fold(null, snapOf(10, 30, 100, 9))!
    expect(needsResync(snap, progress(100, []))).toBe(false)
    expect(needsResync(snap, progress(30, []))).toBe(true)
    const next = fold(snap, progress(100, [msg(100), msg(101)]))!
    const session = next.sessions[0]!
    expect(session.messages).toBe(snap.sessions[0]!.messages)
    expect([session.base, session.total, session.tokens_in]).toEqual([10, 102, 7])
    // A replacement inside the loaded range truncates it there and the range reaches the tail.
    const cut = fold(next, progress(20, [{ role: "user", content: "rewritten" }]))!
    expect([cut.sessions[0]!.base, cut.sessions[0]!.total, cut.sessions[0]!.messages.length]).toEqual([10, 21, 11])
  })

  test("applyHistoryPage joins adjacent pages of the same epoch and discards the rest", () => {
    const snap = fold(null, snapOf(60, 100, 100, 9))!
    const older = applyHistoryPage(snap, page(40, 60, 9), "older")!
    expect([older.sessions[0]!.base, older.sessions[0]!.messages.length]).toEqual([40, 60])
    expect(older.sessions[0]!.messages[20]).toBe(snap.sessions[0]!.messages[0])
    expect(applyHistoryPage(snap, page(30, 50, 9), "older")).toBeNull()
    expect(applyHistoryPage(snap, page(40, 60, 8), "older")).toBeNull()
    expect(applyHistoryPage(snap, { ...page(60, 60, 9) }, "older")).toBeNull()

    const detached = fold(null, snapOf(10, 30, 100, 9))!
    const newer = applyHistoryPage(detached, page(30, 50, 9), "newer")!
    expect([newer.sessions[0]!.base, newer.sessions[0]!.messages.length]).toEqual([10, 40])
    expect(applyHistoryPage(detached, page(31, 50, 9), "newer")).toBeNull()
    // A page that starts before the end (it would not open on a tool result) joins past the overlap.
    const overlapping = applyHistoryPage(detached, page(28, 50, 9), "newer")!
    expect(overlapping.sessions[0]!.messages.map((m) => m.content)).toEqual(range(10, 50).map((m) => m.content))
    expect(overlapping.sessions[0]!.messages[19]).toBe(detached.sessions[0]!.messages[19])
    expect(applyHistoryPage(detached, page(20, 30, 9), "newer")).toBeNull()
    expect(applyHistoryPage(detached, page(30, 50, 10), "newer")).toBeNull()
    // Messages past the client's total wait for their deltas.
    const ahead = applyHistoryPage(fold(null, snapOf(10, 95, 100, 9)), page(95, 105, 9, 105), "newer")!
    expect(ahead.sessions[0]!.messages.length).toBe(90)

    const tail = applyHistoryPage(detached, page(70, 100, 9), "tail")!
    expect([tail.sessions[0]!.base, tail.sessions[0]!.messages.length, tail.sessions[0]!.total]).toEqual([70, 30, 100])
    expect(applyHistoryPage(detached, page(60, 90, 9), "tail")).toBeNull()
  })
})
