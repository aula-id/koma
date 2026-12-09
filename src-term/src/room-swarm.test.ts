import { expect, test } from "bun:test"
import type { LaneInfo, LandInfo, SwarmStatus, SwarmTask, TargetAsk } from "./room-link.ts"
import {
  findLane, foldedLine, landCard, newBranchProblem, phaseBar, planRows, queueLine, queueRows, summaryLine, swarmTiles, targetConfirm, targetRows,
  tilesPerRow, tileRows, TILE_LIMIT,
} from "./room-swarm.ts"

const lane = (avatar: string, over: Partial<LaneInfo> = {}): LaneInfo => ({
  avatar, display: avatar, alias: avatar.slice(-2).toUpperCase(), role: "coder", lane: "work", phase: "idle", task: "", started_ms: 0, last_event_ms: 0, steps: 0, last_tool: "", error: "", ...over,
})
const task = (id: string, phase: string, owner = "", over: Partial<SwarmTask> = {}): SwarmTask => ({ id, title: `title ${id}`, phase, owner, adds: 0, dels: 0, files: 0, round: 0, ...over })
const counts = (over: Partial<SwarmStatus["counts"]> = {}) => ({ total: 0, queued: 0, coding: 0, review: 0, test: 0, merge: 0, integrated: 0, dropped: 0, ...over })
const swarm = (tasks: SwarmTask[], over: Partial<SwarmStatus> = {}): SwarmStatus => ({
  phase: "fan-out", counts: counts({ total: tasks.length }), tasks, task_count: tasks.length, merge_queue: [], queue_total: 0,
  integration: { branch: "ultra/3f2a/integration", head: "a81c0e2", ahead: 0 }, test_command: "cargo test", ...over,
})

test("the phase bar counts the pipeline stages over the whole plan", () => {
  expect(phaseBar(undefined)).toBe("plan ○ ── fan-out ○ ── review ○ ── test ○ ── integrate ○")
  expect(phaseBar(swarm([]))).toContain("plan ●")
  const bar = phaseBar(swarm([], { counts: counts({ total: 5, queued: 1, coding: 2, review: 1, integrated: 1 }) }))
  expect(bar).toBe("plan ✓ ── fan-out ● 4/5 ── review ◐ 1 ── test ○ ── integrate 1/5")
  expect(phaseBar(swarm([], { phase: "landed", counts: counts({ total: 2, integrated: 2 }) }))).toContain("integrate 2/2 ── landed ✓")
})

test("tiles: running first, then waiting, then task holders, then idle in roster order; the chief and clerk are not tiles", () => {
  const rows = [
    lane("chief", { role: "chief", phase: "running" }),
    lane("coder-a"), lane("coder-b", { phase: "running", task: "code: t2", steps: 14 }),
    lane("coder-c", { phase: "waiting", waiting: "live lanes 5/5" }),
    lane("coder-d"), lane("clerk", { role: "clerk" }),
  ]
  const s = swarm([task("t1", "review", "coder-d", { adds: 14, dels: 2, files: 2 })])
  const { tiles } = swarmTiles(rows, s)
  expect(tiles.map((t) => t.avatar)).toEqual(["coder-b", "coder-c", "coder-d", "coder-a"])
  expect(tiles[0]!.status).toBe("coding  step 14")
  expect(tiles[1]!.status).toBe("waiting: live lanes 5/5")
  expect(tiles[2]!.status).toBe("submitted → review")
  expect(tiles[2]!.stats).toBe("+14 −2  2 files")
  expect(tiles[2]!.task).toBe("t1 title t1")
  expect(tiles[3]!.status).toBe("idle")
})

test("at most twelve tiles whatever the number of lanes; the rest fold into one line", () => {
  const rows = Array.from({ length: 30 }, (_, i) => lane(`coder-${String(i).padStart(2, "0")}`, i < 4 ? { phase: "running", task: "code: x" } : {}))
  const { tiles, folded } = swarmTiles(rows, undefined, { idleMore: 5 })
  expect(tiles.length).toBe(TILE_LIMIT)
  expect(tiles.slice(0, 4).every((t) => t.spinning)).toBe(true)
  expect(folded).toEqual({ idle: 18 + 5, busy: 0 })
  expect(foldedLine(folded)).toBe("+23 idle lanes (/lane <name>)")
  // Busy lanes beyond the cap are counted as busy, not idle.
  const busy = Array.from({ length: 14 }, (_, i) => lane(`coder-${i}`, { phase: "running" }))
  expect(swarmTiles(busy, undefined).folded).toEqual({ idle: 0, busy: 2 })
  expect(foldedLine({ idle: 0, busy: 2 })).toBe("+2 more busy lanes (/lane <name>)")
  expect(foldedLine({ idle: 0, busy: 0 })).toBe("")
})

test("a lane at its own spend limit is tinted, and a user lane is marked", () => {
  const rows = [lane("coder-x", { spend_limit: "soft", spend_usd: 0.84 }), lane("coder-y", { spend_limit: "hard", phase: "running" })]
  const { tiles } = swarmTiles(rows, undefined, { lineup: [{ avatar: "coder-x", role: "coder", display: "coder-x", alias: "CX", origin: "user", order: 0, ink: "success" }] })
  const x = tiles.find((t) => t.avatar === "coder-x")!
  expect(x.tone).toBe("warn")
  expect(x.name).toBe("coder-x (yours)")
  expect(x.stats).toBe("$0.84")
  expect(tiles.find((t) => t.avatar === "coder-y")!.tone).toBe("error")
})

test("a tile is a box of exact width, four text rows plus the border", () => {
  const { tiles } = swarmTiles([lane("coder-alice", { alias: "AL", phase: "running", task: "code: t", steps: 3 })], swarm([task("t2", "coding", "coder-alice", { adds: 120, dels: 4, files: 5 })]))
  const rows = tileRows(tiles[0]!, 28, "⠋")
  expect(rows.length).toBe(5)
  for (const row of rows) expect([...row.text].length).toBe(28)
  expect(rows[0]!.text.startsWith("┌ AL coder-alice ")).toBe(true)
  expect(rows[1]!.text).toContain("⠋ coding  step 3")
  expect(rows[2]!.text).toContain("t2 title t2")
  expect(rows[3]!.text).toContain("+120 −4  5 files")
  expect(tilesPerRow(110)).toBe(4)
  expect(tilesPerRow(50)).toBe(1)
})

test("the collapsed summary is one line with what fits and a count of the rest", () => {
  const { tiles } = swarmTiles([
    lane("coder-al", { alias: "AL", phase: "running" }), lane("coder-bo", { alias: "BO" }), lane("coder-ch", { alias: "CH" }),
  ], swarm([task("t2", "coding", "coder-al", { adds: 120, dels: 4 }), task("t1", "review", "coder-bo")]))
  expect(summaryLine(tiles, 80, "⠋")).toBe("AL ⠋ t2 +120−4 │ BO ◐ t1 │ CH ○")
  expect(summaryLine(tiles, 30, "⠋")).toBe("AL ⠋ t2 +120−4 │ +2")
  expect(summaryLine(tiles, 80, "⠋", 7)).toBe("AL ⠋ t2 +120−4 │ BO ◐ t1 │ CH ○ │ +7")
})

test("the merge queue line lists the queue then what is in flight, eight at most, with the rest counted", () => {
  const tasks = [task("t1", "review", "bob"), task("t2", "coding", "alice"), task("t3", "queued"), task("t4", "merge_ready", "dana"), task("t5", "integrated")]
  const line = queueLine(swarm(tasks, { merge_queue: [{ task: "t4", owner: "dana", state: "ready" }], queue_total: 1, counts: counts({ total: 5, integrated: 1 }) }))
  expect(line).toBe("merge queue  t4 dana ✓ ready · t1 bob ◐ review · t2 alice ● coding · 1 merged   (+0 more)")
  expect(queueLine(undefined)).toBe("merge queue  —")
  expect(queueLine(swarm([]))).toBe("merge queue  empty")
  const many = Array.from({ length: 30 }, (_, i) => task(`t${i}`, "coding", `c${i}`))
  const long = queueLine(swarm(many))
  expect(long.endsWith("(+22 more)")).toBe(true)
  expect(long.split(" · ").length).toBe(8)
})

test("/queue and /plan rows", () => {
  const s = swarm([task("t1", "review", "bob", { adds: 3, dels: 1, files: 2 }), task("t2", "integrated")], { merge_queue: [{ task: "t1", owner: "bob", state: "ready" }], queue_total: 1, task_count: 70, counts: counts({ total: 70, integrated: 1 }) })
  expect(queueRows(s)).toEqual(["Merge queue (1)", "  1. t1  bob  ready to merge", "", "Integration  ultra/3f2a/integration @ a81c0e2  0 tasks integrated", "Test command  cargo test"])
  const plan = planRows(s)
  expect(plan[0]).toBe("70 tasks · 1 integrated · 0 dropped")
  expect(plan.some((r) => r.includes("t1") && r.includes("bob") && r.includes("+3 −1 2f") && r.includes("title t1"))).toBe(true)
  expect(plan[plan.length - 1]).toBe("… 68 more not shown")
  expect(planRows(undefined)).toEqual(["No plan yet. Ask the chief for one."])
})

test("the land prompt's copy, with No as the default and the default-branch warning only for the default branch", () => {
  const info: LandInfo = { target: "feat/login", target_is_default: false, new_branch: false, integration_branch: "ultra/3f2a/integration", tasks: 5, commits: 9, adds: 312, dels: 40, files: 14, tested_on: "a81c0e2d4", token: "t" }
  const card = landCard(info)
  expect(card.title).toBe("Land Ultracode's work onto feat/login?")
  expect(card.lines).toEqual(["5 tasks, 9 commits, +312 −40 in 14 files. Tests passed on a81c0e2.", "Your working tree must be clean; koma will fast-forward only."])
  expect(card.no).toBe("No, keep it on ultra/3f2a/integration")
  expect(card.yes).toBe("Yes, land it")
  expect(card.keys).toBe("Enter = No · y = Yes · Esc = No")
  const main = landCard({ ...info, target: "main", target_is_default: true })
  expect(main.lines[2]).toBe("⚠ This fast-forwards main, your default branch. Nothing is pushed.")
  expect(landCard({ ...info, tasks: 1, commits: 1, files: 1 }).lines[0]).toBe("1 task, 1 commit, +312 −40 in 1 file. Tests passed on a81c0e2.")
  expect(landCard({ ...info, new_branch: true }).lines[2]).toContain("does not exist yet")
})

const ask: TargetAsk = { reason: "", current: "feat/login", default_branch: "main", candidates: ["feat/login", "main", "release/2.4"], repo: true }

test("the ultracode target rows: current, default, the rest, then the new-branch row", () => {
  expect(targetRows(ask)).toEqual([
    { kind: "branch", name: "feat/login", note: "current branch" },
    { kind: "branch", name: "main", note: "default branch" },
    { kind: "branch", name: "release/2.4", note: "" },
    { kind: "new", name: "", note: "new branch from feat/login" },
  ])
})

test("the target confirm names what Yes does, and the default branch adds the warning and the confirm", () => {
  const rows = targetRows(ask)
  const cur = targetConfirm(rows[0]!, ask, "")
  expect(cur.title).toBe("Set the target branch to feat/login?")
  expect(cur.lines).toEqual(["Code work starts from feat/login and lands there after you confirm the land."])
  expect(cur.target).toEqual({ kind: "branch", name: "feat/login" })
  expect(cur.confirmDefault).toBe(false)
  const main = targetConfirm(rows[1]!, ask, "")
  expect(main.confirmDefault).toBe(true)
  expect(main.lines.slice(1)).toEqual(["⚠ main is your default branch. Landing will fast-forward main itself", "  (still only after a separate land confirm; nothing is pushed)."])
  const fresh = targetConfirm(rows[3]!, ask, " feat/new ")
  expect(fresh.target).toEqual({ kind: "new", name: "feat/new", from: "feat/login" })
  expect(fresh.confirmDefault).toBe(false)
})

test("a new branch name must be a usable name that does not exist", () => {
  expect(newBranchProblem("", ask)).toBe("Type a name for the new branch.")
  expect(newBranchProblem("has space", ask)).toBe("has space is not a valid branch name.")
  expect(newBranchProblem("a..b", ask)).not.toBe("")
  expect(newBranchProblem("main", ask)).toBe("main already exists.")
  expect(newBranchProblem("feat/ok", ask)).toBe("")
})

test("/lane finds a lane by id, alias, display name or the short name after its prefix", () => {
  const rows = [lane("coder-bob", { alias: "BO", display: "Bob" }), lane("coder-alice", { alias: "AL", display: "Alice" })]
  for (const word of ["coder-bob", "bo", "BOB", "bob", "@bob"]) expect(findLane(rows, word)).toBe("coder-bob")
  expect(findLane(rows, "nobody")).toBe("")
})
