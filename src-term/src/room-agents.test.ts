import { expect, test } from "bun:test"
import type { LaneInfo, LineupMember, SpendInfo, SwarmStatus, SwarmTask } from "./room-link.ts"
import type { Line } from "./room-turns.ts"
import {
  type AgentRow, agentCols, agentLine, agentRows, agentsTitle, agentSub, casualWidths, changeLine, changeRows, CHANGE_ROWS, coderFit, coderHeight, coderWindow, laneCard, limitLine, MIN_HEIGHT, MIN_WIDTH, shortName, swarmWidths, tailPath, tooSmall,
} from "./room-agents.ts"

const lane = (avatar: string, role: string, over: Partial<LaneInfo> = {}): LaneInfo => ({
  avatar, display: avatar, alias: avatar.slice(0, 2).toUpperCase(), role, lane: "work", phase: "idle", task: "", started_ms: 0, last_event_ms: 0, steps: 0, last_tool: "", error: "", ...over,
})
const member = (avatar: string, role: string, origin = "preset", order = 0): LineupMember => ({ avatar, role, display: avatar, alias: "", origin, order, ink: "accent" })
const task = (id: string, phase: string, owner = "", over: Partial<SwarmTask> = {}): SwarmTask => ({ id, title: `title ${id}`, phase, owner, adds: 0, dels: 0, files: 0, round: 0, ...over })
const swarm = (tasks: SwarmTask[]): SwarmStatus => ({
  phase: "fan-out", counts: { total: tasks.length, queued: 0, coding: 0, review: 0, test: 0, merge: 0, integrated: 0, dropped: 0 }, tasks, task_count: tasks.length, merge_queue: [], queue_total: 0,
  integration: { branch: "b", head: "h", ahead: 0 }, test_command: "",
})
const spend = (usd: number, over: Partial<SpendInfo> = {}): SpendInfo => ({ total: { usd, tokens: 0, unpriced_calls: 0 }, by_phase: {}, ...over })

test("there is a minimum size and nothing smaller than it draws a layout", () => {
  expect([MIN_WIDTH, MIN_HEIGHT]).toEqual([110, 24])
  expect(tooSmall(110, 24)).toBe(false)
  expect(tooSmall(109, 40)).toBe(true)
  expect(tooSmall(160, 23)).toBe(true)
})

test("casual gives the chat about 70% and the sidebar the rest, within bounds", () => {
  expect(casualWidths(110)).toEqual({ chat: 77, side: 33 })
  expect(casualWidths(100).side).toBe(30)
  expect(casualWidths(300).side).toBe(44)
  for (const w of [100, 120, 160, 240]) { const c = casualWidths(w); expect(c.chat + c.side).toBe(w) }
})

test("ultracode gives the chat about 55%, then the agents box and the goal box, which always fit", () => {
  expect(swarmWidths(110)).toEqual({ chat: 56, agents: 30, goal: 24 })
  expect(swarmWidths(120)).toEqual({ chat: 66, agents: 30, goal: 24 })
  for (const w of [100, 110, 140, 200, 300]) {
    const s = swarmWidths(w)
    expect(s.chat + s.agents + s.goal).toBe(w)
    expect(s.agents).toBeGreaterThanOrEqual(30)
    expect(s.goal).toBeGreaterThanOrEqual(24)
  }
  expect(swarmWidths(200).chat).toBe(110)
  expect(swarmWidths(100)).toEqual({ chat: 46, agents: 30, goal: 24 })
})

test("bots are pinned in a fixed order, then coders with the preset's first and the user's after", () => {
  const lineup = [member("chief", "chief"), member("clerk", "clerk"), member("coder-alice", "coder", "preset"), member("coder-zed", "coder", "user"), member("coder-bob", "coder", "preset"), member("code-tester", "code-tester"), member("code-reviewer", "code-reviewer")]
  const rows = agentRows([lane("coder-bob", "coder")], lineup, undefined, true)
  expect(rows.bots.map((r) => r.name)).toEqual(["chief", "clerk", "reviewer", "tester"])
  expect(rows.coders.map((r) => r.name)).toEqual(["alice", "bob", "zed"])
  expect(shortName("coder")).toBe("coder")
})

test("the chief and the clerk are on the box before the first status frame", () => {
  const rows = agentRows([], undefined, undefined, false)
  expect(rows.bots.map((r) => r.name)).toEqual(["chief", "clerk"])
  expect(rows.bots.every((r) => r.state === "idle" && r.spend === "$0.00")).toBe(true)
  expect(rows.coders).toEqual([])
})

test("casual states: a running lane spins and names its tool, the chief talks, an idle one is quiet", () => {
  const table = [lane("chief", "chief", { phase: "running" }), lane("clerk", "clerk"), lane("coder", "coder", { phase: "running", last_tool: "edit", task: "code: remember email", spend_usd: 0.19 }), lane("coder-dana", "coder", { phase: "done" })]
  const rows = agentRows(table, [member("chief", "chief"), member("clerk", "clerk"), member("coder", "coder"), member("coder-dana", "coder", "user")], undefined, false)
  expect(rows.bots[0]).toMatchObject({ name: "chief", state: "talk", spinning: true })
  expect(rows.bots[1]).toMatchObject({ name: "clerk", state: "idle", glyph: "·" })
  expect(rows.coders[0]).toMatchObject({ name: "coder", state: "edit", spinning: true, spend: "$0.19", sub: "remember email" })
  expect(rows.coders[1]).toMatchObject({ name: "dana", state: "done", glyph: "✓" })
})

test("ultracode coders show their task, its state word and a round or step count", () => {
  const s = swarm([task("t1", "review", "coder-bob", { round: 2, title: "login form" }), task("t2", "coding", "coder-alice", { title: "token refresh" }), task("t3", "queued", "coder-charlie", { title: "logout" }), task("t4", "integrated", "coder-dana", { title: "remember email" })])
  const table = [lane("coder-alice", "coder", { phase: "running", steps: 14, spend_usd: 0.84 }), lane("coder-bob", "coder", { spend_usd: 0.31 }), lane("coder-charlie", "coder", { waiting: "live lanes 5/5" }), lane("coder-dana", "coder", { spend_usd: 0.12 })]
  const lineup = ["alice", "bob", "charlie", "dana"].map((n) => member(`coder-${n}`, "coder"))
  const { coders } = agentRows(table, lineup, s, true)
  expect(coders.map((r) => [r.name, r.state, r.sub, r.spend])).toEqual([
    ["alice", "t2 code", "token refresh · s14", "$0.84"],
    ["bob", "t1 review", "login form · r2", "$0.31"],
    ["charlie", "t3 wait", "logout", "—"],
    ["dana", "t4 done", "remember email", "$0.12"],
  ])
  expect(coders[0]).toMatchObject({ spinning: true })
  expect(coders[1]).toMatchObject({ glyph: "◐", tone: "info" })
  expect(coders[2]).toMatchObject({ glyph: "◷", tone: "warn" })
  expect(coders[3]).toMatchObject({ glyph: "✓", tone: "success" })
})

test("the reviewer and the tester name the task they are on; a held task and a failed lane are marked", () => {
  const s = swarm([task("t1", "review", "coder-bob", { round: 2 }), task("t9", "coding", "coder-eve", { held: true })])
  const table = [lane("code-reviewer", "code-reviewer", { phase: "running", spend_usd: 0.61 }), lane("code-tester", "code-tester"), lane("coder-eve", "coder"), lane("coder-bob", "coder", { phase: "failed", error: "x" })]
  const rows = agentRows(table, undefined, s, true)
  expect(rows.bots.find((r) => r.name === "reviewer")).toMatchObject({ state: "t1 r2", spinning: true, spend: "$0.61" })
  expect(rows.bots.find((r) => r.name === "tester")).toMatchObject({ state: "idle" })
  expect(rows.coders.find((r) => r.name === "eve")).toMatchObject({ state: "held", glyph: "‖" })
  expect(rows.coders.find((r) => r.name === "bob")).toMatchObject({ state: "failed", glyph: "✕", tone: "error" })
})

test("a lane's own limit tints its spend, and an unpriced lane says so", () => {
  const rows = agentRows([lane("coder", "coder", { spend_limit: "soft", spend_usd: 4 }), lane("coder-x", "coder", { spend_unknown: true }), lane("coder-y", "coder", { spend_limit: "hard" })], undefined, undefined, false)
  expect(rows.coders.map((r) => [r.spend, r.spendTone])).toEqual([["$4.00", "warn"], ["$?", "dim"], ["$0.00", "error"]])
})

test("the box title carries the total; without a status frame it adds the lanes up", () => {
  expect(agentsTitle(spend(3.12), [])).toBe("agents · $3.12")
  expect(agentsTitle(null, [lane("a", "coder", { spend_usd: 0.4 }), lane("b", "coder", { spend_usd: 0.01 })])).toBe("agents · $0.41")
  expect(agentsTitle({ total: { usd: 0, tokens: 5, unpriced_calls: 2 }, by_phase: {} }, [])).toBe("agents · spend unknown")
})

test("the last line is no limit, or used over the limit: dim, amber near it, red at it", () => {
  expect(limitLine(spend(1))).toEqual({ text: "no limit · /budget", tone: "dim" })
  expect(limitLine(null)).toEqual({ text: "no limit · /budget", tone: "dim" })
  expect(limitLine(spend(2, { hard: 10 }))).toEqual({ text: "$2.00 / $10.00", tone: "dim" })
  expect(limitLine(spend(8.5, { hard: 10 })).tone).toBe("warn")
  expect(limitLine(spend(10, { hard: 10 })).tone).toBe("error")
  expect(limitLine(spend(5, { soft: 5 })).tone).toBe("warn")
  expect(limitLine(spend(5, { hard: 20, banner: { tone: "soft", text: "x" } })).tone).toBe("warn")
  expect(limitLine(spend(5, { hard: 20, banner: { tone: "hard", text: "x" } })).tone).toBe("error")
})

test("a row is exactly as wide as the box, with its spend at the right edge, and the task sits on its own line", () => {
  const { coders } = agentRows([lane("coder-alice", "coder", { phase: "running", spend_usd: 0.84, steps: 14 })], [member("coder-alice", "coder")], swarm([task("t2", "coding", "coder-alice", { title: "token refresh" })]), true)
  const cols = agentCols(coders, 27)
  const line = agentLine(coders[0]!, 27, cols, "⠋")
  const text = line.map((s) => s.text).join("")
  expect([...text]).toHaveLength(27)
  expect(text).toBe("⠋ alice t2 code       $0.84")
  expect(text.endsWith("$0.84")).toBe(true)
  expect(agentSub(coders[0]!, 27).map((s) => s.text).join("")).toBe("  token refresh · s14")
  // A narrow box clips the state before the spend.
  const narrow = agentLine(coders[0]!, 18, agentCols(coders, 18), "⠋").map((s) => s.text).join("")
  expect([...narrow]).toHaveLength(18)
  expect(narrow.endsWith("$0.84")).toBe(true)
})

test("only the coder part scrolls: a window of coders with how many are above and below", () => {
  expect(coderWindow(5, 2, 0)).toEqual({ start: 0, shown: 2, below: 3, above: 0 })
  expect(coderWindow(5, 2, 2)).toEqual({ start: 2, shown: 2, below: 1, above: 2 })
  expect(coderWindow(5, 2, 99)).toEqual({ start: 3, shown: 2, below: 0, above: 3 })
  expect(coderWindow(1, 4, 0)).toEqual({ start: 0, shown: 1, below: 0, above: 0 })
  expect(coderWindow(3, 0, 0)).toEqual({ start: 0, shown: 0, below: 3, above: 0 })
})

const call = (id: string, name: string, args: object, ok = true) => ({ kind: "tool" as const, id, name, args: JSON.stringify(args), result: { ok, text: "" } })
const msg = (author: string, ...items: Line["items"]): Line => ({ id: `${author}-${items.length}`, author, lane: "work", items })

test("the changes box reads finished edits, writes and deletes from the transcript, newest first", () => {
  const lines: Line[] = [
    msg("coder-alice", call("1", "edit", { path: "src/login.tsx", old: "a\nb", new: "a\nb\nc\nd" })),
    msg("coder-bob", call("2", "write", { path: "src/new.ts", content: "x\ny\nz\n" })),
    msg("coder-alice", call("3", "delete", { path: "src/old.ts" })),
    msg("chief", { kind: "text", text: "done" }),
  ]
  const rows = changeRows(lines, swarm([task("t2", "coding", "coder-alice")]))
  expect(rows.map((r) => [r.coder, r.task, r.file, r.adds, r.dels, r.deleted])).toEqual([
    ["alice", "t2", "src/old.ts", 0, 0, true],
    ["bob", "", "src/new.ts", 3, 0, false],
    ["alice", "t2", "src/login.tsx", 4, 2, false],
  ])
})

test("a file edited again by the same author is one row with its totals; a failed call, a read and the user's lines count for nothing", () => {
  const lines: Line[] = [
    msg("coder", call("1", "edit", { path: "./a.ts", old: "x", new: "y" })),
    msg("coder", call("2", "edit", { path: "a.ts", old: "x", new: "y\nz" }), call("3", "edit", { path: "bad.ts", old: "x", new: "y" }, false), call("4", "read", { path: "r.ts" })),
    { id: "u", author: "you", items: [{ kind: "text", text: "hi" }] },
    msg("coder", { kind: "tool", id: "5", name: "edit", args: JSON.stringify({ path: "pending.ts" }) }),
    msg("coder", { kind: "tool", id: "6", name: "edit", args: "{not json", result: { ok: true, text: "" } }),
  ]
  const rows = changeRows(lines)
  expect(rows).toEqual([{ coder: "coder", task: "", file: "a.ts", adds: 3, dels: 2, deleted: false }])
})

test("only the six newest files show, whatever the number of edits", () => {
  const lines = Array.from({ length: 40 }, (_, i) => msg("coder", call(`c${i}`, "write", { path: `f${i}.ts`, content: "x" })))
  const rows = changeRows(lines)
  expect(rows).toHaveLength(CHANGE_ROWS)
  expect(rows.map((r) => r.file)).toEqual(["f39.ts", "f38.ts", "f37.ts", "f36.ts", "f35.ts", "f34.ts"])
})

test("a change row is exactly the box wide: casual `coder login.tsx +14−2`, ultracode `alice t2 path +12 −1`", () => {
  const row = { coder: "coder", task: "", file: "src/login.tsx", adds: 14, dels: 2, deleted: false }
  const casual = changeLine(row, 30, false, 5).map((s) => s.text).join("")
  expect(casual).toBe("coder login.tsx          +14−2")
  expect([...casual]).toHaveLength(30)
  const ultra = changeLine({ coder: "alice", task: "t2", file: "src/auth/refresh.ts", adds: 12, dels: 1, deleted: false }, 48, true, 5).map((s) => s.text).join("")
  expect(ultra).toBe("alice t2  src/auth/refresh.ts             +12 −1")
  expect([...ultra]).toHaveLength(48)
  expect(changeLine({ ...row, deleted: true }, 30, false, 5).map((s) => s.text).join("").endsWith("deleted")).toBe(true)
  // A long path keeps its tail, so the file name always shows.
  const long = changeLine({ coder: "alice", task: "t2", file: "packages/app/src/auth/deep/refresh.ts", adds: 1, dels: 0, deleted: false }, 40, true, 5).map((s) => s.text).join("")
  expect([...long]).toHaveLength(40)
  expect(long).toContain("…")
  expect(long).toContain("refresh.ts")
  expect(tailPath("a/b/c.ts", 20)).toBe("a/b/c.ts")
})

test("/lane's card reads from the same row as the box", () => {
  const table = [lane("coder-bob", "coder", { spend_usd: 0.31 })]
  expect(laneCard(table, [member("coder-bob", "coder")], swarm([task("t1", "review", "coder-bob", { title: "login form", round: 2 })]), "coder-bob", true))
    .toEqual({ name: "bob", mark: "◐", status: "t1 review", task: "login form · r2", stats: "$0.31" })
  expect(laneCard(table, undefined, undefined, "nobody", true)).toBeNull()
})

test("change_rows_carry_the_repo_with_several_repos", () => {
  const lines: Line[] = [msg("coder-alice", call("1", "edit", { path: "src/login.tsx", old: "a", new: "a\nb" }))]
  const holder = task("t2", "coding", "coder-alice", { repo: "player" })
  const one = changeRows(lines, swarm([holder]))
  expect(one[0]!.repo).toBeUndefined()
  const several = { ...swarm([holder]), repos: [{ repo: "player", short: "player", branch: "", head: "", queue: 0, test_command: "" }, { repo: "app", short: "app", branch: "", head: "", queue: 0, test_command: "" }] }
  const rows = changeRows(lines, several)
  expect(rows[0]!.repo).toBe("player")
  const text = changeLine(rows[0]!, 60, true, 5).map((s) => s.text).join("")
  expect(text).toContain("alice t2  player · src/login.tsx")
  // Single repo: the line is today's.
  expect(changeLine(one[0]!, 60, true, 5).map((s) => s.text).join("")).not.toContain("·")
})

const coderRow = (avatar: string, sub = ""): AgentRow => ({ avatar, name: shortName(avatar), bot: false, glyph: "·", spinning: false, tone: "dim", state: "idle", spend: "$0.00", spendTone: "dim", sub })

test("a coder with no task is one row; the second line is only there when it has something to say", () => {
  expect(coderHeight(coderRow("coder-alice"))).toBe(1)
  expect(coderHeight(coderRow("coder-alice", "token refresh"))).toBe(2)
  // Four idle coders fit in four rows (they used to take eight, with a blank row under each).
  const idle = ["alice", "bob", "carol", "dave"].map((n) => coderRow(`coder-${n}`))
  expect(coderFit(idle, 4, 0)).toEqual({ start: 0, shown: 4, below: 0, above: 0 })
  // Mixed: the window counts each coder's real height.
  const mixed = [coderRow("coder-a", "task a"), coderRow("coder-b"), coderRow("coder-c", "task c"), coderRow("coder-d")]
  expect(coderFit(mixed, 4, 0)).toEqual({ start: 0, shown: 2, below: 2, above: 0 })
  expect(coderFit(mixed, 6, 0)).toEqual({ start: 0, shown: 4, below: 0, above: 0 })
  // Scrolling past the end stops where the last coders fill the window.
  expect(coderFit(mixed, 4, 99)).toEqual({ start: 1, shown: 3, below: 0, above: 1 })
  expect(coderFit([], 4, 0)).toEqual({ start: 0, shown: 0, below: 0, above: 0 })
})

test("the agent rows of an idle coder carry no sub line, a coder with a task does", () => {
  const table = [lane("coder-alice", "coder", { phase: "running", task: "code: token refresh" }), lane("coder-bob", "coder")]
  const coders = agentRows(table, undefined, undefined, false).coders
  expect(coders.map((c) => [c.name, c.sub])).toEqual([["alice", "token refresh"], ["bob", ""]])
})

test("casual: a lane waiting for the coding lane reads queue, any other wait reads wait", () => {
  const lineup = [member("coder", "coder"), member("coder-bob", "coder")]
  const table = [lane("coder", "coder", { phase: "running" }), lane("coder-bob", "coder", { phase: "waiting", waiting: "coding lanes 1/1", task: "code: fix it" })]
  const rows = agentRows(table, lineup, undefined, false)
  expect(rows.coders.map((r) => [r.name, r.state])).toEqual([["coder", "work"], ["bob", "queue"]])
  expect(rows.coders[1]).toMatchObject({ glyph: "◷", tone: "warn" })
  const live = agentRows([lane("coder-bob", "coder", { phase: "waiting", waiting: "live lanes 3/3" })], lineup, undefined, false)
  expect(live.coders.find((r) => r.name === "bob")!.state).toBe("wait")
})

test("/lane's card carries the full waiting text only while the lane waits", () => {
  const lineup = [member("coder-bob", "coder")]
  const waiting = laneCard([lane("coder-bob", "coder", { phase: "waiting", waiting: "coding lanes 1/1" })], lineup, undefined, "coder-bob", false)
  expect(waiting?.waits).toBe("coding lanes 1/1")
  expect(laneCard([lane("coder-bob", "coder", { phase: "running" })], lineup, undefined, "coder-bob", false)).not.toHaveProperty("waits")
})
