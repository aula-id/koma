import { expect, test } from "bun:test"
import { NO_GOAL_HEADER, NO_GOAL_ROW, NO_GOAL_STRIP, NO_REPO_CHAT, NO_REPO_STRIP, checklistRows, headerTarget, noGoal, repoCountOf, targetStrip } from "./room-checklist.ts"
import type { ChecklistSlot } from "./room-link.ts"

const empty: ChecklistSlot[] = [{ slot: "target_branch", hard: true }]
const set: ChecklistSlot[] = [{ slot: "target_branch", hard: true, value: { kind: "branch", name: "feat/login" }, set_by: "user" }]

test("the canonical strings are dim and never an error", () => {
  expect(NO_GOAL_HEADER).toBe("· no goal")
  expect(NO_GOAL_STRIP).toBe("no goal yet · tell the chief what to build")
  expect(NO_REPO_STRIP).toBe("no git repo here · the chief can set one up")
})

test("an empty slot shows the dim header, the strip and the row; a set one shows the green header", () => {
  expect(noGoal(empty)).toBe(true)
  expect(headerTarget(empty)).toEqual({ text: "· no goal", tone: "dim" })
  expect(targetStrip(empty)).toBe(NO_GOAL_STRIP)
  expect(checklistRows(empty)).toEqual([NO_GOAL_ROW])
  expect(noGoal(set)).toBe(false)
  expect(headerTarget(set)).toEqual({ text: "✓ goal feat/login", tone: "success" })
  expect(targetStrip(set)).toBeNull()
  expect(checklistRows(set)).toEqual(["✓ Goal branch     feat/login     set by user"])
})

test("a soft empty slot is no goal too", () => {
  expect(targetStrip([{ slot: "target_branch", hard: false }])).toBe(NO_GOAL_STRIP)
})

test("a preset without a goal slot shows no goal header or strip", () => {
  expect(headerTarget([])).toBeNull()
  expect(targetStrip([])).toBeNull()
  expect(noGoal([])).toBe(false)
})

test("a goal that holds code work locks the row, and a workspace or new branch reads plainly", () => {
  expect(checklistRows([{ slot: "target_branch", hard: true, value: { kind: "branch", name: "feat/login" }, locked_by: "w1" }])).toEqual(["✓ Goal branch     feat/login     locked for this goal"])
  expect(headerTarget([{ slot: "target_branch", hard: true, value: { kind: "workspace" } }])?.text).toBe("✓ goal workspace")
  expect(headerTarget([{ slot: "target_branch", hard: true, value: { kind: "new", name: "feat/x", from: "abc" } }])?.text).toBe("✓ goal feat/x (new)")
})

const goalSlot = (scope: string[]): ChecklistSlot[] => [{ slot: "target_branch", hard: true, value: { kind: "goal", name: "feat/x", scope }, set_by: "user" }]

test("header_shows_branch_and_scope_shorts", () => {
  expect(headerTarget(goalSlot(["kantara-gateway", "rpx/kantara-player"]))?.text).toBe("✓ feat/x · kantara-gat…, kantara-pla…")
  expect(headerTarget(goalSlot(["a", "b", "c", "d", "e"]))?.text).toBe("✓ feat/x · a, b, c +2")
  expect(checklistRows(goalSlot(["a", "b"]))[0]).toContain("feat/x · 2 repos")
  // No goal, several repos: the same dim header, and the strip adds the repo count.
  expect(headerTarget(empty)).toEqual({ text: NO_GOAL_HEADER, tone: "dim" })
  expect(targetStrip(empty, 3)).toBe(`${NO_GOAL_STRIP} · 3 repos`)
})

test("single_repo_no_goal_header_and_strip", () => {
  expect(headerTarget(goalSlot(["."]))?.text).toBe("✓ goal feat/x")
  expect(headerTarget(empty)).toEqual({ text: NO_GOAL_HEADER, tone: "dim" })
  expect(targetStrip(empty, 1)).toBe(NO_GOAL_STRIP)
  expect(targetStrip(empty)).toBe(NO_GOAL_STRIP)
})

test("no repo at all says so, dim", () => {
  expect(targetStrip(empty, 0, true)).toBe(NO_REPO_STRIP)
  // A known repo count wins over a stale no-repo flag.
  expect(targetStrip(empty, 2, true)).toBe(`${NO_GOAL_STRIP} · 2 repos`)
})

test("repoCountOf takes the swarm status first", () => {
  const repos = [{ repo: "a" }, { repo: "b" }]
  expect(repoCountOf({ repos }, 0)).toBe(2)
  expect(repoCountOf({ repos }, 5)).toBe(2)
  expect(repoCountOf({}, 3)).toBe(3)
  expect(repoCountOf(undefined, 0)).toBe(0)
})

test("the empty goal row fits several repos and no repo, and one repo reads plainly", () => {
  expect(checklistRows(empty, 3)).toEqual(["No goal yet. Tell the chief what to build and in which repos."])
  expect(checklistRows(empty, 0, true)).toEqual([NO_REPO_CHAT])
  expect(NO_REPO_CHAT).toBe("No git repo here. The chief can set one up.")
  expect(checklistRows(empty, 1)).toEqual([NO_GOAL_ROW])
  expect(checklistRows(empty)).toEqual([NO_GOAL_ROW])
})
