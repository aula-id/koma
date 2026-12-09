import { expect, test } from "bun:test"
import { testRender } from "@opentui/react/test-utils"
import { act, useState } from "react"
import { RoomView } from "./room.tsx"
import { say, type Line } from "./room-turns.ts"
import type { ChecklistSlot, HelloInfo, LandDryRun, LaneInfo, SpendInfo, SwarmStatus, SwarmTask, TargetAsk, TargetValue } from "./room-link.ts"
import { themeFor } from "./theme.ts"

const theme = themeFor("dark")
const hello: HelloInfo = {
  preset: "ultracode", layout: "swarm", lineup_total: 3,
  commands: ["model", "minion", "preset", "status", "budget", "target", "checklist", "lane", "tasks", "land", "leave"],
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
  expect(text).toContain("merge queue")
  expect(text).toMatch(/t1 +bob +◐ review/)
  // Latest changes: newest first, with the task and the delta.
  expect(text).toMatch(/bob +t1 +src\/login\.tsx +\+1 −2/)
  expect(text).toMatch(/alice +t2 +src\/auth\/refresh\.ts +\+3 −1/)
  const at = (re: RegExp) => text.split("\n").findIndex((l) => re.test(l))
  expect(at(/bob +t1 +src\/login\.tsx/)).toBeLessThan(at(/alice +t2 +src\/auth\/refresh\.ts/))
  expect(text).toContain("✓ target feat/login")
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
    const text = await r.shows("Land Ultracode's work onto feat/login?")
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

test("y lands, an arrow then Enter lands, and the default branch shows its warning", async () => {
  const answers: boolean[] = []
  let r = await open(110, 30, "", { dry: dry({ target: "main", default_branch: true }), onLandAnswer: (yes: boolean) => answers.push(yes) })
  const text = await r.shows("Land Ultracode's work onto main?")
  expect(text).toContain("⚠ This fast-forwards main, your default branch. Nothing is pushed.")
  await r.press(() => r.view.mockInput.pressKeys(["y"]))
  await r.close()
  r = await open(110, 30, "", { dry: dry(), onLandAnswer: (yes: boolean) => answers.push(yes) })
  await r.shows("Land Ultracode")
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

const ask: TargetAsk = { reason: "", current: "feat/login", default_branch: "main", candidates: ["feat/login", "main", "release/2.4"], repo: true }

test("the ultracode target ask: rows, then the No-default confirm; Enter and Esc set nothing", async () => {
  const picks: [TargetValue | null, boolean][] = []
  const over = { checklist: [], ask, onTarget: (t: TargetValue | null, c: boolean) => picks.push([t, c]) }
  let r = await open(110, 30, "", over)
  let text = await r.shows("Where should this work land?")
  expect(text).toContain("Ultracode works on ultra/3f2a/integration. When you say so")
  expect(text).toContain("▸ feat/login   current branch")
  expect(text).toContain("main   default branch")
  expect(text).toContain("release/2.4")
  expect(text).toContain("+ new branch from feat/login")
  expect(text).toContain("↑↓ choose · Enter pick · Esc not now")
  await r.press(() => r.view.mockInput.pressEnter())
  text = await r.shows("Set the target branch to feat/login?")
  expect(text).toContain("Code work starts from feat/login and lands there after you confirm the land.")
  expect(text).toContain("▸ [ No, not now ]")
  expect(text).toContain("Enter = No · y = Yes · Esc = No")
  expect(text).not.toContain("default branch.")
  await r.press(() => r.view.mockInput.pressEnter())
  expect(picks).toEqual([[null, false]])
  await r.close()
  // Esc on the rows is "not now" too.
  picks.length = 0
  r = await open(110, 30, "", over)
  await r.shows("Where should this work land?")
  await r.press(() => r.view.mockInput.pressEscape())
  await r.close()
  expect(picks).toEqual([[null, false]])
})

test("with a target already set, Esc and No on the ultracode card keep it: no clear is sent", async () => {
  const picks: [TargetValue | null, boolean][] = []
  const kept: string[] = []
  const setSlot = [{ slot: "target_branch", hard: true, value: { kind: "branch" as const, name: "feat/login" }, set_by: "user" as const }]
  const over = { checklist: setSlot, ask, onTarget: (t: TargetValue | null, c: boolean) => picks.push([t, c]), onKeepTarget: () => kept.push("kept") }
  let r = await open(110, 30, "", over)
  await r.shows("Where should this work land?")
  await r.press(() => r.view.mockInput.pressEscape())
  await r.close()
  r = await open(110, 30, "", over)
  await r.shows("Where should this work land?")
  await r.press(() => r.view.mockInput.pressEnter())
  await r.shows("Set the target branch to feat/login?")
  await r.press(() => r.view.mockInput.pressEnter())
  await r.close()
  expect(picks).toEqual([])
  expect(kept).toEqual(["kept", "kept"])
})

test("picking main shows the default-branch warning, and y sets it with the default-branch confirm", async () => {
  const picks: [TargetValue | null, boolean][] = []
  const r = await open(110, 30, "", { checklist: [], ask, onTarget: (t: TargetValue | null, c: boolean) => picks.push([t, c]) })
  await r.shows("Where should this work land?")
  await r.press(() => r.view.mockInput.pressArrow("down"))
  await r.press(() => r.view.mockInput.pressEnter())
  const text = await r.shows("Set the target branch to main?")
  expect(text).toContain("⚠ main is your default branch. Landing will fast-forward main itself")
  expect(text).toContain("(still only after a separate land confirm; nothing is pushed).")
  await r.press(() => r.view.mockInput.pressKeys(["y"]))
  await r.close()
  expect(picks).toEqual([[{ kind: "branch", name: "main" }, true]])
})

test("a new branch is typed in its own row, validated, and recorded with its base", async () => {
  const picks: [TargetValue | null, boolean][] = []
  const r = await open(110, 30, "", { checklist: [], ask, onTarget: (t: TargetValue | null, c: boolean) => picks.push([t, c]) })
  await r.shows("Where should this work land?")
  for (let i = 0; i < 3; i++) await r.press(() => r.view.mockInput.pressArrow("down"))
  await r.press(() => r.view.mockInput.pressEnter())
  await r.press(() => r.view.mockInput.typeText("main"))
  await r.press(() => r.view.mockInput.pressEnter())
  expect(await r.shows("main already exists.")).toContain("main already exists.")
  for (let i = 0; i < 4; i++) await r.press(() => r.view.mockInput.pressBackspace())
  await r.press(() => r.view.mockInput.typeText("feat/swarm"))
  await r.press(() => r.view.mockInput.pressEnter())
  const text = await r.shows("Create feat/swarm from feat/login when you land?")
  expect(text).toContain("Setting it writes nothing to git.")
  await r.press(() => r.view.mockInput.pressKeys(["y"]))
  await r.close()
  expect(picks).toEqual([[{ kind: "new", name: "feat/swarm", from: "feat/login" }, false]])
})

test("an empty target shows the red strip and header, and a detached HEAD has no Yes", async () => {
  let r = await open(110, 30, "", { checklist: [{ slot: "target_branch", hard: true }] })
  let text = await r.shows("✗ no target · /target")
  await r.close()
  expect(text).toContain("✗ target branch not set · code work waits · /target")
  const picks: unknown[] = []
  r = await open(110, 30, "", { checklist: [], ask: { ...ask, detached: "3f2a91c" }, onTarget: (t: unknown) => picks.push(t) })
  text = await r.shows("detached at 3f2a91c")
  expect(text).not.toContain("[ Yes")
  await r.press(() => r.view.mockInput.pressEscape())
  await r.close()
  expect(picks).toEqual([null])
})

test("/status in the swarm layout shows the checklist rows first", async () => {
  const r = await open(110, 36, "/status")
  await r.press(() => r.view.mockInput.pressEnter())
  const text = await r.shows("Before code work")
  await r.close()
  expect(text).toContain("✓ Target branch")
})

test("the ultracode composer says running with a spinner while a lane runs, and the row is gone when idle", async () => {
  const idle = await open(120, 40, "", { panes: { ...panes, table: [lane("coder-alice"), lane("coder-bob")] } })
  const idleText = await idle.shows("Plan: 3 tasks.")
  await idle.close()
  expect(idleText).not.toMatch(/[⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏] running/)

  const busy = await open(120, 40)
  const text = await busy.shows("running")
  await busy.close()
  expect(text).toMatch(/[⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏] running/)
  expect(text.split("\n").length).toBe(idleText.split("\n").length)
})
