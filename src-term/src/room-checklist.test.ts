import { expect, test } from "bun:test"
import { NO_GOAL_HEADER, NO_GOAL_STRIP, NO_TARGET_HEADER, NO_TARGET_ROW, NO_TARGET_STRIP, checklistRows, headerTarget, repoCountOf, targetEmpty, targetStrip } from "./room-checklist.ts"
import type { ChecklistSlot, TargetAsk } from "./room-link.ts"

const empty: ChecklistSlot[] = [{ slot: "target_branch", hard: true }]
const set: ChecklistSlot[] = [{ slot: "target_branch", hard: true, value: { kind: "branch", name: "feat/login" }, set_by: "user" }]
const ask: TargetAsk = { reason: "", current: "feat/login", default_branch: "main", candidates: ["feat/login", "main"], repo: true }

test("the canonical strings are exactly the doc's", () => {
  expect(NO_TARGET_HEADER).toBe("✗ no target · /target")
  expect(NO_TARGET_STRIP).toBe("✗ target branch not set · code work waits · /target")
  expect(NO_TARGET_ROW).toBe("✗ Target branch   not set        required · code work waits")
})

test("an empty hard slot shows the red header, the strip and the row; a set one shows the green header", () => {
  expect(targetEmpty(empty)).toBe(true)
  expect(headerTarget(empty)).toEqual({ text: "✗ no target · /target", tone: "error" })
  expect(targetStrip(empty)).toBe(NO_TARGET_STRIP)
  expect(checklistRows(empty)).toEqual([NO_TARGET_ROW])
  expect(targetEmpty(set)).toBe(false)
  expect(headerTarget(set)).toEqual({ text: "✓ target feat/login", tone: "success" })
  expect(targetStrip(set)).toBeNull()
  expect(checklistRows(set)).toEqual(["✓ Target branch   feat/login     set by user"])
})

test("a preset without a target slot shows no target header or strip", () => {
  expect(headerTarget([])).toBeNull()
  expect(targetStrip([])).toBeNull()
  expect(targetEmpty([])).toBe(false)
})

test("a goal that holds code work locks the row, and a workspace or new branch reads plainly", () => {
  expect(checklistRows([{ slot: "target_branch", hard: true, value: { kind: "branch", name: "feat/login" }, locked_by: "w1" }])).toEqual(["✓ Target branch   feat/login     locked for this goal"])
  expect(headerTarget([{ slot: "target_branch", hard: true, value: { kind: "workspace" } }])?.text).toBe("✓ target workspace")
  expect(headerTarget([{ slot: "target_branch", hard: true, value: { kind: "new", name: "feat/x", from: "abc" } }])?.text).toBe("✓ target feat/x (new)")
})

const goalSlot = (scope: string[]): ChecklistSlot[] => [{ slot: "target_branch", hard: true, value: { kind: "goal", name: "feat/x", scope }, set_by: "user" }]

test("header_shows_branch_and_scope_shorts", () => {
  expect(headerTarget(goalSlot(["kantara-gateway", "rpx/kantara-player"]))?.text).toBe("✓ feat/x · kantara-gat…, kantara-pla…")
  expect(headerTarget(goalSlot(["a", "b", "c", "d", "e"]))?.text).toBe("✓ feat/x · a, b, c +2")
  expect(checklistRows(goalSlot(["a", "b"]))[0]).toContain("feat/x · 2 repos")
  // With several repos and no goal the words say goal, not branch.
  expect(headerTarget(empty, 3)).toEqual({ text: NO_GOAL_HEADER, tone: "error" })
  expect(targetStrip(empty, 3)).toBe(NO_GOAL_STRIP)
})

test("single_repo_header_unchanged", () => {
  expect(headerTarget(goalSlot(["."]))?.text).toBe("✓ target feat/x")
  expect(headerTarget(empty)).toEqual({ text: NO_TARGET_HEADER, tone: "error" })
  expect(headerTarget(empty, 1)).toEqual({ text: NO_TARGET_HEADER, tone: "error" })
  expect(targetStrip(empty, 1)).toBe(NO_TARGET_STRIP)
  expect(targetStrip(empty)).toBe(NO_TARGET_STRIP)
})

test("repoCountOf takes the swarm status first", () => {
  const repos = [{ repo: "a" }, { repo: "b" }]
  expect(repoCountOf({ repos }, 0)).toBe(2)
  expect(repoCountOf({ repos }, 5)).toBe(2)
  expect(repoCountOf({}, 3)).toBe(3)
  expect(repoCountOf(undefined, 0)).toBe(0)
})

test("the empty goal row fits several repos and no repo, and one repo is unchanged", () => {
  expect(checklistRows(empty, 3)).toEqual(["No goal yet. Tell the chief what to build and in which repos."])
  expect(checklistRows(empty, 0, true)).toEqual(["No git repository here. The chief can help you set one up."])
  expect(checklistRows(empty, 1)).toEqual([NO_TARGET_ROW])
  expect(checklistRows(empty)).toEqual([NO_TARGET_ROW])
})
