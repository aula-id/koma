import { expect, test } from "bun:test"
import { testRender } from "@opentui/react/test-utils"
import { act, useState } from "react"
import { RoomView } from "./room.tsx"
import { say } from "./room-turns.ts"
import { answerGoal, cleanupLines, goalCanSet, goalSpec, gitInitSpec, toggleScope } from "./room-goal.ts"
import type { GoalPreview, GoalRepoRow, HelloInfo } from "./room-link.ts"
import { themeFor } from "./theme.ts"

const theme = themeFor("dark")
const hello: HelloInfo = {
  preset: "ultracode", layout: "swarm", lineup_total: 1,
  commands: ["model", "minion", "clear", "status", "budget", "target", "checklist", "lane", "tasks", "land", "leave"],
  lineup: [{ avatar: "chief", role: "chief", display: "Chief", alias: "CF", origin: "preset", order: 0, ink: "accent" }],
}
const panes: any = { lanes: "", swim: "", shelf: "", map: "", table: [], events: [], nowMs: 0 }
const counts = { open: 0, verified: 0, returned: 0, reports: 0 }

const row = (short: string, over: Partial<GoalRepoRow> = {}): GoalRepoRow => ({
  repo: short, short, exists: false, from: "main", base12: "3f2a91c0d4e5", default_branch: false, dirty: false, ok: true, problem: "", ...over,
})
const preview = (over: Partial<GoalPreview> = {}): GoalPreview => ({
  token: "tok1", branch: "feat/x", reason: "Mobile and the gateway first.", by_chief: true,
  rows: [row("player"), row("gateway")],
  available: [{ repo: "player", short: "player" }, { repo: "gateway", short: "gateway" }, { repo: "app", short: "app" }],
  cleanup: null, needs_default_confirm: false, refusal: "", ...over,
})

type View = Awaited<ReturnType<typeof testRender>>
type Calls = { answers: boolean[]; drafts: [string, string[]][] }

function Harness({ goal, calls }: { goal: GoalPreview; calls: Calls }) {
  const [draft, setDraft] = useState("")
  const [open, setOpen] = useState(true)
  return <RoomView theme={theme} lines={[say("you", "do it on player and gateway")]} panes={panes} counts={counts} phase="connected" draft={draft} onDraft={setDraft}
    onSend={() => {}} hello={hello} ultra checklist={[]}
    goal={open ? { preview: goal, onDraft: (b, s) => calls.drafts.push([b, s]), onAnswer: (yes) => { calls.answers.push(yes); setOpen(false) } } : null} />
}
async function mount(goal: GoalPreview, calls: Calls): Promise<View> {
  let view!: View
  await act(async () => { view = await testRender(<Harness goal={goal} calls={calls} />, { width: 120, height: 36 }) })
  return view
}
async function frame(view: View) {
  await act(async () => { await view.renderOnce(); await Bun.sleep(40); await view.renderOnce() })
  return view.captureCharFrame()
}
async function press(view: View, fire: () => unknown) { await act(async () => { await fire(); await Bun.sleep(40) }) }
const fresh = (): Calls => ({ answers: [], drafts: [] })

test("chief_proposal_opens_prefilled_and_y_sends_set_goal_with_token", async () => {
  const calls = fresh()
  const view = await mount(preview(), calls)
  const text = await frame(view)
  expect(text).toContain("Start this goal?")
  expect(text).toContain("Mobile and the gateway first.")
  expect(text).toContain("Branch  feat/x")
  expect(text).toContain("[x] player    new from main @3f2a91c")
  expect(text).toContain("[x] gateway   new from main @3f2a91c")
  expect(text).toContain("do it on player and gateway")
  await press(view, () => view.mockInput.pressKeys(["y"]))
  await act(async () => { await view.dispose() })
  expect(calls.answers).toEqual([true])
  // The answer is the frame: y sets the goal with the overlay's token and the default-branch confirm; no declines.
  const sent: unknown[] = []
  const link = { setGoal: (t: string, c: boolean) => sent.push(["set", t, c]), goalDecline: (t: string) => sent.push(["decline", t]) }
  answerGoal(link, preview({ needs_default_confirm: true }), true)
  answerGoal(link, preview(), false)
  expect(sent).toEqual([["set", "tok1", true], ["decline", "tok1"]])
})

test("enter_esc_send_goal_decline", async () => {
  for (const [name, fire] of [["enter", (v: View) => v.mockInput.pressEnter()], ["esc", (v: View) => v.mockInput.pressEscape()]] as const) {
    const calls = fresh()
    const view = await mount(preview(), calls)
    await frame(view)
    await press(view, () => fire(view))
    await act(async () => { await view.dispose() })
    expect({ name, answers: calls.answers }).toEqual({ name, answers: [false] })
  }
})

test("edit_mode_toggles_repos_and_resends_goal_draft", async () => {
  const calls = fresh()
  const view = await mount(preview(), calls)
  await frame(view)
  await press(view, () => view.mockInput.pressKeys(["e"]))
  let text = await frame(view)
  expect(text).toContain("Space picks a repo")
  expect(text).toContain("[x] app".replace("x", " "))
  // Down to player (untick), down twice more to app (tick), then Enter leaves the editor and asks for a fresh preview.
  await press(view, () => view.mockInput.pressArrow("down"))
  await press(view, () => view.mockInput.pressKeys([" "]))
  await press(view, () => view.mockInput.pressArrow("down"))
  await press(view, () => view.mockInput.pressArrow("down"))
  await press(view, () => view.mockInput.pressKeys([" "]))
  text = await frame(view)
  expect(text).toContain("[ ] player")
  expect(text).toContain("[x] app")
  await press(view, () => view.mockInput.pressEnter())
  await act(async () => { await view.dispose() })
  expect(calls.drafts).toEqual([["feat/x", ["gateway", "app"]]])
  expect(calls.answers).toEqual([])
  expect(toggleScope(["player"], "app", preview().available)).toEqual(["player", "app"])
  expect(toggleScope(["player", "app"], "player", preview().available)).toEqual(["app"])
})

test("a_bad_row_hides_yes", async () => {
  const bad = preview({ rows: [row("player"), row("app", { ok: false, problem: "detached HEAD: switch to a branch in app first" })] })
  expect(goalCanSet(bad)).toBe(false)
  const calls = fresh()
  const view = await mount(bad, calls)
  const text = await frame(view)
  expect(text).toContain("✗ app      detached HEAD: switch to a branch in app first")
  expect(text).not.toContain("[ Yes")
  expect(text).toContain("Enter or Esc = back")
  await press(view, () => view.mockInput.pressKeys(["y"]))
  await act(async () => { await view.dispose() })
  expect(calls.answers).toEqual([])
  // A refusal (a goal in flight) has no Yes either, and no repos is not a goal.
  expect(goalSpec(preview({ refusal: "A goal has work in flight on feat/x." })).yes).toBeNull()
  expect(goalSpec(preview({ rows: [] })).yes).toBeNull()
  expect(goalSpec(preview()).yes).not.toBeNull()
})

test("cleanup_block_lists_everything_and_warns_unmerged", async () => {
  const cleanup = {
    repos: [{ repo: "player", short: "player", worktrees: ["a", "b"], branches: ["ultra/ab12/integration"] }, { repo: "app", short: "app", worktrees: [], branches: ["ultra/ab12/integration"] }],
    tasks: 4, queue: 2, unmerged: ["t3", "integrated, not landed in app"], lanes_with_context: 5, shelf_items: 3,
  }
  const p = preview({ cleanup })
  const text = cleanupLines(p).map((l) => l.text).join("\n")
  expect(text).toContain("The previous goal will be cleaned up first. This deletes:")
  expect(text).toContain("player: 2 worktrees and 1 branch")
  expect(text).toContain("app: 1 branch")
  expect(text).toContain("4 tasks and 2 merge queue entries")
  expect(text).toContain("what 5 agents remember of it")
  expect(text).toContain("3 shelf items")
  expect(text).toContain("⚠ Unmerged work will be deleted: t3, integrated, not landed in app")
  const spec = goalSpec(p)
  expect(spec.title).toBe("Change the goal?")
  expect(spec.yes).toBe("Yes, clean up and start")
  expect(spec.no).toBe("No, not now")
  const calls = fresh()
  const view = await mount(p, calls)
  const shown = await frame(view)
  await act(async () => { await view.dispose() })
  expect(shown).toContain("Change the goal?")
  expect(shown).toContain("Unmerged work will be deleted")
  // No unmerged work: no warning line; no previous goal: no block.
  expect(cleanupLines(preview({ cleanup: { ...cleanup, unmerged: [] } })).some((l) => l.text.startsWith("⚠"))).toBe(false)
  expect(cleanupLines(preview())).toEqual([])
})

test("the git init question is a default-No overlay", () => {
  const spec = gitInitSpec({ token: "g1", dir: ".", path: "/work/kantara", reason: "No repo here yet." })
  expect(spec.title).toBe("Set up git here?")
  expect(spec.lines.map((l) => l.text)).toContain("Run git init in /work/kantara?")
  expect(spec.no).toBe("No, not now")
  expect(spec.yes).toBe("Yes, git init")
})
