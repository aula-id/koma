import { createConnection, createServer } from "node:net"
import { mkdtempSync } from "node:fs"
import { expect, test } from "bun:test"
import { FrameReader } from "./protocol.ts"
import { RoomLink, parseRoomFrame } from "./room-link.ts"

test("a page of minions parses without briefs, with its kinds, total and revision", () => {
  const frame = parseRoomFrame({
    minions: {
      rows: [{ id: "chief", display: "Chief", alias: "CF", kind: "chief", origin: "preset", brief_bytes: 0, focus: "", chat: "Opus", work: "-" }, { id: "coder-dana", display: "Dana", alias: "DA", kind: "coder", origin: "user", brief_bytes: 1048576, focus: "frontend: React/TS", chat: "default", work: "Sonnet" }],
      kinds: [{ kind: "coder", prefix: "coder-", used: 1, tools: ["read", "bash"], shelf: ["get"] }],
      total: 200, offset: 48, revision: "ab12",
    },
  })
  expect(frame).toEqual({
    type: "minions", total: 200, offset: 48, revision: "ab12",
    rows: [{ id: "chief", display: "Chief", alias: "CF", kind: "chief", origin: "preset", brief_bytes: 0, focus: "", chat: "Opus", work: "-" }, { id: "coder-dana", display: "Dana", alias: "DA", kind: "coder", origin: "user", brief_bytes: 1048576, focus: "frontend: React/TS", chat: "default", work: "Sonnet" }],
    kinds: [{ kind: "coder", prefix: "coder-", used: 1, tools: ["read", "bash"], shelf: ["get"] }],
  })
  expect(parseRoomFrame({ minions: {} })).toEqual({ type: "minions", rows: [], kinds: [], total: 0, offset: 0, revision: "" })
})

test("one minion's brief, a draft check and a minion proposal's whole draft parse", () => {
  expect(parseRoomFrame({ minion: { id: "coder-dana", brief: "Rust only.", tools: ["read"] } })).toEqual({ type: "minion", id: "coder-dana", brief: "Rust only.", focus: undefined, tools: ["read"], shelf: undefined })
  expect(parseRoomFrame({ minion: { id: "coder-dana", brief: "", focus: "Rust, CLI" } })).toMatchObject({ type: "minion", focus: "Rust, CLI" })
  expect(parseRoomFrame({ draft_check: { ok: false, errors: [{ field: "name", text: "Name must be coder-<name>." }] } })).toEqual({ type: "draft_check", ok: false, errors: [{ field: "name", text: "Name must be coder-<name>." }] })
  const big = "x".repeat(1 << 20)
  const proposal = parseRoomFrame({ proposal: { id: "p1", what: "minion", title: "t", body: "b", draft: { id: "coder-mia", brief: big }, warnings: [], base_revision: "r" } })
  expect(proposal).toMatchObject({ type: "proposal", what: "minion" })
  expect((proposal as unknown as { draft: { brief: string } }).draft.brief.length).toBe(1 << 20)
})

test("the minion requests send their frames, queued until the daemon connects", async () => {
  const sock = process.platform === "win32" ? String.raw`\\.\pipe\koma-link-minion-${process.pid}-${Date.now()}` : `${mkdtempSync("/tmp/koma-link-")}/s.sock`
  const got: unknown[] = []
  const server = createServer((c) => {
    const reader = new FrameReader()
    c.on("data", (d: Buffer) => { for (const f of reader.push(d)) got.push(f) })
  })
  await new Promise<void>((r) => server.listen(sock, () => r()))
  const link = new RoomLink(() => {}, () => {})
  link.listMinions(48)
  link.getMinion("coder-dana")
  link.minionDraft({ id: "coder-mia", kind: "coder" })
  link.proposeMinion({ id: "coder-mia", kind: "coder", brief: "SQL only.", work_model: "m1" })
  link.removeMinion("coder-dana")
  const socket = createConnection({ path: sock })
  await new Promise<void>((r) => socket.once("connect", () => r()))
  link.attach(socket)
  await Bun.sleep(60)
  link.close()
  server.close()
  expect(got).toEqual([
    "hello", "fallback_ready",
    { list_minions: { offset: 48 } },
    { get_minion: { id: "coder-dana" } },
    { minion_draft: { draft: { id: "coder-mia", kind: "coder" } } },
    { propose_minion: { draft: { id: "coder-mia", kind: "coder", brief: "SQL only.", work_model: "m1" } } },
    { remove_minion: { id: "coder-dana" } },
  ])
})

test("a draft_check carries the alias and the draft id it answers", () => {
  expect(parseRoomFrame({ draft_check: { ok: true, errors: [], alias: "MI", id: "coder-mia" } })).toEqual({ type: "draft_check", ok: true, errors: [], alias: "MI", id: "coder-mia" })
})
