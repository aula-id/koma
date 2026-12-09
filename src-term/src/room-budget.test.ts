import { expect, test } from "bun:test"
import { editsOf, laneSpend, panelRows, parseCount, parseMoney, parseRaise, spendLabel, totalSpend, withDraft } from "./room-budget.ts"
import type { BudgetView } from "./room-link.ts"

const view: BudgetView = {
  preset: "casual", preset_display: "Casual",
  all: { soft: 20, spent: 3.12, unpriced: true },
  lanes: [
    { avatar: "chief", display: "Chief", origin: "preset", spent: 1, tokens: 10, spend_unknown: false, no_hard: true },
    { avatar: "coder", display: "Coder", origin: "preset", hard: 5, spent: 0, tokens: 41000, spend_unknown: true, no_hard: false },
  ],
  lanes_total: 2,
  concurrency: { live: 3, parallel_code: 1, default_live: 3, default_parallel_code: 1, ceiling: 16 },
  goal_extra: 0, revision: "r1",
}

test("money and count cells parse; empty clears", () => {
  expect(parseMoney("$2.50")).toEqual({ ok: true, value: 2.5 })
  expect(parseMoney("")).toEqual({ ok: true, value: null })
  expect(parseMoney("0").ok).toBe(false)
  expect(parseMoney("abc").ok).toBe(false)
  expect(parseCount("4")).toEqual({ ok: true, value: 4 })
  expect(parseCount("x").ok).toBe(false)
  expect(parseRaise("+5")).toBe(5)
  expect(parseRaise("5")).toBeNull()
})

test("unpriced spend reads unknown, never $0.00", () => {
  expect(laneSpend(view.lanes[1]!)).toBe("spend unknown · 41k tokens")
  expect(totalSpend(view.all)).toBe("$3.12 + unpriced")
})

test("drafts become edits in panel order and drop when they match the file", () => {
  const rows = panelRows(view)
  expect(rows.map((r) => r.id)).toEqual(["all", "chief", "coder", "live", "parallel"])
  let d = withDraft(view, {}, rows[2]!, "hard", 8)
  d = withDraft(view, d, rows[0]!, "soft", null)
  expect(editsOf(view, d)).toEqual([{ kind: "all", field: "soft", value: null }, { kind: "lane", avatar: "coder", field: "hard", value: 8 }])
  expect(withDraft(view, d, rows[2]!, "hard", 5)).toEqual({ "all.soft": null })
})

test("the header spend shows the hard limit once there is one", () => {
  expect(spendLabel(null)).toBe("")
  const t = { usd: 3.12, tokens: 0, unpriced_calls: 0 }
  expect(spendLabel({ total: t, by_phase: {} })).toBe("$3.12")
  expect(spendLabel({ total: t, by_phase: {}, hard: 40 })).toBe("$3.12/40.00")
})
