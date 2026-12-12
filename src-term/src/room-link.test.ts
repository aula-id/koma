import { expect, test } from "bun:test"
import { parseRoomFrame, swarmOf } from "./room-link.ts"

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
  expect(got).toEqual(["hello", "fallback_ready", { user: { text: "first words" } }, { paste: { text: "pasted" } }])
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

test("checklist frames parse with defaults", () => {
  expect(parseRoomFrame({ checklist: { slots: [{ slot: "target_branch", hard: true }, { slot: "target_branch", hard: true, value: { kind: "branch", name: "feat/login" }, set_by: "user", locked_by: "w1" }] } })).toEqual({
    type: "checklist",
    slots: [
      { slot: "target_branch", hard: true, value: undefined, set_by: undefined, locked_by: undefined },
      { slot: "target_branch", hard: true, value: { kind: "branch", name: "feat/login", from: undefined }, set_by: "user", locked_by: "w1" },
    ],
  })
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
    "hello", "fallback_ready",
    { propose_model: { avatar: "chief", lane: "chat", choice: "m1" } },
    { propose_model: { avatar: "chief", lane: "chat", choice: "" } },
    { decide: { id: "p1", yes: true, base_revision: "ab12" } },
    { decide: { id: "p1", yes: false, base_revision: "ab12" } },
  ])
})

test("a status frame carries the swarm, cut to the wire's windows, and the idle lanes it left out", () => {
  const tasks = Array.from({ length: 70 }, (_, i) => ({ id: `t${i}`, title: "x".repeat(120), phase: "coding", owner: "coder-a", adds: 1, dels: 2, files: 3, round: 0 }))
  const queue = Array.from({ length: 40 }, (_, i) => ({ task: `t${i}`, owner: "coder-a", state: "ready" }))
  const frame = parseRoomFrame({ status: {
    digest: "", timeline: "", shelf: "", trajectory: "", open: 0, verified: 0, returned: 0, reports: 0, idle_more: 152,
    swarm: { phase: "fan-out", counts: { total: 200, coding: 70 }, tasks, task_count: 200, merge_queue: queue, queue_total: 40, integration: { branch: "ultra/a/integration", head: "a81c0e2", ahead: 1 }, test_command: "cargo test" },
  } })
  if (!frame || frame.type !== "status") throw new Error("not a status frame")
  expect(frame.idle_more).toBe(152)
  expect(frame.swarm!.tasks.length).toBe(64)
  expect(frame.swarm!.tasks[0]!.title.length).toBe(80)
  expect(frame.swarm!.merge_queue.length).toBe(32)
  expect(frame.swarm!.task_count).toBe(200)
  expect(frame.swarm!.queue_total).toBe(40)
  expect(frame.swarm!.counts.coding).toBe(70)
  expect(frame.swarm!.integration).toEqual({ branch: "ultra/a/integration", head: "a81c0e2", ahead: 1 })
})

test("a status frame from a room with no swarm has none, and an older daemon's land fields default", () => {
  const frame = parseRoomFrame({ status: { digest: "", timeline: "", shelf: "", trajectory: "", open: 0, verified: 0, returned: 0, reports: 0 } })
  expect(frame && frame.type === "status" && frame.swarm).toBeFalsy()
  expect(parseRoomFrame({ status: { swarm: { phase: "plan" } } } as never)).toMatchObject({ type: "status", swarm: { phase: "plan", task_count: 0, tasks: [], counts: { total: 0 } } })
  expect(parseRoomFrame({ land_summary: { target: "main", target_is_default: true, tasks: 3, commits: 5, adds: 10, dels: 2, files: 4, tested_on: "abc", token: "t1", integration_branch: "ultra/a/integration", new_branch: false } })).toEqual({
    type: "land_summary",
    summary: { target: "main", target_is_default: true, new_branch: false, integration_branch: "ultra/a/integration", tasks: 3, commits: 5, adds: 10, dels: 2, files: 4, tested_on: "abc", token: "t1" },
  })
  expect(parseRoomFrame({ land_summary: {} })).toMatchObject({ type: "land_summary", summary: { target: "", target_is_default: false, token: "" } })
})

test("landPreview and land send their frames", async () => {
  const sock = process.platform === "win32" ? String.raw`\\.\pipe\koma-link-land-${process.pid}-${Date.now()}` : `${mkdtempSync("/tmp/koma-link-")}/s.sock`
  const got: unknown[] = []
  const server = createServer((c) => {
    const reader = new FrameReader()
    c.on("data", (d: Buffer) => { for (const f of reader.push(d)) got.push(f) })
  })
  await new Promise<void>((r) => server.listen(sock, () => r()))
  const link = new RoomLink(() => {}, () => {})
  link.landPreview()
  link.land("l1-2")
  const socket = createConnection({ path: sock })
  await new Promise<void>((r) => socket.once("connect", () => r()))
  link.attach(socket)
  await Bun.sleep(60)
  link.close()
  server.close()
  expect(got).toEqual(["hello", "fallback_ready", "land_preview", { land: { token: "l1-2" } }])
})

test("a keep names the lanes the prompt showed", async () => {
  const sock = process.platform === "win32" ? String.raw`\\.\pipe\koma-link-ack-${process.pid}-${Date.now()}` : `${mkdtempSync("/tmp/koma-link-")}/s.sock`
  const got: unknown[] = []
  const server = createServer((c) => {
    const reader = new FrameReader()
    c.on("data", (d: Buffer) => { for (const f of reader.push(d)) got.push(f) })
  })
  await new Promise<void>((r) => server.listen(sock, () => r()))
  const link = new RoomLink(() => {}, () => {})
  link.fallbackAck(true, [{ avatar: "red", lane: "work", extra: "x" } as { avatar: string; lane: string }])
  link.fallbackAck(false)
  const socket = createConnection({ path: sock })
  await new Promise<void>((r) => socket.once("connect", () => r()))
  link.attach(socket)
  await Bun.sleep(60)
  link.close()
  server.close()
  expect(got).toEqual(["hello", "fallback_ready", { fallback_ack: { keep: true, lanes: [{ avatar: "red", lane: "work" }] } }, { fallback_ack: { keep: false, lanes: [] } }])
})

test("the /tasks user frames send exactly the shapes the daemon reads", async () => {
  const sock = process.platform === "win32" ? String.raw`\\.\pipe\koma-link-tasks-${process.pid}-${Date.now()}` : `${mkdtempSync("/tmp/koma-link-")}/s.sock`
  const got: unknown[] = []
  const server = createServer((c) => {
    const reader = new FrameReader()
    c.on("data", (d: Buffer) => { for (const f of reader.push(d)) got.push(f) })
  })
  await new Promise<void>((r) => server.listen(sock, () => r()))
  const link = new RoomLink(() => {}, () => {})
  link.landDryRun()
  link.holdTask("t1")
  link.resumeTask("t1")
  link.holdGoal()
  link.resumeGoal()
  link.dropTask("t2", "wrong plan")
  link.dropGoal("all of it")
  link.retryTask("t3", "use v2")
  link.taskDiff("t1")
  link.taskDiff("t1", 2)
  link.taskWhy("t1")
  const socket = createConnection({ path: sock })
  await new Promise<void>((r) => socket.once("connect", () => r()))
  link.attach(socket)
  await Bun.sleep(80)
  link.close()
  server.close()
  expect(got).toEqual([
    "hello", "fallback_ready", "land_dry_run", { hold_task: { task: "t1" } }, { resume_task: { task: "t1" } }, "hold_goal", "resume_goal",
    { drop_task: { task: "t2", reason: "wrong plan" } }, { drop_goal: { reason: "all of it" } }, { retry_task: { task: "t3", note: "use v2" } },
    { task_diff: { task: "t1" } }, { task_diff: { task: "t1", round: 2 } }, { task_why: { task: "t1" } },
  ])
})

test("the /tasks answers parse with every field defaulted", () => {
  expect(parseRoomFrame({ task_action: { action: "drop", task: "t1", ok: true, message: "t1 is dropped.", dependents: ["t2", "t3"] } })).toEqual({
    type: "task_action",
    result: { action: "drop", task: "t1", ok: true, message: "t1 is dropped.", dependents: ["t2", "t3"], dropped: [], commits_lost: false, adds: 0, dels: 0 },
  })
  expect(parseRoomFrame({ task_action: { action: "retry", task: "t1", ok: true, message: "m", commits_lost: true, adds: 4, dels: 1 } })).toMatchObject({ type: "task_action", result: { commits_lost: true, adds: 4, dels: 1, dependents: [] } })
  expect(parseRoomFrame({ task_action: {} })).toMatchObject({ type: "task_action", result: { ok: false, message: "" } })
  expect(parseRoomFrame({ task_diff: { task: "t1", ok: true, round: 1, rounds: 2, head: "abc", adds: 3, dels: 1, files: 1, changed: ["a.ts"], outside: ["b.ts"], diff: "+x", truncated: true } })).toEqual({
    type: "task_diff",
    diff: { task: "t1", ok: true, error: "", round: 1, rounds: 2, phase: "", owner: "", branch: "", base: "", head: "abc", adds: 3, dels: 1, files: 1, changed: ["a.ts"], outside: ["b.ts"], diff: "+x", truncated: true },
  })
  expect(parseRoomFrame({ task_diff: { task: "zz", error: "There is no task zz." } })).toMatchObject({ type: "task_diff", diff: { ok: false, error: "There is no task zz.", diff: "", outside: [] } })
  const events = Array.from({ length: 300 }, () => ({ kind: "review", round: 0, who: "bob", verdict: "reject", text: "", must_fix: ["a"] }))
  const why = parseRoomFrame({ task_why: { task: "t1", ok: true, title: "login", phase: "blocked", held: true, review_round: 2, events } })
  expect(why).toMatchObject({ type: "task_why", why: { task: "t1", held: true, review_round: 2, conflict_round: 0 } })
  expect(why && why.type === "task_why" && why.why.events.length).toBe(200)
  expect(why && why.type === "task_why" && why.why.events[0]).toEqual({ kind: "review", round: 0, who: "bob", verdict: "reject", text: "", must_fix: ["a"], excerpt: "" })
  expect(parseRoomFrame({ land_dry_run: { would_land: false, refusal: "Your working tree must be clean", unfinished: ["t4"], tree_clean: false } })).toMatchObject({
    type: "land_dry_run",
    dry: { would_land: false, refusal: "Your working tree must be clean", unfinished: ["t4"], tree_clean: false, ff_possible: true, tests_fresh: false, token: "" },
  })
})

test("the swarm of a status frame carries the hold, the spend and what a drop would block", () => {
  const frame = parseRoomFrame({ status: { swarm: {
    phase: "fan-out", goal_held: true, counts: { total: 2, held: 1 },
    tasks: [{ id: "t1", title: "a", phase: "queued", owner: "", held: true, spend_usd: 0.31, dependents: ["t2"], has_commits: true, note: "why" }, { id: "t2", title: "b", phase: "queued" }],
  }, lanes: [{ avatar: "alice", phase: "held", held: true }] } })
  expect(frame).toMatchObject({ type: "status", swarm: { goal_held: true, counts: { held: 1 } } })
  const swarm = frame && frame.type === "status" ? frame.swarm! : undefined
  expect(swarm!.tasks[0]).toMatchObject({ held: true, spend_usd: 0.31, dependents: ["t2"], has_commits: true, note: "why" })
  expect(swarm!.tasks[1]).toMatchObject({ held: false, spend_usd: 0, dependents: [], has_commits: false, note: "" })
  expect(frame && frame.type === "status" && frame.lanes[0]).toMatchObject({ phase: "held", held: true })
  expect(parseRoomFrame({ status: { swarm: { phase: "plan" } } })).toMatchObject({ swarm: { goal_held: false, counts: { held: 0 } } })
})

test("goal_proposal, goal_closed and git_init_proposal parse with every field defaulted", () => {
  const goal = parseRoomFrame({ goal_proposal: {
    token: "t1", branch: "feat/x", reason: "r", by_chief: true,
    rows: [{ repo: "player", short: "player", exists: false, from: "main", base12: "3f2a91c0d4e5", default_branch: false, dirty: true, ok: true, problem: "" }, { repo: "app" }],
    available: [["player", "player"], ["app", "app"]],
    cleanup: { repos: [{ repo: "player", short: "player", worktrees: ["w"], branches: ["b"] }], tasks: 2, queue: 1, unmerged: ["t1"], lanes_with_context: 3, shelf_items: 4 },
    needs_default_confirm: true, refusal: "",
  } })
  expect(goal).toMatchObject({ type: "goal_proposal", preview: { token: "t1", branch: "feat/x", by_chief: true, needs_default_confirm: true } })
  if (goal?.type !== "goal_proposal") throw new Error("not a goal proposal")
  expect(goal.preview.rows[0]).toMatchObject({ repo: "player", dirty: true, ok: true })
  expect(goal.preview.rows[1]).toMatchObject({ repo: "app", ok: false, exists: false, problem: "" })
  expect(goal.preview.available).toEqual([{ repo: "player", short: "player" }, { repo: "app", short: "app" }])
  expect(goal.preview.cleanup).toEqual({ repos: [{ repo: "player", short: "player", worktrees: ["w"], branches: ["b"] }], tasks: 2, queue: 1, unmerged: ["t1"], lanes_with_context: 3, shelf_items: 4 })
  expect(parseRoomFrame({ goal_proposal: { token: "t2" } })).toMatchObject({ type: "goal_proposal", preview: { token: "t2", rows: [], available: [], cleanup: null, refusal: "" } })
  expect(parseRoomFrame({ goal_closed: { token: "t1", outcome: "set" } })).toEqual({ type: "goal_closed", token: "t1", outcome: "set" })
  expect(parseRoomFrame({ git_init_proposal: { token: "g", dir: ".", path: "/w", reason: "why" } })).toEqual({ type: "git_init_proposal", ask: { token: "g", dir: ".", path: "/w", reason: "why" } })
})

test("the swarm and the land dry run carry the repo fields only when the daemon sends them", () => {
  const status = (swarm: object) => parseRoomFrame({ status: { digest: "", timeline: "", shelf: "", trajectory: "", open: 0, verified: 0, returned: 0, reports: 0, lanes: [], events: [], now_ms: 0, swarm } })
  const base = { phase: "fan-out", counts: {}, tasks: [{ id: "t1", title: "x", phase: "coding", repo: "player" }], task_count: 1, merge_queue: [], queue_total: 0, integration: { branch: "b", head: "h", ahead: 0 } }
  const one = status(base)
  if (one?.type !== "status") throw new Error("not a status")
  expect(one.swarm?.repos).toBeUndefined()
  const many = status({ ...base, repos: [{ repo: "player", short: "player", integration: { branch: "ultra/ab/integration", head: "abc", ahead: 1 }, queue: 2, test_command: "bun test" }] })
  if (many?.type !== "status") throw new Error("not a status")
  expect(many.swarm?.repos).toEqual([{ repo: "player", short: "player", branch: "ultra/ab/integration", head: "abc", queue: 2, test_command: "bun test" }])
  expect(many.swarm?.tasks[0]!.repo).toBe("player")
  const dry = parseRoomFrame({ land_dry_run: { would_land: true, repos: [{ repo: "player", short: "player", ok: true, problems: [], tasks: 2 }] } })
  if (dry?.type !== "land_dry_run") throw new Error("not a dry run")
  expect(dry.dry.repos?.[0]).toMatchObject({ repo: "player", ok: true, tasks: 2, tree_clean: true, ff_possible: true })
  const none = parseRoomFrame({ land_dry_run: { would_land: true } })
  if (none?.type !== "land_dry_run") throw new Error("not a dry run")
  expect(none.dry.repos).toBeUndefined()
})

test("the goal frames go out as the daemon names them", async () => {
  const { RoomLink } = await import("./room-link.ts")
  const sent: unknown[] = []
  const link = new RoomLink(() => {}, () => {})
  ;(link as unknown as { send: (v: unknown) => void }).send = (v) => sent.push(v)
  link.goalDraft("feat/x", ["a", "b"])
  link.setGoal("t1", true)
  link.goalDecline("t1")
  link.gitInit("g1", false)
  expect(sent).toEqual([
    { goal_draft: { branch: "feat/x", scope: ["a", "b"] } },
    { set_goal: { token: "t1", confirm_default_branch: true } },
    { goal_decline: { token: "t1" } },
    { git_init: { token: "g1", yes: false } },
  ])
})

test("swarmOf reads the repos and the task repo the daemon sends", () => {
  const s = swarmOf({
    phase: "fan-out", counts: {}, tasks: [{ id: "t1", title: "a", phase: "coding", repo: "/w/api" }, { id: "t2", title: "b", phase: "queued" }], task_count: 2,
    merge_queue: [], queue_total: 0, integration: { branch: "", head: "", ahead: 0 },
    repos: [{ repo: "/w/api", short: "api", integration: { branch: "ultra/x", head: "abc", ahead: 1 }, queue: 2, test_command: "make" }],
  })!
  expect(s.repos).toEqual([{ repo: "/w/api", short: "api", branch: "ultra/x", head: "abc", queue: 2, test_command: "make" }])
  expect(s.tasks[0]!.repo).toBe("/w/api")
  expect(s.tasks[1]!.repo).toBeUndefined()
})

test("swarmOf reads the build load and leaves it out when the daemon sends none", () => {
  const base = { phase: "fan-out", counts: {}, tasks: [], task_count: 0, merge_queue: [], queue_total: 0, integration: { branch: "", head: "", ahead: 0 } }
  expect(swarmOf(base)!.resources).toBeUndefined()
  const s = swarmOf({ ...base, resources: { slots: 2, busy: 1, waiting: 3, mem_available_gb: 3.1, low: true } })!
  expect(s.resources).toEqual({ slots: 2, busy: 1, waiting: 3, mem_available_gb: 3.1, low: true })
})

test("land_offer and land_offer_closed parse with every field defaulted", () => {
  expect(parseRoomFrame({ land_offer: { summary: "Login shipped.", token: "l1" } })).toEqual({ type: "land_offer", summary: "Login shipped.", token: "l1" })
  expect(parseRoomFrame({ land_offer: {} })).toEqual({ type: "land_offer", summary: "", token: "" })
  expect(parseRoomFrame({ land_offer_closed: { token: "l1" } })).toEqual({ type: "land_offer_closed", token: "l1" })
})

test("a status frame carries the admission gauge, and an older daemon's has none", () => {
  const base = { digest: "", timeline: "", shelf: "", trajectory: "", open: 0, verified: 0, returned: 0, reports: 0 }
  const frame = parseRoomFrame({ status: { ...base, limits: { live: 3, running: 2, coding: 1, running_code: 1 }, lanes: [{ avatar: "coder", phase: "waiting", waiting: "coding lanes 1/1" }] } })
  if (!frame || frame.type !== "status") throw new Error("not a status frame")
  expect(frame.limits).toEqual({ live: 3, running: 2, coding: 1, running_code: 1 })
  expect(frame.lanes[0]!.waiting).toBe("coding lanes 1/1")
  const open = parseRoomFrame({ status: { ...base, limits: { live: 16, running: 1, running_code: 0 } } })
  expect(open && open.type === "status" && open.limits).toEqual({ live: 16, running: 1, running_code: 0 })
  const old = parseRoomFrame({ status: base })
  expect(old && old.type === "status" && "limits" in old).toBe(false)
})
