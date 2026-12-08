import type { BudgetEdit, BudgetLaneRow, BudgetView, SpendInfo } from "./room-link.ts"

/**
 * The `/budget` panel's data and keys, without any drawing (design §3.11). A draft is the set of cells
 * the user changed and not yet saved: nothing here talks to the daemon, and nothing is saved by it.
 */

export const money = (v: number): string => `$${v.toFixed(2)}`
/** An empty cell reads "—": no limit. */
export const cellText = (v: number | undefined | null): string => v === undefined || v === null ? "—" : money(v)

export type Cell = "soft" | "hard"
/** The key of one editable cell: `all.soft`, `lane:coder-alice.hard`, `live` or `parallel`. */
export type CellKey = string
/** Unsaved cells: a number, or `null` for "cleared". */
export type Drafts = Record<CellKey, number | null>

export type PanelRow =
  | { kind: "all"; id: "all" }
  | { kind: "lane"; id: string; lane: BudgetLaneRow }
  | { kind: "live"; id: "live" }
  | { kind: "parallel"; id: "parallel" }

/** The rows in panel order: all-of, every lane in the window, then the concurrency rows (coding lanes only where the preset has them). */
export function panelRows(view: BudgetView): PanelRow[] {
  const rows: PanelRow[] = [{ kind: "all", id: "all" }]
  for (const lane of view.lanes) rows.push({ kind: "lane", id: lane.avatar, lane })
  rows.push({ kind: "live", id: "live" })
  if (view.concurrency.default_parallel_code !== undefined || view.concurrency.parallel_code !== undefined) rows.push({ kind: "parallel", id: "parallel" })
  return rows
}

/** The cells a row has: limits for money rows, a single value for concurrency rows. */
export function cellsOf(row: PanelRow): (Cell | "value")[] {
  return row.kind === "live" || row.kind === "parallel" ? ["value"] : ["soft", "hard"]
}

export function keyOf(row: PanelRow, cell: Cell | "value"): CellKey {
  if (row.kind === "all") return `all.${cell}`
  if (row.kind === "lane") return `lane:${row.id}.${cell}`
  return row.kind
}

/** What the file holds for a cell now. */
export function savedValue(view: BudgetView, row: PanelRow, cell: Cell | "value"): number | undefined {
  if (row.kind === "all") return cell === "soft" ? view.all.soft : view.all.hard
  if (row.kind === "lane") return cell === "soft" ? row.lane.soft : row.lane.hard
  if (row.kind === "live") return view.concurrency.live === view.concurrency.default_live ? undefined : view.concurrency.live
  const parallel = view.concurrency.parallel_code
  return parallel === view.concurrency.default_parallel_code ? undefined : parallel
}

/** The value a cell shows: the draft when there is one, else what is saved. */
export function shownValue(view: BudgetView, drafts: Drafts, row: PanelRow, cell: Cell | "value"): number | undefined {
  const key = keyOf(row, cell)
  if (key in drafts) return drafts[key] ?? undefined
  return savedValue(view, row, cell)
}

/** Set a draft, or drop it when it says what the file already says. */
export function withDraft(view: BudgetView, drafts: Drafts, row: PanelRow, cell: Cell | "value", value: number | null): Drafts {
  const key = keyOf(row, cell)
  const next = { ...drafts }
  if ((savedValue(view, row, cell) ?? null) === value) delete next[key]
  else next[key] = value
  return next
}

/** The edits a draft stands for, in panel order. */
export function editsOf(view: BudgetView, drafts: Drafts): BudgetEdit[] {
  const out: BudgetEdit[] = []
  for (const row of panelRows(view)) {
    for (const cell of cellsOf(row)) {
      const key = keyOf(row, cell)
      if (!(key in drafts)) continue
      const value = drafts[key] ?? null
      if (row.kind === "all") out.push({ kind: "all", field: cell as Cell, value })
      else if (row.kind === "lane") out.push({ kind: "lane", avatar: row.id, field: cell as Cell, value })
      else out.push({ kind: row.kind, value })
    }
  }
  return out
}

export type Parsed = { ok: true; value: number | null } | { ok: false; error: string }

/** A limit typed in a cell: `2`, `2.5` or `$2.50`. Empty clears it ("no limit"). */
export function parseMoney(text: string): Parsed {
  const t = text.trim().replace(/^\$/, "")
  if (t === "") return { ok: true, value: null }
  if (!/^\d+(\.\d{1,6})?$/.test(t)) return { ok: false, error: "Type an amount in dollars, like 2 or 2.50. Empty means no limit." }
  const value = Number(t)
  if (!(value > 0)) return { ok: false, error: "A limit is more than $0. To have none, clear it (x)." }
  return { ok: true, value }
}

/** A lane count typed in a concurrency cell. Empty goes back to the preset default. */
export function parseCount(text: string): Parsed {
  const t = text.trim()
  if (t === "") return { ok: true, value: null }
  if (!/^\d+$/.test(t)) return { ok: false, error: "Type a whole number of lanes. Empty means the preset default." }
  return { ok: true, value: Number(t) }
}

/** `/budget +5` → 5. `null` when the argument is not a raise. */
export function parseRaise(arg: string): number | null {
  const m = /^\+\s*\$?(\d+(?:\.\d{1,6})?)$/.exec(arg.trim())
  if (!m) return null
  const value = Number(m[1])
  return value > 0 ? value : null
}

/** `41k tokens`, `900 tokens`. */
export function tokensText(tokens: number): string {
  if (tokens >= 1_000_000) return `${(tokens / 1_000_000).toFixed(1)}M tokens`
  if (tokens >= 1000) return `${Math.round(tokens / 1000)}k tokens`
  return `${tokens} tokens`
}

/**
 * A lane's spend. An unpriced model reports no dollars, which is not the same as free, so it reads
 * `spend unknown · 41k tokens` and never `$0.00` (§3.11).
 */
export function laneSpend(lane: Pick<BudgetLaneRow, "spent" | "tokens" | "spend_unknown">): string {
  if (lane.spend_unknown && lane.spent === 0) return `spend unknown · ${tokensText(lane.tokens)}`
  return lane.spend_unknown ? `${money(lane.spent)} + unpriced` : money(lane.spent)
}

/** The all-of total: `$3.12`, or `$3.12 + unpriced` when some spend has no price. */
export function totalSpend(all: { spent: number; unpriced: boolean }): string {
  return all.unpriced ? `${money(all.spent)} + unpriced` : money(all.spent)
}

/** The footnote under the panel, only when it applies. */
export function unpricedNote(view: BudgetView): string {
  const any = view.all.unpriced || view.lanes.some((l) => l.spend_unknown)
  return any ? "Spend shows \"unknown\" for models with no price. USD limits can't protect them; live lanes still bound them." : ""
}

/** The header's spend: `$3.12`, `$3.12/40.00` once a hard limit exists, `$3.12 + unpriced`. Empty before anything is spent and with no limit. */
export function spendLabel(spend: SpendInfo | null | undefined): string {
  if (!spend) return ""
  const used = spend.total.usd
  const unpriced = spend.total.unpriced_calls > 0
  if (used === 0 && !unpriced && spend.hard === undefined) return ""
  const base = money(used)
  if (spend.hard !== undefined) return `${base}/${spend.hard.toFixed(2)}`
  return unpriced ? `${base} + unpriced` : base
}

/** The `/status` rows for spend: the total, then each phase. */
export function spendRows(spend: SpendInfo | null | undefined): string[] {
  if (!spend) return []
  const lines: string[] = []
  const limits = [spend.soft !== undefined ? `soft ${money(spend.soft)}` : "", spend.hard !== undefined ? `hard ${money(spend.hard)}` : ""].filter(Boolean).join(" · ")
  const total = spend.total.unpriced_calls > 0 && spend.total.usd === 0 ? `spend unknown · ${tokensText(spend.total.tokens)}` : spend.total.unpriced_calls > 0 ? `${money(spend.total.usd)} + unpriced` : money(spend.total.usd)
  lines.push(`Spend this goal  ${total}${limits ? `  (${limits})` : "  (no limit)"}`)
  for (const [phase, p] of Object.entries(spend.by_phase)) {
    const value = p.unpriced_calls > 0 && p.usd === 0 ? `spend unknown · ${tokensText(p.tokens)}` : money(p.usd)
    lines.push(`  ${phase.padEnd(14)} ${value}`)
  }
  return lines
}

/** The chief has no hard limit, so that cell says so instead of taking an edit. */
export const CHIEF_HARD = "The chief can't have a hard limit; it is how you recover. Use soft."

/** The first thing wrong with the draft, or "" when it can be saved. */
export function firstError(check: { ok: boolean; errors: { text: string }[] } | null): string {
  return check && !check.ok ? check.errors[0]?.text ?? "That can't be saved." : ""
}

/** The concurrency rows' note beside the value. */
export function concurrencyNote(view: BudgetView, kind: "live" | "parallel"): string {
  const c = view.concurrency
  return kind === "live" ? `(default ${c.default_live} · max ${c.ceiling}, fixed)` : `(default ${c.default_parallel_code ?? c.parallel_code ?? "—"} · ≤ live lanes)`
}

/** The value a concurrency row shows: its draft, else what is in force. */
export function concurrencyValue(view: BudgetView, drafts: Drafts, kind: "live" | "parallel"): number | undefined {
  const key = kind
  if (key in drafts) return drafts[key] ?? (kind === "live" ? view.concurrency.default_live : view.concurrency.default_parallel_code)
  return kind === "live" ? view.concurrency.live : view.concurrency.parallel_code
}
