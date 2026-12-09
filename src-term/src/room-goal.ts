import type { GitInitAsk, GoalPreview, GoalRepoRow, RoomLink } from "./room-link.ts"
import type { OverlayLine, OverlaySpec } from "./room-overlay.ts"

/**
 * The goal overlay as plain data (spec section 2): what the user sees when the chief proposes a goal,
 * when they type `/target`, or when a new goal replaces an old one. Pure functions of the daemon's `goal_proposal`.
 */

const plural = (n: number, one: string, many = `${one}s`) => `${n} ${n === 1 ? one : many}`

/** The longest repo name shown in a row. */
export const SHORT_MAX = 16

/** One repo's row. `[x] kantara-player   new from main @3f2a91c`, or `✗ kantara-app   why not`. */
export function goalRowText(row: GoalRepoRow, width: number): string {
  const name = row.short.length > width ? `…${row.short.slice(row.short.length - width + 1)}` : row.short
  if (!row.ok) return `✗ ${name.padEnd(width)}   ${row.problem || "not ready"}`
  const at = row.base12 ? ` @${row.base12.slice(0, 7)}` : ""
  const from = row.exists ? `existing branch${at}` : `new from ${row.from || "HEAD"}${at}`
  return `[x] ${name.padEnd(width)}   ${from}`
}

/** True when the overlay may offer a Yes: no refusal, a repo or more, and every row ok. */
export function goalCanSet(preview: GoalPreview): boolean {
  return !preview.refusal && preview.rows.length > 0 && preview.rows.every((r) => r.ok)
}

/** The cleanup block: everything the previous goal loses when the user says yes. */
export function cleanupLines(preview: GoalPreview): OverlayLine[] {
  const c = preview.cleanup
  if (!c) return []
  const out: OverlayLine[] = [{ text: "" }, { text: "The previous goal will be cleaned up first. This deletes:", tone: "warn" }]
  for (const repo of c.repos) {
    const parts = [
      repo.worktrees.length ? plural(repo.worktrees.length, "worktree") : "",
      repo.branches.length ? plural(repo.branches.length, "branch", "branches") : "",
    ].filter(Boolean)
    if (parts.length) out.push({ text: `  ${repo.short}: ${parts.join(" and ")}` })
  }
  if (c.tasks || c.queue) out.push({ text: `  ${plural(c.tasks, "task")} and ${plural(c.queue, "merge queue entry", "merge queue entries")}` })
  if (c.lanes_with_context) out.push({ text: `  what ${plural(c.lanes_with_context, "agent")} remember${c.lanes_with_context === 1 ? "s" : ""} of it (the screen keeps its scrollback)` })
  if (c.shelf_items) out.push({ text: `  ${plural(c.shelf_items, "shelf item")}` })
  if (c.unmerged.length) {
    out.push({ text: `⚠ Unmerged work will be deleted: ${c.unmerged.join(", ")}`, tone: "warn" })
  }
  return out
}

/** The overlay's copy for a proposal. */
export function goalSpec(preview: GoalPreview): OverlaySpec {
  const can = goalCanSet(preview)
  const width = Math.min(SHORT_MAX, Math.max(4, ...preview.rows.map((r) => r.short.length)))
  const lines: OverlayLine[] = []
  if (preview.reason) lines.push({ text: preview.reason })
  lines.push({ text: `Branch  ${preview.branch || "(not set)"}` })
  if (preview.rows.length === 0) lines.push({ text: "No repo picked yet. Press e to pick.", tone: "warn" })
  for (const row of preview.rows) lines.push({ text: goalRowText(row, width), tone: row.ok ? "fg" : "error" })
  for (const row of preview.rows) {
    if (row.ok && row.dirty) lines.push({ text: `⚠ Uncommitted changes in ${row.short} are not carried into the worktrees.`, tone: "warn" })
  }
  for (const row of preview.rows) {
    if (row.ok && row.default_branch) lines.push({ text: `⚠ ${preview.branch} is the default branch of ${row.short}. Nothing is pushed.`, tone: "warn" })
  }
  if (preview.refusal) lines.push({ text: preview.refusal, tone: "error" })
  lines.push(...cleanupLines(preview))
  return {
    title: preview.cleanup ? "Change the goal?" : "Start this goal?",
    lines,
    no: can ? "No, not now" : "Back",
    yes: can ? (preview.cleanup ? "Yes, clean up and start" : "Yes, start it") : null,
    keys: can ? "Enter = No · y = Yes · Esc = No · e = edit" : "Enter or Esc = back · e = edit",
  }
}

// ---- edit mode ----

export type GoalDraft = { branch: string; scope: string[] }

/** The draft an edit starts from: the proposal's branch and the repos of its rows. */
export function draftOf(preview: GoalPreview): GoalDraft {
  return { branch: preview.branch, scope: preview.rows.map((r) => r.repo) }
}

/** The scope with `repo` added or removed, always in the order of `available`. */
export function toggleScope(scope: string[], repo: string, available: GoalPreview["available"]): string[] {
  const next = new Set(scope)
  if (next.has(repo)) next.delete(repo)
  else next.add(repo)
  return available.map((a) => a.repo).filter((id) => next.has(id))
}

/** The editor's rows under the lines: the branch, then one checkbox per repo. `at` 0 is the branch. */
export function editRows(preview: GoalPreview, draft: GoalDraft, at: number): { text: string; on: boolean }[] {
  const rows = [{ text: `${at === 0 ? "▸" : " "} Branch  ${draft.branch || "(type a name)"}`, on: at === 0 }]
  preview.available.forEach((a, i) => {
    rows.push({ text: `${at === i + 1 ? "▸" : " "} [${draft.scope.includes(a.repo) ? "x" : " "}] ${a.short}`, on: at === i + 1 })
  })
  return rows
}

/** The key hint while editing. */
export const EDIT_KEYS = "↑/↓ move · Space picks a repo · Enter = done · Esc = done"

/** The git-init question: a plain yes/no, default No. Only the user's yes runs `git init`. */
export function gitInitSpec(ask: GitInitAsk): OverlaySpec {
  return {
    title: "Set up git here?",
    lines: [
      ...(ask.reason ? [{ text: ask.reason }] : []),
      { text: `Run git init in ${ask.path || ask.dir}?` },
      { text: "This makes the folder a git repository. It changes nothing else.", tone: "dim" as const },
    ],
    no: "No, not now",
    yes: "Yes, git init",
  }
}

/** The user's answer to the goal overlay as the frame it sends: `y` is `set_goal` with the overlay's token, anything else `goal_decline`. */
export function answerGoal(link: Pick<RoomLink, "setGoal" | "goalDecline"> | null | undefined, preview: GoalPreview, yes: boolean): void {
  if (yes) link?.setGoal(preview.token, preview.needs_default_confirm)
  else link?.goalDecline(preview.token)
}
