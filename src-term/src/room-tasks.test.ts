import { expect, test } from "bun:test"
import type { LaneInfo, SpendInfo, SwarmStatus, SwarmTask, TaskDiff, TaskWhy } from "./room-link.ts"
import { noTasksText, repoColumn, scoutLines, taskCols, taskHeader, taskRow, diffLines, dropConfirm, dropGoalConfirm, goalLine, listItems, pageOf, READ_ROWS, retryable, retryConfirm, taskLine, taskMenu, whyLines } from "./room-tasks.ts"

const task = (id: string, phase: string, owner = "", over: Partial<SwarmTask> = {}): SwarmTask => ({ id, title: `title ${id}`, phase, owner, adds: 0, dels: 0, files: 0, round: 0, held: false, spend_usd: 0, dependents: [], has_commits: false, note: "", ...over })
const swarm = (tasks: SwarmTask[], over: Partial<SwarmStatus> = {}): SwarmStatus => ({
  phase: "fan-out", counts: { total: tasks.length, queued: 0, coding: 1, review: 0, test: 0, merge: 0, integrated: 0, dropped: 0 }, tasks, task_count: tasks.length, merge_queue: [], queue_total: 0,
  integration: { branch: "b", head: "h", ahead: 0 }, test_command: "", ...over,
})
const lane = (avatar: string, phase: string): LaneInfo => ({ avatar, display: avatar, alias: "", role: "coder", lane: "work", phase, task: "", started_ms: 0, last_event_ms: 0, steps: 0, last_tool: "", error: "" })
const spend = (usd: number): SpendInfo => ({ total: { usd, tokens: 0, unpriced_calls: 0 }, by_phase: {} })
const actions = (t: SwarmTask, lanes: LaneInfo[] = []) => taskMenu(t, lanes).map((r) => r.action)

test("the goal line is the phases and the spend in one row, and says when the goal is paused", () => {
  const s = swarm([task("t1", "coding", "coder-a")], { counts: { total: 5, queued: 2, coding: 1, review: 1, test: 0, merge: 0, integrated: 1, dropped: 0 } })
  expect(goalLine(s, spend(3.12))).toBe("Goal  plan ✓ · fan-out 3/5 · review 1 · test ○ · integrate 1/5 · $3.12")
  expect(goalLine({ ...s, goal_held: true }, null)).toContain(" · paused")
  expect(goalLine(undefined, null)).toBe("Goal  none yet · tell the chief what to build")
})

test("a task row names the id, title, coder, state, delta, files and cost in columns within its width", () => {
  const row = taskLine(task("t2", "coding", "coder-alice", { title: "token refresh", adds: 120, dels: 4, files: 5, spend_usd: 0.84 }), 100)
  expect(row.text).toMatch(/^● t2 +token refresh +alice +code +\+120 −4 +5f +\$0\.84$/)
  expect(row.tone).toBe("info")
  const held = taskLine(task("t3", "coding", "coder-bob", { held: true }), 100)
  expect(held.text.startsWith("‖ t3")).toBe(true)
  expect(held.text).toContain("held")
  expect(held.tone).toBe("warn")
  expect(taskLine(task("t1", "queued", "", { title: "x".repeat(200) }), 70).text.length).toBeLessThanOrEqual(70)
})

const two = (extra: Partial<SwarmStatus> = {}) => swarm([], { repos: [{ repo: "app", short: "app", branch: "", head: "", queue: 0, test_command: "" }, { repo: "rpx/kantara-player", short: "kantara-player", branch: "", head: "", queue: 0, test_command: "" }, { repo: "dsm5", short: "kantara-dsm5", branch: "", head: "", queue: 0, test_command: "" }], ...extra })

test("the table keeps one space between columns, so a long id and repo never glue together", () => {
  // The bug seen: `map-dsm5kantara-dsm5` and `map-player…tara-player`.
  const a = task("map-dsm5", "coding", "coder-alice", { title: "map the dsm5 service", repo: "dsm5", spend_usd: 1.5 })
  const b = task("map-player", "review", "coder-bob", { title: "map the player", repo: "rpx/kantara-player", adds: 12, dels: 3, files: 2 })
  const s = two({ tasks: [a, b] })
  const rows = [a, b].map((t) => ({ task: t, repo: repoColumn(t, s) }))
  const cols = taskCols(rows, true, 120)
  const lines = rows.map((r) => taskRow(r.task, cols, r.repo).text)
  expect(lines[0]).toMatch(/map-dsm5 +kantara-dsm5 /)
  expect(lines[1]).toMatch(/map-player +kantara-player /)
  expect(lines[0]).not.toContain("map-dsm5kantara")
  // Same columns on every row: the title starts at one place.
  expect(lines[0]!.indexOf("map the dsm5")).toBe(lines[1]!.indexOf("map the player"))
  expect(taskHeader(cols)).toMatch(/^ {2}task +repo +title +coder +state +\+\/- +files +cost$/)
  expect(taskHeader(cols).indexOf("title")).toBe(lines[0]!.indexOf("map the dsm5"))
})

test("each column is cut on its own with an ellipsis, and the title gets the slack", () => {
  const long = task("a-very-long-task-id-here", "coding", "coder-alexandrina", { title: "t".repeat(90), repo: "dsm5", adds: 123456, dels: 654321, files: 12345, spend_usd: 123.456 })
  const cols = taskCols([{ task: long, repo: "a-repo-with-a-long-name" }], true, 100)
  const text = taskRow(long, cols, "a-repo-with-a-long-name").text
  expect(text.length).toBeLessThanOrEqual(100)
  expect(text).toContain("a-very-long… ")
  expect(text).toContain("a-repo-with-a… ")
  expect(text).toContain("alexandr… ")
  // The title is what is left after the others.
  expect(cols.title).toBeGreaterThan(cols.coder)
  const narrow = taskCols([{ task: long, repo: "a-repo" }], true, 60)
  expect(taskRow(long, narrow, "a-repo").text.length).toBeLessThanOrEqual(60)
  expect(narrow.title).toBeGreaterThanOrEqual(8)
})

test("the repo column is there only with several repos, and the per-task cost is shown", () => {
  const t = task("t2", "coding", "coder-alice", { title: "token refresh", spend_usd: 0.84 })
  const withCost = taskLine(t, 100).text
  expect(withCost).toContain("$0.84")
  expect(taskCols([{ task: t }], false, 100).repo).toBe(0)
  expect(taskHeader(taskCols([{ task: t }], false, 100))).not.toContain("repo")
  // A finished goal still shows what each task cost (the daemon fills spend_usd).
  expect(taskLine(task("t3", "integrated", "coder-bob", { spend_usd: 2.5 }), 100).text).toContain("$2.50")
})

test("the scouting section lists avatar, summary and state, newest first, with a cap", () => {
  const lineup = [{ avatar: "coder-alice", role: "coder", display: "Alice", alias: "AL", origin: "preset", order: 1, ink: "success" }]
  const s = swarm([], { scouts: [
    { avatar: "coder-alice", summary: "map the player service", status: "running" },
    { avatar: "coder-bob", summary: "read the gateway", status: "done" },
    { avatar: "coder-eve", summary: "try the old api", status: "failed" },
  ] })
  const out = scoutLines(s, lineup, 80)!
  expect(out.title).toBe("Scouting · 1 running")
  expect(out.rows.map((r) => r.text)).toEqual([
    "◐ Alice · map the player service · scouting",
    "✓ Bob   · read the gateway · done",
    "✕ Eve   · try the old api · failed",
  ])
  expect(out.rows.map((r) => r.tone)).toEqual(["info", "success", "error"])
  expect(scoutLines(swarm([]), lineup, 80)).toBeNull()
  const many = swarm([], { scouts: Array.from({ length: 8 }, (_, i) => ({ avatar: `coder-a${i}`, summary: `run ${i}`, status: "done" as const })) })
  expect(scoutLines(many, undefined, 80)!.rows.at(-1)!.text).toBe("  +3 more")
  // Narrow: the summary is cut, the state stays.
  expect(scoutLines(s, lineup, 40)!.rows[0]!.text.length).toBeLessThanOrEqual(46)
})

test("while scouts run the list does not say there is nothing going on", () => {
  expect(noTasksText(swarm([]))).toBe("No tasks yet. Tell the chief a goal and it will plan them.")
  expect(noTasksText(undefined)).toBe("No tasks yet. Tell the chief a goal and it will plan them.")
  const running = swarm([], { scouts: [{ avatar: "a", summary: "x", status: "running" }, { avatar: "b", summary: "y", status: "running" }] })
  expect(noTasksText(running)).toBe("2 coders are scouting. The tasks show up here once the chief plans them.")
  expect(noTasksText(swarm([], { scouts: [{ avatar: "a", summary: "x", status: "running" }] }))).toContain("A coder is scouting")
  expect(noTasksText(swarm([], { scouts: [{ avatar: "a", summary: "x", status: "done" }] }))).toBe("Scouting is done. Tell the chief a goal and it will plan the tasks.")
})

test("the list is every task, then pause or resume everything, drop the goal, and land onto the target", () => {
  const items = listItems(swarm([task("t1", "coding"), task("t2", "queued")]), "feat/login")
  expect(items.map((i) => (i.kind === "task" ? i.task.id : i.label))).toEqual(["t1", "t2", "Pause everything", "Drop the goal", "Land onto feat/login"])
  expect(listItems(swarm([], { goal_held: true }), "").map((i) => (i.kind === "goal" ? [i.action, i.label] : "task"))).toEqual([["resume", "Resume everything"], ["drop", "Drop the goal"], ["land", "Land the work"]])
  expect(listItems(undefined, "main").filter((i) => i.kind === "task")).toHaveLength(0)
  // No goal: nothing to pause, drop or land.
  expect(listItems(undefined, "")).toEqual([])
})

test("the Land row is hidden when the daemon says nothing is landable", () => {
  const labels = (landable: boolean | undefined) => listItems(swarm([task("t1", "integrated")], { landable }), "feat/login").map((i) => (i.kind === "task" ? i.task.id : i.label))
  expect(labels(true)).toContain("Land onto feat/login")
  expect(labels(false)).toEqual(["t1", "Pause everything", "Drop the goal"])
  // An older daemon does not say: the row stays.
  expect(labels(undefined)).toContain("Land onto feat/login")
})

test("the menu is filtered by the task's state", () => {
  // Waiting: nothing to diff yet.
  expect(actions(task("t1", "queued"))).toEqual(["why", "hold", "drop"])
  // Coding with commits: everything but retry.
  expect(actions(task("t1", "coding", "a", { has_commits: true, files: 2 }))).toEqual(["diff", "why", "hold", "drop"])
  // Held: resume instead of pause.
  expect(actions(task("t1", "coding", "a", { held: true, files: 1 }))).toEqual(["diff", "why", "resume", "drop"])
  // Blocked and conflicting tasks may be retried.
  expect(actions(task("t1", "blocked", "a", { note: "x" }))).toEqual(["why", "hold", "retry", "drop"])
  expect(actions(task("t1", "conflict", "a", { files: 3 }))).toEqual(["diff", "why", "hold", "retry", "drop"])
  // A task being tested or merged cannot be dropped.
  expect(actions(task("t1", "testing", "a", { files: 3 }))).toEqual(["diff", "why", "hold"])
  expect(actions(task("t1", "merging", "a", { files: 3 }))).toEqual(["diff", "why", "hold"])
  // Settled tasks only explain themselves.
  expect(actions(task("t1", "integrated", "a", { files: 3 }))).toEqual(["diff", "why"])
  expect(actions(task("t1", "dropped"))).toEqual(["why"])
})

test("only a blocked or conflicting task may be retried, as the engine accepts only those", () => {
  const t = task("t1", "coding", "coder-bob", { files: 1 })
  expect(retryable(t, [lane("coder-bob", "failed")])).toBe(false)
  expect(actions(t, [lane("coder-bob", "failed")])).not.toContain("retry")
  expect(retryable(task("t1", "blocked", "coder-bob"), [])).toBe(true)
  expect(retryable(task("t1", "conflict", "coder-bob"), [])).toBe(true)
  expect(retryable(task("t1", "integrated", "coder-bob"), [lane("coder-bob", "failed")])).toBe(false)
})

test("the drop confirm names the cost, the work thrown away and the tasks that wait on it; No is the default", () => {
  const c = dropConfirm(task("t2", "coding", "coder-alice", { title: "token refresh", spend_usd: 0.84, adds: 12, dels: 1, files: 2, dependents: ["t5", "t6"] }))
  expect(c.title).toBe("Drop t2 token refresh?")
  expect(c.lines).toEqual([
    "$0.84 spent so far; its work (+12 −1 in 2 files) is thrown away.",
    "2 tasks wait on it and will be blocked: t5, t6.",
    "The chief is told not to add it back.",
  ])
  expect(c.no).toBe("No, keep it")
  expect(c.yes).toBe("Yes, drop t2")
  expect(dropConfirm(task("t3", "queued")).lines.slice(0, 2)).toEqual(["$0.00 spent so far.", "Nothing waits on it."])
  expect(dropConfirm(task("t3", "queued", "", { dependents: ["t4"] })).lines[1]).toBe("1 task waits on it and will be blocked: t4.")
})

test("the goal drop confirm says what stops, what it cost and that integrated work stays", () => {
  const s = swarm([task("t1", "integrated", "a"), task("t2", "coding", "b", { has_commits: true }), task("t3", "queued"), task("t4", "dropped")])
  const c = dropGoalConfirm(s, spend(3.12))
  expect(c.title).toBe("Drop the whole goal?")
  expect(c.lines).toEqual(["2 tasks stop and their branches are removed (1 task with commits).", "$3.12 spent so far. 1 integrated task stay, so /land still works."])
  expect(c.no).toBe("No, keep going")
  expect(dropGoalConfirm(swarm([task("t3", "queued")]), null).lines[1]).toBe("Nothing is integrated yet.")
})

test("the retry confirm says the branch is thrown away only when there is one, and shows the note", () => {
  const c = retryConfirm(task("t1", "conflict", "a", { has_commits: true, adds: 40, dels: 3, files: 4, spend_usd: 0.5 }), "handle the empty email")
  expect(c.lines[0]).toBe("Its branch is thrown away (+40 −3 in 4 files); the next coder starts from the base.")
  expect(c.lines[2]).toBe("Your note: handle the empty email")
  expect(c.yes).toBe("Yes, retry t1")
  expect(retryConfirm(task("t1", "blocked"), "n").lines[0]).toBe("It goes back to the queue.")
})

const diff = (over: Partial<TaskDiff> = {}): TaskDiff => ({
  task: "t2", ok: true, error: "", round: 1, rounds: 2, phase: "review", owner: "coder-alice", branch: "ultra/ab/t2", base: "b", head: "1234567890ab", adds: 2, dels: 1, files: 1, changed: ["src/a.ts"], outside: [],
  diff: "diff --git a/src/a.ts b/src/a.ts\n--- a/src/a.ts\n+++ b/src/a.ts\n@@ -1,2 +1,3 @@\n keep\n-old\n+new\n+more", truncated: false, ...over,
})

test("the diff read has a header, then the diff with its added and removed lines told apart", () => {
  const rows = diffLines(diff({ outside: ["README.md"] }))
  expect(rows[0]!.text).toBe("t2 · coder-alice · ultra/ab/t2 @ 1234567 · round 2/2")
  expect(rows[1]!.text).toBe("+2 −1 in 1 file: src/a.ts")
  expect(rows[2]).toEqual({ text: "⚠ outside the task's paths: README.md", tone: "warn" })
  const tones = Object.fromEntries(rows.map((r) => [r.text, r.tone]))
  expect(tones["+new"]).toBe("success")
  expect(tones["-old"]).toBe("error")
  expect(tones["@@ -1,2 +1,3 @@"]).toBe("info")
  expect(tones["+++ b/src/a.ts"]).toBe("dim")
  expect(tones[" keep"]).toBe("fg")
  expect(diffLines(diff({ ok: false, error: "no commit yet" }))).toEqual([{ text: "no commit yet", tone: "warn" }])
})

test("a huge diff is cut to a bounded number of rows and says so", () => {
  const rows = diffLines(diff({ diff: Array.from({ length: READ_ROWS + 500 }, (_, i) => `+line ${i}`).join("\n") }))
  expect(rows.length).toBeLessThanOrEqual(READ_ROWS + 5)
  expect(rows[rows.length - 1]!.text).toContain("the diff is cut here")
  expect(diffLines(diff({ truncated: true })).at(-1)!.text).toContain("the diff is cut here")
})

test("the why read is a timeline of reviews, tests and conflicts with the must-fix list and a failing excerpt", () => {
  const why: TaskWhy = {
    task: "t1", ok: true, error: "", title: "login form", phase: "rework", held: true, review_round: 2, conflict_round: 1,
    events: [
      { kind: "review", round: 1, who: "code-reviewer", verdict: "rejected", text: "missing error path", must_fix: ["handle empty email"], excerpt: "" },
      { kind: "test", round: 1, who: "daemon", verdict: "passed", text: "48 pass", must_fix: [], excerpt: "" },
      { kind: "test", round: 2, who: "daemon", verdict: "failed", text: "", must_fix: [], excerpt: "FAIL login.test\nexpected 1" },
    ],
  }
  const rows = whyLines(why)
  expect(rows[0]!.text).toBe("t1 login form · rework · paused by you")
  expect(rows[1]!.text).toBe("review round 2 · conflict round 1")
  const text = rows.map((r) => r.text)
  expect(text).toContain("r1 review · code-reviewer · rejected")
  expect(text).toContain("  missing error path")
  expect(text).toContain("  • handle empty email")
  expect(text).toContain("  │ FAIL login.test")
  const tone = (t: string) => rows.find((r) => r.text === t)!.tone
  expect(tone("r1 review · code-reviewer · rejected")).toBe("error")
  expect(tone("r1 test · daemon · passed")).toBe("success")
  expect(tone("r2 test · daemon · failed")).toBe("error")
  expect(whyLines({ ...why, ok: false, error: "unknown task" })).toEqual([{ text: "unknown task", tone: "warn" }])
  expect(whyLines({ ...why, events: [], held: false, review_round: 0, conflict_round: 0 }).at(-1)!.text).toBe("Nothing has happened to it yet.")
})

test("a page is a clamped window of a read", () => {
  const rows = Array.from({ length: 10 }, (_, i) => i)
  expect(pageOf(rows, 0, 4)).toEqual({ start: 0, rows: [0, 1, 2, 3] })
  expect(pageOf(rows, 99, 4)).toEqual({ start: 6, rows: [6, 7, 8, 9] })
  expect(pageOf(rows, -5, 4).start).toBe(0)
  expect(pageOf([1, 2], 3, 5)).toEqual({ start: 0, rows: [1, 2] })
})

test("repo_column_only_with_several_repos", () => {
  const t = task("t2", "coding", "coder-alice", { title: "token refresh", repo: "rpx/kantara-player" })
  const one = swarm([t])
  const several = two()
  expect(repoColumn(t, one)).toBeUndefined()
  expect(repoColumn(t, undefined)).toBeUndefined()
  const col = repoColumn(t, several)
  expect(col).toBe("kantara-player")
  const plain = taskLine(t, 100).text
  const withRepo = taskLine(t, 100, col).text
  expect(plain).not.toContain("player")
  expect(withRepo).toMatch(/t2 +kantara-player token refresh/)
  // Single repo: the same task with or without the dot repo reads the same.
  expect(taskLine(task("t2", "coding", "coder-alice", { title: "token refresh" }), 100).text).toBe(taskLine(task("t2", "coding", "coder-alice", { title: "token refresh", repo: "." }), 100).text)
})
