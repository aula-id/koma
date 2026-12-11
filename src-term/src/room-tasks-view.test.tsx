import { expect, test } from "bun:test"
import { testRender } from "@opentui/react/test-utils"
import { act, useState } from "react"
import { RoomView } from "./room.tsx"
import { say } from "./room-turns.ts"
import type { ChecklistSlot, HelloInfo, LandDryRun, LaneInfo, SwarmStatus, SwarmTask, TaskAction, TaskDiff, TaskWhy } from "./room-link.ts"
import type { TasksData, TasksIo } from "./room-tasks.tsx"
import { themeFor } from "./theme.ts"
import { settledFrame } from "../test-preload.ts"

const theme = themeFor("dark")
const hello: HelloInfo = {
  preset: "ultracode", layout: "swarm", lineup_total: 2,
  commands: ["model", "minion", "clear", "status", "budget", "target", "checklist", "lane", "tasks", "land", "leave"],
  lineup: [
    { avatar: "chief", role: "chief", display: "Chief", alias: "CF", origin: "preset", order: 0, ink: "accent" },
    { avatar: "coder-alice", role: "coder", display: "coder-alice", alias: "AL", origin: "preset", order: 1, ink: "success" },
  ],
}
const target: ChecklistSlot[] = [{ slot: "target_branch", hard: true, value: { kind: "branch", name: "feat/login" }, set_by: "user" }]
const task = (id: string, title: string, phase: string, owner: string, over: Partial<SwarmTask> = {}): SwarmTask => ({ id, title, phase, owner, adds: 0, dels: 0, files: 0, round: 0, held: false, spend_usd: 0, dependents: [], has_commits: false, note: "", ...over })
const swarm: SwarmStatus = {
  phase: "fan-out", counts: { total: 4, queued: 1, coding: 1, review: 0, test: 0, merge: 0, integrated: 0, dropped: 0 },
  tasks: [
    task("t1", "login form", "blocked", "coder-bob", { note: "tests keep failing", has_commits: true, adds: 40, dels: 3, files: 4, spend_usd: 0.31 }),
    task("t2", "token refresh", "coding", "coder-alice", { adds: 120, dels: 4, files: 5, spend_usd: 0.84, has_commits: true, dependents: ["t3", "t4"] }),
    task("t3", "logout", "queued", ""),
    task("t4", "remember email", "queued", ""),
  ],
  task_count: 4, merge_queue: [], queue_total: 0, integration: { branch: "ultra/3f2a/integration", head: "a81c0e2", ahead: 0 }, test_command: "cargo test",
}
const table: LaneInfo[] = [{ avatar: "chief", display: "Chief", alias: "CF", role: "chief", lane: "chat", phase: "idle", task: "", started_ms: 0, last_event_ms: 0, steps: 0, last_tool: "", error: "" }]
const panes: any = { lanes: "", swim: "", shelf: "", map: "", table, events: [], nowMs: 0 }
const counts = { open: 0, verified: 0, returned: 0, reports: 0 }

const diff: TaskDiff = {
  task: "t2", ok: true, error: "", round: 0, rounds: 1, phase: "coding", owner: "coder-alice", branch: "ultra/ab/t2", base: "b", head: "1234567890ab", adds: 2, dels: 1, files: 1, changed: ["src/auth.ts"], outside: [],
  diff: "@@ -1 +1,2 @@\n-old line\n+new line\n+another line", truncated: false,
}
const why: TaskWhy = { task: "t1", ok: true, error: "", title: "login form", phase: "blocked", held: false, review_round: 2, conflict_round: 0, events: [{ kind: "review", round: 2, who: "code-reviewer", verdict: "rejected", text: "missing error path", must_fix: ["handle empty email"], excerpt: "" }] }
const dry: LandDryRun = {
  would_land: true, refusal: "", target: "feat/login", target_tip: "9f8e7d6c5b4a", integration_branch: "ultra/3f2a/integration", integration_head: "a81c0e2d4f3b", ff_possible: true, new_branch: false,
  tasks: 2, commits: 3, adds: 50, dels: 4, files: 6, tests_fresh: false, tests_note: "tests ran on an older head", tree_clean: true, unfinished: ["t2"], default_branch: false, landed: false, token: "tok1",
}

type Call = [string, ...unknown[]]
function recorder(calls: Call[]): TasksIo {
  const rec = (name: string) => (...args: unknown[]) => { calls.push([name, ...args]) }
  return {
    onDiff: rec("diff"), onWhy: rec("why"), onHold: rec("hold"), onResume: rec("resume"), onHoldGoal: rec("hold_goal"), onResumeGoal: rec("resume_goal"), onDropTask: rec("drop"),
    onDropGoal: rec("drop_goal"), onRetry: rec("retry"), onLandDry: rec("land_dry"), onLandAnswer: rec("land_answer"), onDropRead: rec("drop_read"), onClear: rec("clear"),
  }
}
const none: TasksData = { diff: null, why: null, result: null, dry: null }

function Harness({ initial, over }: { initial: string; over: Record<string, unknown> }) {
  const [draft, setDraft] = useState(initial)
  return <RoomView theme={theme} lines={[say("you", "build login")]} panes={panes} counts={counts} phase="connected" draft={draft} onDraft={setDraft} onSend={() => {}} hello={hello} checklist={target} ultra swarm={swarm} {...over} />
}

async function open(initial: string, data: Partial<TasksData> = {}, calls: Call[] = [], size = { width: 120, height: 40 }, extra: Record<string, unknown> = {}) {
  let view!: Awaited<ReturnType<typeof testRender>>
  const tasks = { data: { ...none, ...data }, io: recorder(calls) }
  await act(async () => { view = await testRender(<Harness initial={initial} over={{ tasks, ...extra }} />, size) })
  const settle = async () => { await act(async () => { await new Promise((r) => setTimeout(r, 60)); await view.renderOnce(); await new Promise((r) => setTimeout(r, 30)); await view.renderOnce() }) }
  await settle()
  const shows = async (text: string) => {
    const end = Date.now() + 3000
    while (!(await settledFrame(view)).includes(text) && Date.now() < end) await settle()
    return await settledFrame(view)
  }
  const press = async (fn: () => unknown) => { await act(async () => { await fn() }); await settle() }
  const enter = () => press(() => view.mockInput.pressEnter())
  const down = (n = 1) => (async () => { for (let i = 0; i < n; i++) await press(() => view.mockInput.pressArrow("down")) })()
  const key = (k: string) => press(() => view.mockInput.pressKeys([k]))
  const esc = () => press(() => view.mockInput.pressEscape())
  return { view, settle, shows, press, enter, down, key, esc, frame: () => view.captureCharFrame(), settled: () => settledFrame(view), close: () => act(async () => { await view.dispose() }) }
}

/** `/tasks` typed and entered. */
async function dashboard(data: Partial<TasksData> = {}, calls: Call[] = [], size?: { width: number; height: number }) {
  const r = await open("/tasks", data, calls, size)
  await r.enter()
  await r.shows("ultra · ultracode · tasks")
  return r
}

test("/tasks lists the goal line, one row per task, then the goal rows", async () => {
  const r = await dashboard()
  const text = r.frame()
  await r.close()
  expect(text).toContain("ultra · ultracode · tasks")
  expect(text).toContain("Goal  plan ✓ · fan-out 3/4")
  expect(text).toMatch(/✕ t1 +login form +bob +blocked/)
  expect(text).toMatch(/● t2 +token refresh +alice +code +\+120 −4 +5f +\$0\.84/)
  expect(text).toMatch(/◷ t3 +logout/)
  expect(text).toContain("Pause everything")
  expect(text).toContain("Drop the goal")
  expect(text).toContain("Land onto feat/login")
  expect(text).toContain("↑↓ choose · Enter open · Esc back")
  // The list replaces the room.
  expect(text).not.toContain("Ask the chief")
})

test("Esc leaves the dashboard, drops what it read and shows the room again", async () => {
  const calls: Call[] = []
  const r = await dashboard({}, calls)
  await r.esc()
  const text = await r.shows("latest changes")
  await r.close()
  expect(calls).toEqual([["clear"]])
  expect(text).toContain("Ask the chief")
})

test("Enter on a task opens a menu filtered by its state", async () => {
  // t1 is blocked with commits: diff, why, pause, retry, drop.
  let r = await dashboard()
  await r.enter()
  let text = await r.shows("See the diff")
  await r.close()
  expect(text).toContain("t1 login form")
  expect(text).toContain("tests keep failing")
  for (const row of ["See the diff", "Why is it here", "Pause this task", "Retry with a note…", "Drop this task"]) expect(text).toContain(row)
  // t2 is coding: no retry.
  r = await dashboard()
  await r.down()
  await r.enter()
  text = await r.shows("Pause this task")
  await r.close()
  expect(text).toContain("See the diff")
  expect(text).not.toContain("Retry with a note")
  // t3 has no work yet: no diff.
  r = await dashboard()
  await r.down(2)
  await r.enter()
  text = await r.shows("Pause this task")
  await r.close()
  expect(text).not.toContain("See the diff")
  expect(text).toContain("Drop this task")
})

test("see the diff asks the daemon, shows the diff full screen, and Esc drops it", async () => {
  const calls: Call[] = []
  const r = await dashboard({ diff }, calls)
  await r.down()
  await r.enter()
  await r.shows("See the diff")
  await r.enter()
  const text = await r.shows("+new line")
  expect(calls).toEqual([["diff", "t2"]])
  expect(text).toContain("t2 · coder-alice · ultra/ab/t2 @ 1234567")
  expect(text).toContain("+2 −1 in 1 file: src/auth.ts")
  expect(text).toContain("-old line")
  expect(text).toContain("t2 diff")
  await r.esc()
  await r.shows("↑↓ choose · Enter open")
  await r.close()
  expect(calls).toEqual([["diff", "t2"], ["drop_read"]])
})

test("the diff waits for its own task's answer", async () => {
  const r = await dashboard({ diff: { ...diff, task: "t9" } })
  await r.down()
  await r.enter()
  await r.enter()
  const text = await r.shows("Reading the diff…")
  await r.close()
  expect(text).not.toContain("+new line")
})

test("why shows the timeline of reviews, tests and conflicts", async () => {
  const calls: Call[] = []
  const r = await dashboard({ why }, calls)
  await r.enter()
  await r.down()
  await r.enter()
  const text = await r.shows("missing error path")
  await r.close()
  expect(calls).toEqual([["why", "t1"]])
  expect(text).toContain("t1 login form · blocked")
  expect(text).toContain("r2 review · code-reviewer · rejected")
  expect(text).toContain("• handle empty email")
})

test("pause this task asks at once, with no confirm, and comes back to the list", async () => {
  const calls: Call[] = []
  const r = await dashboard({}, calls)
  await r.down()
  await r.enter()
  await r.down()
  await r.shows("Pause this task")
  await r.down()
  await r.enter()
  await r.shows("Goal  plan")
  await r.close()
  expect(calls).toEqual([["hold", "t2"]])
})

test("drop this task opens a default-No confirm with the cost and the dependents; Enter, Esc and n drop nothing, y drops", async () => {
  for (const answer of ["enter", "esc", "n", "y"]) {
    const calls: Call[] = []
    const r = await dashboard({}, calls)
    await r.down()
    await r.enter()
    await r.shows("Drop this task")
    await r.down(3)
    await r.enter()
    const text = await r.shows("Drop t2 token refresh?")
    expect(text).toContain("$0.84 spent so far; its work (+120 −4 in 5 files) is thrown away.")
    expect(text).toContain("2 tasks wait on it and will be blocked: t3, t4.")
    expect(text).toContain("▸ [ No, keep it ]")
    expect(text).toContain("[ Yes, drop t2 ]")
    expect(text).toContain("Enter = No · y = Yes · Esc = No")
    if (answer === "enter") await r.enter()
    else if (answer === "esc") await r.esc()
    else await r.key(answer)
    await r.shows("Goal  plan")
    await r.close()
    expect(calls).toEqual(answer === "y" ? [["drop", "t2"]] : [])
  }
})

test("retry asks for a note, then confirms the thrown-away branch, then sends both", async () => {
  const calls: Call[] = []
  const r = await dashboard({}, calls)
  await r.enter()
  await r.shows("Retry with a note…")
  await r.down(3)
  await r.enter()
  await r.shows("Tell the next coder what to do differently on t1")
  await r.press(() => r.view.mockInput.typeText("handle the empty email"))
  await r.enter()
  const text = await r.shows("Retry t1 login form?")
  expect(text).toContain("Its branch is thrown away (+40 −3 in 4 files); the next coder starts from the base.")
  expect(text).toContain("Your note: handle the empty email")
  expect(text).toContain("▸ [ No, leave it ]")
  expect(calls).toEqual([])
  await r.key("y")
  await r.shows("Goal  plan")
  await r.close()
  expect(calls).toEqual([["retry", "t1", "handle the empty email"]])
})

test("pause everything is one pick; drop the goal confirms with its cost and what stays", async () => {
  const calls: Call[] = []
  const r = await dashboard({}, calls)
  await r.down(4)
  await r.enter()
  expect(calls).toEqual([["hold_goal"]])
  await r.down()
  await r.enter()
  const text = await r.shows("Drop the whole goal?")
  expect(text).toContain("4 tasks stop and their branches are removed (2 tasks with commits).")
  expect(text).toContain("Nothing is integrated yet.")
  expect(text).toContain("▸ [ No, keep going ]")
  await r.enter()
  await r.shows("Goal  plan")
  expect(calls).toEqual([["hold_goal"]])
  // The list kept its place on "Drop the goal".
  await r.enter()
  await r.shows("Drop the whole goal?")
  await r.key("y")
  await r.close()
  expect(calls).toEqual([["hold_goal"], ["drop_goal"]])
})

test("a paused goal offers resume, and resume is one pick", async () => {
  const calls: Call[] = []
  const r = await open("/tasks", {}, calls, undefined, { swarm: { ...swarm, goal_held: true } })
  await r.enter()
  const text = await r.shows("Resume everything")
  expect(text).toContain("· paused")
  await r.down(4)
  await r.enter()
  await r.close()
  expect(calls).toEqual([["resume_goal"]])
})

test("land in the list asks for the dry run and shows its report above the default-No confirm", async () => {
  const calls: Call[] = []
  const r = await dashboard({ dry }, calls)
  await r.down(6)
  await r.enter()
  const text = await r.shows("Land the work onto feat/login?")
  expect(calls).toEqual([["land_dry"]])
  expect(text).toContain("Moves    2 tasks, 3 commits, +50 −4 in 6 files")
  expect(text).toContain("Tests    not fresh: tests ran on an older head")
  expect(text).toContain("Unfinished  t2 will not be part of this land")
  expect(text).toContain("▸ [ No, keep it on ultra/3f2a/integration ]")
  await r.key("y")
  await r.shows("Goal  plan")
  await r.close()
  expect(calls).toEqual([["land_dry"], ["land_answer", true]])
})

test("land says it is checking until the dry run arrives, and Esc says no", async () => {
  const calls: Call[] = []
  const r = await dashboard({}, calls)
  await r.down(6)
  await r.enter()
  const text = await r.shows("Checking what would land…")
  await r.esc()
  await r.shows("Goal  plan")
  await r.close()
  expect(text).toContain("Checking what would land…")
  expect(calls).toEqual([["land_dry"], ["land_answer", false]])
})

test("a land offer shows as a banner in /tasks, and l opens the review with the chief's summary", async () => {
  const calls: Call[] = []
  const offer = { summary: "All three tasks are merged and the tests pass" }
  const r = await dashboard({ offer, dry }, calls)
  const listed = r.frame()
  expect(listed).toContain("[l] review · The chief offers to land this goal: All three tasks are merged and the tests pass")
  expect(listed).toContain("l review the land offer")
  await r.key("l")
  const text = await r.shows("Land the work onto feat/login?")
  expect(calls).toEqual([["land_dry"]])
  expect(text).toContain("All three tasks are merged")
  await r.key("y")
  await r.shows("Goal  plan")
  await r.close()
  expect(calls).toEqual([["land_dry"], ["land_answer", true]])
})

test("no banner and no l key without an offer", async () => {
  const calls: Call[] = []
  const r = await dashboard({}, calls)
  await r.key("l")
  const text = r.frame()
  await r.close()
  expect(text).not.toContain("offers to land")
  expect(calls).toEqual([])
})

test("an offer taken back while its review is open returns to the list", async () => {
  let setOffer!: (offer: { summary: string } | null) => void
  const calls: Call[] = []
  const io = recorder(calls)
  function Live() {
    const [offer, set] = useState<{ summary: string } | null>({ summary: "ready to land" })
    setOffer = set
    return <Harness initial="/tasks" over={{ tasks: { data: { ...none, offer }, io } }} />
  }
  let view!: Awaited<ReturnType<typeof testRender>>
  await act(async () => { view = await testRender(<Live />, { width: 120, height: 40 }) })
  const settle = async () => { await act(async () => { await new Promise((r) => setTimeout(r, 60)); await view.renderOnce(); await new Promise((r) => setTimeout(r, 30)); await view.renderOnce() }) }
  const until = async (text: string) => {
    const end = Date.now() + 3000
    while (!view.captureCharFrame().includes(text) && Date.now() < end) await settle()
    return view.captureCharFrame()
  }
  await settle()
  await act(async () => { await view.mockInput.pressEnter() })
  await until("The chief offers to land")
  await act(async () => { await view.mockInput.pressKeys(["l"]) })
  expect(await until("Checking what would land…")).toContain("Checking what would land…")
  await act(async () => { setOffer(null) })
  const text = await until("Goal  plan")
  await act(async () => { await view.dispose() })
  expect(text).toContain("Goal  plan")
  expect(text).not.toContain("offers to land")
})

test("the result of an action is shown under the list", async () => {
  const result: TaskAction = { action: "drop", task: "t2", ok: true, message: "Dropped t2. t3 and t4 are blocked.", dependents: ["t3", "t4"], dropped: [], commits_lost: false, adds: 0, dels: 0 }
  const r = await dashboard({ result })
  const text = r.frame()
  await r.close()
  expect(text).toContain("Dropped t2. t3 and t4 are blocked.")
})

test("a task that leaves the plan while its menu is open sends you back to the list", async () => {
  let view!: Awaited<ReturnType<typeof testRender>>
  const calls: Call[] = []
  function Swap() {
    const [gone, setGone] = useState(false)
    return <Harness initial="/tasks" over={{ swarm: gone ? { ...swarm, tasks: swarm.tasks.slice(1) } : swarm, tasks: { data: none, io: recorder(calls) }, onSend: () => setGone(true) }} />
  }
  await act(async () => { view = await testRender(<Swap />, { width: 120, height: 40 }) })
  const wait = async (ms = 120) => { await act(async () => { await new Promise((r) => setTimeout(r, ms)); await view.renderOnce() }) }
  await wait()
  await act(async () => { await view.mockInput.pressEnter() })
  await wait()
  await act(async () => { await view.mockInput.pressEnter() })
  await wait()
  expect(view.captureCharFrame()).toContain("Why is it here")
  await act(async () => { await view.dispose() })
})

test("casual has no /tasks", async () => {
  const casualHello: HelloInfo = { ...hello, preset: "casual", layout: "chat", commands: ["model", "target", "checklist", "leave"] }
  const r = await open("/tasks", {}, [], undefined, { hello: casualHello })
  await r.enter()
  const text = await r.shows("no command /tasks")
  await r.close()
  expect(text).toContain("no command /tasks")
  expect(text).not.toContain("ultra · ultracode · tasks")
})

test("a confirm over /tasks keeps the page on screen with the confirm at the bottom, and the page ignores keys", async () => {
  const calls: Call[] = []
  const spec = { title: "Drop everything?", lines: [{ text: "This cannot be undone." }], yes: "Yes", no: "No" } as any
  let show!: (on: boolean) => void
  function Late() {
    const [on, setOn] = useState(false)
    show = setOn
    return <Harness initial="/tasks" over={{ tasks: { data: none, io: recorder(calls) }, overlay: on ? { spec, onAnswer: () => {} } : null }} />
  }
  let view!: Awaited<ReturnType<typeof testRender>>
  await act(async () => { view = await testRender(<Late />, { width: 120, height: 40 }) })
  const settle = async () => { await act(async () => { await new Promise((r) => setTimeout(r, 60)); await view.renderOnce(); await new Promise((r) => setTimeout(r, 30)); await view.renderOnce() }) }
  await settle()
  await act(async () => { await view.mockInput.pressEnter() })
  await settle()
  await act(async () => { show(true) })
  await settle()
  const text = view.captureCharFrame()
  const rows = text.split("\n")
  expect(text).toContain("login form")
  expect(text).toContain("Pause everything")
  expect(rows.findIndex((row) => row.includes("Drop everything?"))).toBeGreaterThan(rows.findIndex((row) => row.includes("login form")))
  // Esc belongs to the confirm: the page behind does not go back (no clear).
  await act(async () => { await view.mockInput.pressEscape() })
  await settle()
  await act(async () => { await view.dispose() })
  expect(calls).toEqual([])
})

const scouting: SwarmStatus = { ...swarm, counts: { ...swarm.counts, total: 0, queued: 0, coding: 0 }, tasks: [], task_count: 0, scouts: [{ avatar: "coder-alice", summary: "map the player service", status: "running" }, { avatar: "coder-bob", summary: "read the gateway", status: "done" }] }

test("a Scouting section sits above the tasks with avatar, summary and state, and the empty list says what is happening", async () => {
  const r = await open("/tasks", {}, [], undefined, { swarm: scouting })
  await r.enter()
  const text = await r.shows("Scouting")
  await r.close()
  expect(text).toContain("Scouting · 1 running")
  expect(text).toContain("◐ coder-alice ·")
  expect(text).toContain("map the player service · scouting")
  expect(text).toContain("✓ Bob")
  expect(text).toContain("read the gateway · done")
  expect(text).toContain("A coder is scouting. The tasks show up here once the chief plans them.")
  expect(text).not.toContain("No tasks yet")
  const rows = text.split("\n")
  expect(rows.findIndex((l) => l.includes("Scouting ·"))).toBeLessThan(rows.findIndex((l) => l.includes("A coder is scouting")))
})

test("with no scouts and no tasks the list still asks for a goal", async () => {
  const r = await open("/tasks", {}, [], undefined, { swarm: { ...scouting, scouts: undefined } })
  await r.enter()
  const text = await r.shows("No tasks yet")
  await r.close()
  expect(text).not.toContain("Scouting")
})

test("the Scouting section goes above the task table when both exist", async () => {
  const r = await open("/tasks", {}, [], undefined, { swarm: { ...swarm, scouts: scouting.scouts } })
  await r.enter()
  const text = await r.shows("Scouting")
  await r.close()
  const rows = text.split("\n")
  expect(rows.findIndex((l) => l.includes("Scouting ·"))).toBeLessThan(rows.findIndex((l) => l.includes("token refresh")))
  expect(rows.findIndex((l) => /task +title +coder +state/.test(l))).toBeLessThan(rows.findIndex((l) => l.includes("token refresh")))
})

test("the Land row is shown only when something is landable", async () => {
  for (const [landable, shown] of [[true, true], [false, false]] as const) {
    const r = await open("/tasks", {}, [], undefined, { swarm: { ...swarm, landable } })
    await r.enter()
    const text = await r.shows("Drop the goal")
    await r.close()
    expect(text.includes("Land onto feat/login")).toBe(shown)
  }
})

test("tasks update live through the phases and the cost stays on the row after the goal is done", async () => {
  let set!: (next: SwarmStatus) => void
  function Live() {
    const [s, setS] = useState<SwarmStatus>(swarm)
    set = setS
    return <Harness initial="/tasks" over={{ tasks: { data: none, io: recorder([]) }, swarm: s }} />
  }
  let view!: Awaited<ReturnType<typeof testRender>>
  await act(async () => { view = await testRender(<Live />, { width: 120, height: 40 }) })
  const settle = async () => { await act(async () => { await new Promise((r) => setTimeout(r, 60)); await view.renderOnce(); await new Promise((r) => setTimeout(r, 30)); await view.renderOnce() }) }
  await settle()
  await act(async () => { await view.mockInput.pressEnter() })
  await settle()
  expect(view.captureCharFrame()).toMatch(/t2 +token refresh +alice +code/)
  const next = (phase: string, over: Partial<SwarmTask> = {}): SwarmStatus => ({ ...swarm, tasks: swarm.tasks.map((t) => (t.id === "t2" ? { ...t, phase, ...over } : t)) })
  await act(async () => { set(next("review")) })
  await settle()
  expect(view.captureCharFrame()).toMatch(/t2 +token refresh +alice +review/)
  await act(async () => { set(next("integrated", { spend_usd: 2.5 })) })
  await settle()
  const done = view.captureCharFrame()
  await act(async () => { await view.dispose() })
  expect(done).toMatch(/✓ t2 +token refresh +alice +done +\+120 −4 +5f +\$2\.50/)
})

test("with several repos the repo column shows and the id never touches it", async () => {
  const repos = [{ repo: "dsm5", short: "kantara-dsm5", branch: "", head: "", queue: 0, test_command: "" }, { repo: "rpx/kantara-player", short: "kantara-player", branch: "", head: "", queue: 0, test_command: "" }]
  const several: SwarmStatus = { ...swarm, repos, tasks: [task("map-dsm5", "map the dsm5 service", "coding", "coder-alice", { repo: "dsm5", spend_usd: 0.4 }), task("map-player", "map the player", "review", "coder-bob", { repo: "rpx/kantara-player", spend_usd: 1.2 })] }
  const r = await open("/tasks", {}, [], undefined, { swarm: several })
  await r.enter()
  const text = await r.shows("map-player")
  await r.close()
  expect(text).toMatch(/task +repo +title +coder +state/)
  expect(text).toMatch(/map-dsm5 +kantara-dsm5 +map the dsm5 service/)
  expect(text).toMatch(/map-player +kantara-player +map the player/)
  expect(text).not.toContain("map-dsm5kantara")
  expect(text).toContain("$1.20")
})

test("on a narrow terminal the offer hint is shortened to keep Esc, and the banner keeps its key in front", async () => {
  const { listHint, offerBanner } = await import("./room-tasks.tsx")
  const wide = listHint(true, 100)
  const narrow = listHint(true, 40)
  expect(wide).toContain("Esc back")
  expect([...narrow].length).toBeLessThanOrEqual(40 - 6)
  expect(narrow.endsWith("Esc")).toBe(true)
  expect(listHint(false, 40)).toBe("↑↓ choose · Enter open · Esc back")
  const banner = offerBanner("All the work is merged and the whole suite passes on every lane we ran")
  expect(banner.startsWith("[l] review")).toBe(true)
  expect(banner.slice(0, 34)).toContain("[l] review")
})
