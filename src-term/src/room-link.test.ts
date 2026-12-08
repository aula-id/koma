import { expect, test } from "bun:test"
import { parseRoomFrame } from "./room-link.ts"

test("room frames keep the chief, the lanes, the shelf and the map", () => {
  expect(parseRoomFrame("hello")).toEqual({ type: "hello", kind: "" })
  expect(parseRoomFrame({ hello: { kind: "secure" } })).toEqual({ type: "hello", kind: "secure" })
  expect(parseRoomFrame({ chief: { text: "ready" } })).toEqual({ type: "chief", text: "ready" })
  expect(parseRoomFrame({ lane_chat: { avatar: "red", text: "looking" } })).toEqual({ type: "lane", avatar: "red", text: "looking" })
  expect(parseRoomFrame({ visible: { author: "chief", text: "dispatched" } })).toEqual({ type: "visible", author: "chief", text: "dispatched" })
  expect(parseRoomFrame({ status: { digest: "red running", timeline: "red ·", shelf: "claims/a", trajectory: "goal", open: 1, verified: 0, returned: 0, reports: 0 } })).toMatchObject({
    type: "status",
    digest: "red running",
    shelf: "claims/a",
    trajectory: "goal",
  })
  expect(parseRoomFrame({ closed: null })).toEqual({ type: "closed" })
  expect(parseRoomFrame("closed")).toEqual({ type: "closed" })
  expect(parseRoomFrame({ Snapshot: {} })).toBeNull()
})

test("a part frame carries thinking, a tool call or a tool result", () => {
  expect(parseRoomFrame({ part: { author: "chief", lane: "chat", part: { kind: "reasoning", text: "hm" } } })).toEqual({ type: "part", author: "chief", lane: "chat", part: { kind: "reasoning", text: "hm" } })
  expect(parseRoomFrame({ part: { author: "red", lane: "work", part: { kind: "tool_call", id: "c1", name: "bash", args: "{}" } } })).toEqual({ type: "part", author: "red", lane: "work", part: { kind: "tool_call", id: "c1", name: "bash", args: "{}" } })
  expect(parseRoomFrame({ part: { author: "red", lane: "work", part: { kind: "tool_result", id: "c1", ok: false, result: "boom" } } })).toEqual({ type: "part", author: "red", lane: "work", part: { kind: "tool_result", id: "c1", ok: false, result: "boom" } })
  expect(parseRoomFrame({ part: { author: "red", lane: "work", part: { kind: "other" } } })).toBeNull()
})

test("live delta parts parse", () => {
  expect(parseRoomFrame({ part: { author: "chief", lane: "chat", part: { kind: "text_delta", text: "Hel" } } })).toEqual({ type: "part", author: "chief", lane: "chat", part: { kind: "text_delta", text: "Hel" } })
  expect(parseRoomFrame({ part: { author: "chief", lane: "chat", part: { kind: "reasoning_delta", text: "hm" } } })).toEqual({ type: "part", author: "chief", lane: "chat", part: { kind: "reasoning_delta", text: "hm" } })
})

test("a pasted frame carries the text to put in the draft", () => {
  expect(parseRoomFrame({ pasted: { insert: "[Image #1]" } })).toEqual({ type: "pasted", insert: "[Image #1]" })
})

import { createConnection, createServer } from "node:net"
import { mkdtempSync } from "node:fs"
import { FrameReader } from "./protocol.ts"
import { RoomLink } from "./room-link.ts"

test("a message sent before the daemon answers is delivered once it connects", async () => {
  // A named pipe on Windows, a socket file elsewhere.
  const sock = process.platform === "win32" ? String.raw`\\.\pipe\koma-link-${process.pid}-${Date.now()}` : `${mkdtempSync("/tmp/koma-link-")}/s.sock`
  const got: unknown[] = []
  const server = createServer((c) => {
    const reader = new FrameReader()
    c.on("data", (d: Buffer) => { for (const f of reader.push(d)) got.push(f) })
  })
  await new Promise<void>((r) => server.listen(sock, () => r()))
  const link = new RoomLink(() => {}, () => {})
  link.sendUser("first words")
  link.paste("pasted")
  await Bun.sleep(20)
  expect(got).toEqual([])
  const socket = createConnection({ path: sock })
  await new Promise<void>((r) => socket.once("connect", () => r()))
  link.attach(socket)
  await Bun.sleep(60)
  link.close()
  server.close()
  expect(got).toEqual(["hello", { user: { text: "first words" } }, { paste: { text: "pasted" } }])
})

test("a hello from an older daemon is the bare kind; a newer one names its layout, commands and roster", () => {
  expect(parseRoomFrame({ hello: { kind: "secure", replayed: 2 } })).toEqual({ type: "hello", kind: "secure" })
  const hello = parseRoomFrame({ hello: { kind: "secure", preset: "casual", layout: "chat", commands: ["status", "target"], lineup: [{ avatar: "coder", role: "coder", display: "Coder", alias: "CD", origin: "preset", order: 2, ink: "success" }], lineup_total: 3 } })
  expect(hello).toEqual({
    type: "hello", kind: "secure", preset: "casual", layout: "chat", commands: ["status", "target"],
    lineup: [{ avatar: "coder", role: "coder", display: "Coder", alias: "CD", origin: "preset", order: 2, ink: "success" }], lineup_total: 3,
  })
  // A hello with a layout and no roster still parses, with empty defaults.
  expect(parseRoomFrame({ hello: { kind: "secure", layout: "security" } })).toMatchObject({ layout: "security", commands: [], lineup: [], lineup_total: 0 })
})

test("checklist and target-ask frames parse with defaults", () => {
  expect(parseRoomFrame({ checklist: { slots: [{ slot: "target_branch", hard: true }, { slot: "target_branch", hard: true, value: { kind: "branch", name: "feat/login" }, set_by: "user", locked_by: "w1" }] } })).toEqual({
    type: "checklist",
    slots: [
      { slot: "target_branch", hard: true, value: undefined, set_by: undefined, locked_by: undefined },
      { slot: "target_branch", hard: true, value: { kind: "branch", name: "feat/login", from: undefined }, set_by: "user", locked_by: "w1" },
    ],
  })
  expect(parseRoomFrame({ target_ask: { reason: "r", current: "feat/login", default_branch: "main", candidates: ["a", "b"] } })).toEqual({
    type: "target_ask", ask: { reason: "r", current: "feat/login", default_branch: "main", candidates: ["a", "b"], repo: true, detached: undefined },
  })
  expect(parseRoomFrame({ target_ask: { repo: false, detached: "3f2a91c" } })).toMatchObject({ ask: { repo: false, detached: "3f2a91c", candidates: [] } })
})

test("an ultra room's proposal and its close parse, and a Plan row says why it is off", () => {
  expect(parseRoomFrame({ hello: { kind: "ultra", features: ["presets", "proposals"] } })).toEqual({ type: "hello", kind: "ultra" })
  expect(parseRoomFrame({ proposal: { id: "p1", what: "model", title: "Save Fast for chief (chat) for every project?", body: "Every Casual room picks it up.", draft: { avatar: "chief" }, warnings: ["w"], base_revision: "ab12" } })).toEqual({
    type: "proposal", id: "p1", what: "model", title: "Save Fast for chief (chat) for every project?", body: "Every Casual room picks it up.", warnings: ["w"], base_revision: "ab12", draft: { avatar: "chief" },
  })
  expect(parseRoomFrame({ proposal: { id: "p2", title: "t", base_revision: "x" } })).toMatchObject({ type: "proposal", warnings: [], body: "" })
  expect(parseRoomFrame({ proposal_closed: { id: "p1", outcome: "saved" } })).toEqual({ type: "proposal_closed", id: "p1", outcome: "saved" })
  const plan = { id: "m9", name: "PlanM", model_id: "plan-1", provider: "claude", available: false, reason: "ClaudeAI (Plan) isn't available in /ultra" }
  expect(parseRoomFrame({ models: { choices: [plan, { id: "m1", name: "Fast", model_id: "f", provider: "acme" }], lanes: [] } })).toEqual({
    type: "models", lanes: [], choices: [plan, { id: "m1", name: "Fast", model_id: "f", provider: "acme" }],
  })
})

test("proposeModel and decide send their frames, queued until the daemon connects", async () => {
  const sock = process.platform === "win32" ? String.raw`\\.\pipe\koma-link-ultra-${process.pid}-${Date.now()}` : `${mkdtempSync("/tmp/koma-link-")}/s.sock`
  const got: unknown[] = []
  const server = createServer((c) => {
    const reader = new FrameReader()
    c.on("data", (d: Buffer) => { for (const f of reader.push(d)) got.push(f) })
  })
  await new Promise<void>((r) => server.listen(sock, () => r()))
  const link = new RoomLink(() => {}, () => {})
  link.proposeModel("chief", "chat", "m1")
  link.proposeModel("chief", "chat", "")
  link.decide("p1", true, "ab12")
  link.decide("p1", false, "ab12")
  const socket = createConnection({ path: sock })
  await new Promise<void>((r) => socket.once("connect", () => r()))
  link.attach(socket)
  await Bun.sleep(60)
  link.close()
  server.close()
  expect(got).toEqual([
    "hello",
    { propose_model: { avatar: "chief", lane: "chat", choice: "m1" } },
    { propose_model: { avatar: "chief", lane: "chat", choice: "" } },
    { decide: { id: "p1", yes: true, base_revision: "ab12" } },
    { decide: { id: "p1", yes: false, base_revision: "ab12" } },
  ])
})
