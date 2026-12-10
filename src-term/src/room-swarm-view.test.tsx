import { expect, test } from "bun:test"
import { testRender } from "@opentui/react/test-utils"
import { act, useState } from "react"
import { RoomView } from "./room.tsx"
import { say, type Line } from "./room-turns.ts"
import type { ChecklistSlot, HelloInfo, LandDryRun, LaneInfo, SpendInfo, SwarmStatus, SwarmTask } from "./room-link.ts"
import { themeFor } from "./theme.ts"

const theme = themeFor("dark")
const hello: HelloInfo = {
  preset: "ultracode", layout: "swarm", lineup_total: 3,
  commands: ["model", "minion", "clear", "status", "budget", "target", "checklist", "lane", "tasks", "land", "screen", "leave"],
  lineup: [
    { avatar: "chief", role: "chief", display: "Chief", alias: "CF", origin: "preset", order: 0, ink: "accent" },
    { avatar: "coder-alice", role: "coder", display: "coder-alice", alias: "AL", origin: "preset", order: 1, ink: "success" },
    { avatar: "coder-bob", role: "coder", display: "coder-bob", alias: "BO", origin: "preset", order: 2, ink: "success" },
    { avatar: "code-tester", role: "code-tester", display: "code-tester", alias: "CT", origin: "preset", order: 3, ink: "info" },
    { avatar: "code-reviewer", role: "code-reviewer", display: "code-reviewer", alias: "CR", origin: "preset", order: 4, ink: "info" },
  ],
}
const target: ChecklistSlot[] = [{ slot: "target_branch", hard: true, value: { kind: "branch", name: "feat/login" }, set_by: "user" }]
const lane = (avatar: string, over: Partial<LaneInfo> = {}): LaneInfo => ({
  avatar, display: avatar, alias: avatar === "coder-alice" ? "AL" : avatar === "coder-bob" ? "BO" : avatar.slice(-2).toUpperCase(), role: "coder", lane: "work", phase: "idle", task: "", started_ms: 0, last_event_ms: 0, steps: 0, last_tool: "", error: "", ...over,
})
const task = (id: string, title: string, phase: string, owner: string, over: Partial<SwarmTask> = {}): SwarmTask => ({ id, title, phase, owner, adds: 0, dels: 0, files: 0, round: 0, ...over })
const swarm: SwarmStatus = {
  phase: "fan-out", counts: { total: 3, queued: 1, coding: 1, review: 1, test: 0, merge: 0, integrated: 0, dropped: 0 },
  tasks: [task("t1", "login form", "review", "coder-bob", { adds: 14, dels: 2, files: 2 }), task("t2", "token refresh", "coding", "coder-alice", { adds: 120, dels: 4, files: 5 }), task("t3", "logout", "queued", "")],
  task_count: 3, merge_queue: [], queue_total: 0, integration: { branch: "ultra/3f2a/integration", head: "a81c0e2", ahead: 0 }, test_command: "cargo test",
}
const table: LaneInfo[] = [
  lane("chief", { role: "chief", lane: "chat" }),
  lane("coder-alice", { phase: "running", task: "code: token refresh", steps: 14, spend_usd: 0.84 }),
  lane("coder-bob"),
]
const panes: any = { lanes: "", swim: "", shelf: "", map: "", table, events: [], nowMs: 0 }
const counts = { open: 0, verified: 0, returned: 0, reports: 0 }
const edit = (author: string, path: string, old: string, next: string): Line => ({ id: `${author}-${path}`, author, lane: "work", items: [{ kind: "tool", id: path, name: "edit", args: JSON.stringify({ path, old, new: next }), result: { ok: true, text: "" } }] })
const chat: Line[] = [say("you", "build login"), say("chief", "Plan: 3 tasks.", "chat"), edit("coder-alice", "src/auth/refresh.ts", "a", "a\nb\nc"), edit("coder-bob", "src/login.tsx", "x\ny", "x")]
const spend: SpendInfo = { total: { usd: 3.12, tokens: 0, unpriced_calls: 0 }, by_phase: {} }

function Harness({ initial, over }: { initial: string; over: Record<string, unknown> }) {
  const [draft, setDraft] = useState(initial)
  return <RoomView theme={theme} lines={chat} panes={panes} counts={counts} phase="connected" draft={draft} onDraft={setDraft} onSend={() => {}} hello={hello} checklist={target} ultra swarm={swarm} spend={spend} {...over} />
}

async function open(width: number, height: number, initial = "", over: Record<string, unknown> = {}) {
  let view!: Awaited<ReturnType<typeof testRender>>
  await act(async () => { view = await testRender(<Harness initial={initial} over={over} />, { width, height }) })
  const settle = async () => { await act(async () => { await new Promise((r) => setTimeout(r, 60)); await view.renderOnce(); await new Promise((r) => setTimeout(r, 30)); await view.renderOnce() }) }
  await settle()
  const shows = async (text: string) => {
    const end = Date.now() + 3000
    while (!view.captureCharFrame().includes(text) && Date.now() < end) await settle()
    return view.captureCharFrame()
  }
  const press = async (fn: () => unknown) => { await act(async () => { await fn() }); await settle() }
  return { view, settle, shows, press, frame: () => view.captureCharFrame(), close: () => act(async () => { await view.dispose() }) }
}

const rowOf = (text: string, needle: string) => text.split("\n").findIndex((l) => l.includes(needle))

test("the ultracode layout is the chat, the agents box, the goal box and the latest changes under them", async () => {
  const r = await open(120, 40)
  const text = await r.shows("Plan: 3 tasks.")
  await r.close()
  expect(text).toContain("┊ chief")
  expect(text).toContain("build login")
  expect(text).toContain("agents · $3.12")
  expect(text).toContain("goal")
  expect(text).toContain("latest changes")
  // The agents box: fixed bots, a divider, then coders with their task on a second line and spend at the right.
  for (const bot of ["chief", "clerk", "reviewer", "tester"]) expect(text).toContain(bot)
  expect(text).toMatch(/[⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏] alice +t2 code +\$0\.84/)
  expect(text).toContain("token refresh · s14")
  expect(text).toMatch(/◐ bob +t1 review/)
  expect(text).toContain("login form")
  expect(text).toContain("no limit · /budget")
  // The goal box: phases, then the merge queue.
  expect(text).toContain("fan-out   2/3")
  expect(text).toContain("tasks")
  expect(text).not.toContain("merge queue")
  expect(text).toMatch(/t1 .*bob +review/)
  // Latest changes: newest first, with the task and the delta.
  expect(text).toMatch(/bob +t1 +src\/login\.tsx +\+1 −2/)
  expect(text).toMatch(/alice +t2 +src\/auth\/refresh\.ts +\+3 −1/)
  const at = (re: RegExp) => text.split("\n").findIndex((l) => re.test(l))
  expect(at(/bob +t1 +src\/login\.tsx/)).toBeLessThan(at(/alice +t2 +src\/auth\/refresh\.ts/))
  expect(text).toContain("✓ goal feat/login")
  expect(text).toContain("Ask the chief…")
  expect(text).toContain("/tasks · /land · /budget")
})

test("the tile grid, the phase bar and the merge queue line are gone", async () => {
  const r = await open(120, 40)
  const text = await r.shows("Plan: 3 tasks.")
  await r.close()
  expect(text).not.toContain("┌ ")
  expect(text).not.toContain("── fan-out")
  expect(text).not.toContain("submitted → review")
  expect(text).not.toContain("merge queue  t1")
})

test("the chat takes about 55%, the agents box and the goal box the rest, and the changes box spans both", async () => {
  const r = await open(120, 40)
  const text = await r.shows("latest changes")
  await r.close()
  const lines = text.split("\n")
  const agents = lines[rowOf(text, "agents ·")]!
  const goal = lines[rowOf(text, "╭─ goal")]!
  const changes = lines[rowOf(text, "latest changes")]!
  expect(agents.indexOf("╭")).toBe(66)
  expect(goal.indexOf("╭─ goal")).toBe(66 + 30)
  expect(changes.indexOf("╭")).toBe(66)
  // The changes box is six rows and a border above and below, whatever else is on screen.
  const top = rowOf(text, "latest changes")
  expect(lines[top + 7]!.trimStart().startsWith("╰")).toBe(true)
  expect(rowOf(text, "agents ·")).toBeLessThan(top)
})

test("the changes box never grows past six rows", async () => {
  const many = Array.from({ length: 30 }, (_, i) => edit("coder-alice", `src/f${i}.ts`, "a", "b"))
  const r = await open(120, 40, "", { lines: [...chat, ...many] })
  const text = await r.shows("latest changes")
  await r.close()
  const rows = text.split("\n").filter((l) => /alice +t2 +src\/f\d+\.ts/.test(l))
  expect(rows).toHaveLength(6)
  expect(text).toContain("src/f29.ts")
  expect(text).not.toContain("src/f23.ts")
})

test("only the coders scroll: a long roster keeps the bots, the divider and the limit line and says how many are below", async () => {
  const rows = [...table, ...Array.from({ length: 28 }, (_, i) => lane(`coder-x${String(i).padStart(2, "0")}`))]
  const r = await open(120, 30, "", { panes: { ...panes, table: rows } })
  await r.shows("tester")
  await r.settle()
  await r.settle()
  const text = r.frame()
  await r.close()
  expect(text).toMatch(/↓ \d+ more/)
  for (const bot of ["chief", "reviewer", "tester"]) expect(text).toContain(bot)
  expect(text).toContain("no limit · /budget")
  expect(text).toContain("alice")
  expect(text).not.toContain("coder-x27")
})

test("a limit shows as used over limit, amber near it", async () => {
  const r = await open(120, 40, "", { spend: { ...spend, total: { usd: 8.5, tokens: 0, unpriced_calls: 0 }, hard: 10 } })
  const text = await r.shows("$8.50 / $10.00")
  await r.close()
  expect(text).toContain("agents · $8.50")
  expect(text).not.toContain("no limit")
})

test("below the minimum size one line says to widen the terminal and no layout is built", async () => {
  for (const [w, h] of [[109, 40], [120, 23]] as const) {
    const r = await open(w, h)
    const text = await r.shows("Widen the terminal")
    await r.close()
    expect(text).toContain("Widen the terminal (110x24 or more) for /ultra, or press Esc to go back to the coding agent.")
    expect(text).not.toContain("agents ·")
    expect(text).not.toContain("latest changes")
    expect(text).not.toContain("Plan: 3 tasks.")
    // The composer stays, so /leave can be typed.
    expect(text).toContain("Ask the chief…")
  }
})

test("/plan and /queue no longer exist; /tasks does", async () => {
  for (const word of ["/plan", "/queue"]) {
    const r = await open(120, 40, word)
    await r.press(() => r.view.mockInput.pressEnter())
    const text = await r.shows(`no command ${word}`)
    await r.close()
    expect(text).toContain(`no command ${word}`)
  }
  const r = await open(120, 40, "/ta")
  const text = await r.shows("/tasks")
  await r.close()
  expect(text).toContain("/tasks")
})

test("/lane bob opens that lane in full, Esc goes back", async () => {
  const r = await open(110, 36, "/lane bob")
  await r.press(() => r.view.mockInput.pressEnter())
  const text = await r.shows("Nothing from this lane yet.")
  expect(text).toContain("t1 review")
  expect(text).toContain("login form")
  await r.press(() => r.view.mockInput.pressEscape())
  expect(await r.shows("latest changes")).toContain("latest changes")
  await r.close()
})

test("/lane with no such lane keeps the draft and says so", async () => {
  const r = await open(110, 36, "/lane nobody")
  await r.press(() => r.view.mockInput.pressEnter())
  const text = await r.shows("no lane nobody")
  await r.close()
  expect(text).toContain("no lane nobody")
})

const dry = (over: Partial<LandDryRun> = {}): LandDryRun => ({
  would_land: true, refusal: "", target: "feat/login", target_tip: "9f8e7d6c5b4a", integration_branch: "ultra/3f2a/integration", integration_head: "a81c0e2d4f3b", ff_possible: true, new_branch: false,
  tasks: 5, commits: 9, adds: 312, dels: 40, files: 14, tests_fresh: true, tests_note: "", tree_clean: true, unfinished: [], default_branch: false, landed: false, token: "tok1", ...over,
})

test("/land asks the daemon for the dry run; the report is above a confirm where Enter, n and Esc all answer No", async () => {
  const asked: string[] = []
  let r = await open(110, 30, "/land", { onLandDry: () => asked.push("dry") })
  await r.press(() => r.view.mockInput.pressEnter())
  await r.close()
  expect(asked).toEqual(["dry"])
  for (const key of ["enter", "n", "esc"]) {
    const answers: boolean[] = []
    r = await open(110, 30, "", { dry: dry(), onLandAnswer: (yes: boolean) => answers.push(yes) })
    const text = await r.shows("Land the work onto feat/login?")
    expect(text).toContain("Moves    5 tasks, 9 commits, +312 −40 in 14 files")
    expect(text).toContain("Tests    fresh on the integration head")
    expect(text).toContain("Tree     clean")
    expect(text).toContain("Would land.")
    expect(rowOf(text, "Moves")).toBeLessThan(rowOf(text, "[ No, keep it on ultra/3f2a/integration ]"))
    expect(text).toContain("▸ [ No, keep it on ultra/3f2a/integration ]")
    expect(text).toContain("[ Yes, land it ]")
    expect(text).toContain("Enter = No · y = Yes · Esc = No")
    expect(text).not.toContain("default branch")
    await r.press(() => key === "enter" ? r.view.mockInput.pressEnter() : key === "esc" ? r.view.mockInput.pressEscape() : r.view.mockInput.pressKeys(["n"]))
    await r.close()
    expect(answers).toEqual([false])
  }
})

test("the chief's land offer shows its summary above the per-repo rows, No highlighted, and Enter answers No", async () => {
  const answers: boolean[] = []
  const row = { repo: "player", short: "player", ok: true, problems: [], target_tip: "", integration_head: "a81c0e2d4f3b", new_branch: true, default_branch: false, tree_clean: true, tests_fresh: true, ff_possible: true, tasks: 3, commits: 4, adds: 120, dels: 4, files: 6, landed: false }
  const r = await open(110, 34, "", { dry: dry({ repos: [row, { ...row, repo: "gateway", short: "gateway" }] }), landSummary: "Login and token refresh are in.", onLandAnswer: (yes: boolean) => answers.push(yes) })
  const text = await r.shows("Land the work onto feat/login?")
  expect(text).toContain("Login and token refresh are in.")
  expect(rowOf(text, "Login and token refresh")).toBeLessThan(rowOf(text, "✓ gateway"))
  expect(text).toContain("▸ [ No, keep it on the ultra branches ]")
  await r.press(() => r.view.mockInput.pressEnter())
  await r.close()
  expect(answers).toEqual([false])
})

test("y lands, an arrow then Enter lands, and the default branch shows its warning", async () => {
  const answers: boolean[] = []
  let r = await open(110, 30, "", { dry: dry({ target: "main", default_branch: true }), onLandAnswer: (yes: boolean) => answers.push(yes) })
  const text = await r.shows("Land the work onto main?")
  expect(text).toContain("⚠ main is your default branch. Landing moves it. Nothing is pushed.")
  await r.press(() => r.view.mockInput.pressKeys(["y"]))
  await r.close()
  r = await open(110, 30, "", { dry: dry(), onLandAnswer: (yes: boolean) => answers.push(yes) })
  await r.shows("Land the work")
  await r.press(() => r.view.mockInput.pressArrow("right"))
  expect(r.frame()).toContain("▸ [ Yes, land it ]")
  await r.press(() => r.view.mockInput.pressEnter())
  await r.close()
  expect(answers).toEqual([true, true])
})

test("a dry run that would refuse shows why and offers only a way back", async () => {
  const answers: boolean[] = []
  const r = await open(110, 30, "", { dry: dry({ would_land: false, token: "", refusal: "Your working tree has uncommitted changes.", tree_clean: false }), onLandAnswer: (yes: boolean) => answers.push(yes) })
  const text = await r.shows("Would refuse")
  expect(text).toContain("Would refuse: Your working tree has uncommitted changes.")
  expect(text).toContain("Tree     has uncommitted changes")
  expect(text).not.toContain("[ Yes")
  await r.press(() => r.view.mockInput.pressKeys(["y"]))
  expect(answers).toEqual([])
  await r.press(() => r.view.mockInput.pressEnter())
  await r.close()
  expect(answers).toEqual([false])
})

test("no goal shows the dim header and strip, and adds the repo count with several repos", async () => {
  let r = await open(110, 30, "", { checklist: [{ slot: "target_branch", hard: true }] })
  let text = await r.shows("· no goal")
  await r.close()
  expect(text).toContain("no goal yet · tell the chief what to build")
  expect(text).not.toContain("code work waits")
  r = await open(110, 30, "", { checklist: [{ slot: "target_branch", hard: true }], repos: 3 })
  text = await r.shows("· no goal")
  await r.close()
  expect(text).toContain("no goal yet · tell the chief what to build · 3 repos")
})

test("/status in the swarm layout shows the checklist rows first", async () => {
  const r = await open(110, 36, "/status")
  await r.press(() => r.view.mockInput.pressEnter())
  const text = await r.shows("Before code work")
  await r.close()
  expect(text).toContain("✓ Goal branch")
})

test("the ultracode composer says running with a spinner while a lane runs, and the row is gone when idle", async () => {
  const still = { ...swarm, counts: { ...swarm.counts, queued: 3, coding: 0, review: 0 } }
  const idle = await open(120, 40, "", { swarm: still, panes: { ...panes, table: [lane("coder-alice"), lane("coder-bob")] } })
  const idleText = await idle.shows("Plan: 3 tasks.")
  await idle.close()
  expect(idleText).not.toMatch(/[⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏] (running|\d)/)

  const busy = await open(120, 40)
  const text = await busy.shows("1 coding")
  await busy.close()
  // It says what is happening, counted from the swarm: one task coding, one in review.
  expect(text).toMatch(/[⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏] 1 coding · 1 in review/)
  expect(text.split("\n").length).toBe(idleText.split("\n").length)

  // A lane running with nothing counted (the chief answering) still says "running".
  const calm = { ...swarm, counts: { ...swarm.counts, coding: 0, review: 0, queued: 3 } }
  const chief = await open(120, 40, "", { swarm: calm })
  const word = await chief.shows("running")
  await chief.close()
  expect(word).toMatch(/[⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏] running/)
})

test("scouts running show as 'N scouting' under the composer and as 'scouting N' in the goal box", async () => {
  const scouting = { ...swarm, counts: { ...swarm.counts, total: 0, queued: 0, coding: 0, review: 0 }, tasks: [], task_count: 0, scouts: [{ avatar: "coder-alice", summary: "map the player service", status: "running" as const }, { avatar: "coder-bob", summary: "read the gateway", status: "running" as const }, { avatar: "coder-eve", summary: "old run", status: "done" as const }] }
  const r = await open(120, 40, "", { swarm: scouting, panes: { ...panes, table: [lane("coder-alice", { phase: "running" })] } })
  const text = await r.shows("2 scouting")
  await r.close()
  expect(text).toMatch(/[⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏] 2 scouting/)
  expect(text).toMatch(/│ scouting 2 +│/)
})

test("the room's own progress notes are dim lines in the chat, not a card with a name", async () => {
  const lines: Line[] = [...chat, say("room", "Alice started t2"), say("room", "t2 committed, now in review")]
  const r = await open(120, 40, "", { lines })
  const text = await r.shows("Alice started t2")
  await r.close()
  expect(text).toContain("t2 committed, now in review")
  // No `room` heading and no card gutter around them.
  expect(text).not.toMatch(/┊ room/)
  const row = text.split("\n").find((l) => l.includes("Alice started t2"))!
  expect(row.trimStart().startsWith("Alice started t2")).toBe(true)
})

test("the goal box shows one dim load line from the daemon's resources", async () => {
  const r = await open(120, 40, "", { swarm: { ...swarm, resources: { slots: 2, busy: 2, waiting: 1, mem_available_gb: 3.1, low: false } } })
  const text = await r.shows("Plan: 3 tasks.")
  await r.close()
  // The goal box is narrow, so the line takes its shortest words.
  expect(text).toContain("2/2 builds · 3.1G")
})

test("the ultracode transcript follows /screen: user is the chief only, team the work, combine all", async () => {
  const lines: Line[] = [say("you", "hi"), say("chief", "Dispatching", undefined, "team"), say("chief", "Hello", "chat", "user")]
  const seen = async (screen: string, needle: string) => {
    const r = await open(120, 40, "", { lines, screen })
    const text = await r.shows(needle)
    await r.close()
    return text
  }
  const user = await seen("user", "Hello")
  expect(user).not.toContain("Dispatching")
  const team = await seen("team", "Dispatching")
  expect(team).not.toContain("Hello")
  const all = await seen("combine", "Hello")
  expect(all).toContain("Dispatching")
})
