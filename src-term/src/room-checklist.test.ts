import { expect, test } from "bun:test"
import { NO_TARGET_HEADER, NO_TARGET_ROW, NO_TARGET_STRIP, checklistRows, headerTarget, targetEmpty, targetStrip } from "./room-checklist.ts"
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
