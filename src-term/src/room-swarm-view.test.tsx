import { expect, test } from "bun:test"
import { testRender } from "@opentui/react/test-utils"
import { act, useState } from "react"
import { RoomView } from "./room.tsx"
import { say, type Line } from "./room-turns.ts"
import type { ChecklistSlot, HelloInfo, LandInfo, LaneInfo, SwarmStatus, SwarmTask, TargetAsk, TargetValue } from "./room-link.ts"
import { themeFor } from "./theme.ts"

const theme = themeFor("dark")
const hello: HelloInfo = {
  preset: "ultracode", layout: "swarm", lineup_total: 3,
  commands: ["model", "minion", "preset", "status", "budget", "target", "checklist", "plan", "lane", "queue", "land", "leave"],
  lineup: [
    { avatar: "chief", role: "chief", display: "Chief", alias: "CF", origin: "preset", order: 0, ink: "accent" },
    { avatar: "coder-alice", role: "coder", display: "coder-alice", alias: "AL", origin: "preset", order: 1, ink: "success" },
    { avatar: "coder-bob", role: "coder", display: "coder-bob", alias: "BO", origin: "preset", order: 2, ink: "success" },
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
const chat: Line[] = [say("you", "build login"), say("chief", "Plan: 3 tasks.", "chat")]

function Harness({ initial, over }: { initial: string; over: Record<string, unknown> }) {
  const [draft, setDraft] = useState(initial)
  return <RoomView theme={theme} lines={chat} panes={panes} counts={counts} phase="connected" draft={draft} onDraft={setDraft} onSend={() => {}} hello={hello} checklist={target} ultra swarm={swarm} {...over} />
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

test("the swarm body draws the phase bar, the tile grid, the merge queue line and the chief's conversation", async () => {
  const r = await open(110, 40)
  const text = await r.shows("Plan: 3 tasks.")
  await r.close()
  expect(text).toContain("plan ✓ ── fan-out ● 2/3 ── review ◐ 1 ── test ○ ── integrate 0/3")
  expect(text).toContain("AL coder-alice")
  expect(text).toContain("BO coder-bob")
  expect(text).toContain("t2 token refresh")
  expect(text).toContain("+120 −4  5 files  $0.84")
  expect(text).toContain("submitted → review")
  expect(text).toContain("merge queue  t1 coder-bob ◐ review · t2 coder-alice ● coding")
  expect(text).toContain("build login")
  expect(text).toContain("✓ target feat/login")
  expect(text).toContain("Ask the chief…")
  expect(text).toContain("/lane bob · /queue · /plan · /land · /budget")
})

test("30 defined lanes draw twelve tiles and one summary line", async () => {
  const rows = [...table, ...Array.from({ length: 28 }, (_, i) => lane(`coder-x${String(i).padStart(2, "0")}`))]
  const r = await open(110, 60, "", { panes: { ...panes, table: rows }, idleMore: 3 })
  const text = await r.shows("Plan: 3 tasks.")
  await r.close()
  // Twelve boxes: one top border per tile.
  expect(text.split("\n").join(" ").split("┌ ").length - 1).toBe(12)
  // 30 coder lanes minus 12 tiles, plus the three the daemon left out.
  expect(text).toContain("+21 idle lanes (/lane <name>)")
  expect(text).toContain("coder-alice")
})

test("below 24 rows the grid collapses to one summary line", async () => {
  const r = await open(100, 20)
  const text = await r.shows("AL")
  await r.close()
  expect(text).toContain("AL ")
  expect(text).toMatch(/AL [⠋-⠏●] t2 \+120−4 │ BO ◐ t1/)
  expect(text).not.toContain("┌ AL")
  expect(text).toContain("fan-out")
})

test("/lane bob opens that lane in full, /queue and /plan open capped lists, Esc goes back", async () => {
  const r = await open(100, 36, "/lane bob")
  await r.press(() => r.view.mockInput.pressEnter())
  let text = await r.shows("coder-bob")
  expect(text).toContain("No such lane.".slice(0, 0) + "Nothing from this lane yet.")
  expect(text).toContain("t1 login form")
  await r.press(() => r.view.mockInput.pressEscape())
  expect(await r.shows("merge queue")).toContain("merge queue")
  await r.press(() => r.view.mockInput.typeText("/plan"))
  await r.press(() => r.view.mockInput.pressEnter())
  text = await r.shows("3 tasks")
  expect(text).toContain("t2")
  expect(text).toContain("token refresh")
  await r.press(() => r.view.mockInput.pressEscape())
  await r.press(() => r.view.mockInput.typeText("/queue"))
  await r.press(() => r.view.mockInput.pressEnter())
  text = await r.shows("Merge queue (0)")
  expect(text).toContain("ultra/3f2a/integration @ a81c0e2")
  expect(text).toContain("cargo test")
  await r.close()
})

test("/lane with no such lane keeps the draft and says so", async () => {
  const r = await open(100, 36, "/lane nobody")
  await r.press(() => r.view.mockInput.pressEnter())
  const text = await r.shows("no lane nobody")
  await r.close()
  expect(text).toContain("no lane nobody")
})

const info: LandInfo = { target: "feat/login", target_is_default: false, new_branch: false, integration_branch: "ultra/3f2a/integration", tasks: 5, commits: 9, adds: 312, dels: 40, files: 14, tested_on: "a81c0e2d4", token: "tok1" }

test("/land asks the daemon for the prompt; the card is exact, and Enter, n and Esc all answer No", async () => {
  const asked: string[] = []
  let r = await open(110, 30, "/land", { onLandPreview: () => asked.push("preview") })
  await r.press(() => r.view.mockInput.pressEnter())
  await r.close()
  expect(asked).toEqual(["preview"])
  for (const key of ["enter", "n", "esc"]) {
    const answers: boolean[] = []
    r = await open(110, 30, "", { land: info, onLandAnswer: (yes: boolean) => answers.push(yes) })
    const text = await r.shows("Land Ultracode's work onto feat/login?")
    expect(text).toContain("5 tasks, 9 commits, +312 −40 in 14 files. Tests passed on a81c0e2.")
    expect(text).toContain("Your working tree must be clean; koma will fast-forward only.")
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
  let r = await open(110, 30, "", { land: { ...info, target: "main", target_is_default: true }, onLandAnswer: (yes: boolean) => answers.push(yes) })
  const text = await r.shows("Land Ultracode's work onto main?")
  expect(text).toContain("⚠ This fast-forwards main, your default branch. Nothing is pushed.")
  await r.press(() => r.view.mockInput.pressKeys(["y"]))
  await r.close()
  r = await open(110, 30, "", { land: info, onLandAnswer: (yes: boolean) => answers.push(yes) })
  await r.shows("Land Ultracode")
  await r.press(() => r.view.mockInput.pressArrow("right"))
  expect(r.frame()).toContain("▸ [ Yes, land it ]")
  await r.press(() => r.view.mockInput.pressEnter())
  await r.close()
  expect(answers).toEqual([true, true])
})

const ask: TargetAsk = { reason: "", current: "feat/login", default_branch: "main", candidates: ["feat/login", "main", "release/2.4"], repo: true }

test("the ultracode target ask: rows, then the No-default confirm; Enter and Esc set nothing", async () => {
  const picks: [TargetValue | null, boolean][] = []
  const over = { checklist: [], ask, onTarget: (t: TargetValue | null, c: boolean) => picks.push([t, c]) }
  let r = await open(100, 30, "", over)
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
  r = await open(100, 30, "", over)
  await r.shows("Where should this work land?")
  await r.press(() => r.view.mockInput.pressEscape())
  await r.close()
  expect(picks).toEqual([[null, false]])
})

test("picking main shows the default-branch warning, and y sets it with the default-branch confirm", async () => {
  const picks: [TargetValue | null, boolean][] = []
  const r = await open(100, 30, "", { checklist: [], ask, onTarget: (t: TargetValue | null, c: boolean) => picks.push([t, c]) })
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
  const r = await open(100, 30, "", { checklist: [], ask, onTarget: (t: TargetValue | null, c: boolean) => picks.push([t, c]) })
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
  let r = await open(100, 30, "", { checklist: [{ slot: "target_branch", hard: true }] })
  let text = await r.shows("✗ no target · /target")
  await r.close()
  expect(text).toContain("✗ target branch not set · code work waits · /target")
  const picks: unknown[] = []
  r = await open(100, 30, "", { checklist: [], ask: { ...ask, detached: "3f2a91c" }, onTarget: (t: unknown) => picks.push(t) })
  text = await r.shows("detached at 3f2a91c")
  expect(text).not.toContain("[ Yes")
  await r.press(() => r.view.mockInput.pressEscape())
  await r.close()
  expect(picks).toEqual([null])
})

test("/status in the swarm layout shows the checklist rows first", async () => {
  const r = await open(100, 36, "/status")
  await r.press(() => r.view.mockInput.pressEnter())
  const text = await r.shows("Before code work")
  await r.close()
  expect(text).toContain("✓ Target branch")
})
