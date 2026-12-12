import type { LaneInfo, LandDryRun, RepoLandRow, SwarmStatus, SwarmTask } from "./room-link.ts"
import type { Tone } from "./room-status.ts"
import type { OverlayLine, OverlaySpec } from "./room-overlay.ts"

/**
 * The ultracode (swarm) layout's words, as plain data: what a task's phase reads as, the goal box's
 * rows, and the land report. Everything here is a pure function of the wire frames.
 * The agents and changes boxes are in room-agents.ts.
 */

const SPIN = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"]
export const spinGlyph = (tick: number) => SPIN[tick % SPIN.length]!

/** What a task's phase reads as on its author's tile and in the queue line. */
export function taskMark(task: SwarmTask): { glyph: string; text: string; tone: Tone } {
  switch (task.phase) {
    case "queued": return { glyph: "◷", text: `queued: ${task.id}`, tone: "dim" }
    case "coding": return { glyph: "●", text: "coding", tone: "info" }
    case "rework": return { glyph: "↺", text: `rework r${task.round}`, tone: "warn" }
    case "review": return { glyph: "◐", text: "review", tone: "info" }
    case "review_passed": return { glyph: "✓", text: "review passed", tone: "success" }
    case "testing": return { glyph: "◐", text: "test", tone: "info" }
    case "merge_ready": return { glyph: "✓", text: "ready to merge", tone: "success" }
    case "merging": return { glyph: "◐", text: "merging", tone: "info" }
    case "conflict": return { glyph: "!", text: "merge conflict", tone: "warn" }
    case "integrated": return { glyph: "✓", text: "merged", tone: "success" }
    case "dropped": return { glyph: "✕", text: "dropped", tone: "dim" }
    case "blocked": return { glyph: "✕", text: "blocked", tone: "error" }
    default: return { glyph: "○", text: task.phase, tone: "dim" }
  }
}


/** The short word for a task's state in the agents box and the goal box: `code`, `fix`, `review`, `ready`. */
export function taskWord(task: SwarmTask): string {
  if (task.held) return "held"
  switch (task.phase) {
    case "queued": return "wait"
    case "coding": return "code"
    case "rework": return "fix"
    case "review": return "review"
    case "review_passed": return "ok"
    case "testing": return "test"
    case "merge_ready": return "ready"
    case "merging": return "merge"
    case "conflict": return "conflict"
    case "integrated": return "done"
    default: return task.phase
  }
}

/** The goal box's phase rows: `plan ✓`, `fan-out 3/5`, `review 1`, `test ○`, `integrate 1/5`. */
export function phaseRows(swarm: SwarmStatus | undefined): { label: string; value: string; tone: Tone | "fg" }[] {
  const c = swarm?.counts
  if (!swarm || !c || c.total === 0) {
    return [["plan", swarm ? "●" : "○"], ["fan-out", "○"], ["review", "○"], ["test", "○"], ["integrate", "○"]].map(([label, value]) => ({ label: label!, value: value!, tone: "dim" as const }))
  }
  const started = c.total - c.queued - (c.blocked ?? 0)
  // A stage is done (✓) when nothing is still waiting before it and something went past it.
  const stage = (n: number, earlier: number, later: number) => (n > 0 ? String(n) : earlier === 0 && later > 0 ? "✓" : "○")
  const fan = c.queued + (c.blocked ?? 0) + c.coding > 0 ? `${started}/${c.total}` : "✓"
  const rows: [string, string][] = [
    ["plan", "✓"],
    ["fan-out", fan],
    ["review", stage(c.review, c.queued + (c.blocked ?? 0) + c.coding, c.test + c.merge + c.integrated)],
    ["test", stage(c.test, c.queued + (c.blocked ?? 0) + c.coding + c.review, c.merge + c.integrated)],
    ["integrate", swarm.phase === "landed" ? "landed ✓" : `${c.integrated}/${c.total - c.dropped}`],
  ]
  return rows.map(([label, value]) => ({ label, value, tone: value === "✓" || value === "landed ✓" ? "success" as const : value === "○" ? "dim" as const : "fg" as const }))
}

export type GoalRow = { text: string; tone: Tone | "fg" }

/** How many scouting runs are going right now. */
export const scoutingNow = (swarm: SwarmStatus | undefined): number => (swarm?.scouts ?? []).filter((s) => s.status === "running").length

/**
 * What is happening, as counted words: `3 coding`, `1 in review`, `2 scouting`. Empty when nothing is
 * in flight. This is the 'running' line under the composer.
 */
export function activityParts(swarm: SwarmStatus | undefined): string[] {
  const c = swarm?.counts
  const out: string[] = []
  if (c?.coding) out.push(`${c.coding} coding`)
  if (c?.review) out.push(`${c.review} in review`)
  if (c?.test) out.push(`${c.test} testing`)
  if (c?.merge) out.push(`${c.merge} merging`)
  const scouting = scoutingNow(swarm)
  if (scouting) out.push(`${scouting} scouting`)
  return out
}

/**
 * The goal box's first rows: what is in flight per phase (`coding 3 · review 1 · integrated 2/7`),
 * packed into rows of at most `inner` characters, with `scouting N` on top while scouts run.
 */
export function countRows(swarm: SwarmStatus | undefined, inner: number): GoalRow[] {
  if (!swarm) return []
  const c = swarm.counts
  const rows: GoalRow[] = []
  const scouting = scoutingNow(swarm)
  if (scouting) rows.push({ text: `scouting ${scouting}`, tone: "info" })
  const parts: string[] = []
  const blocked = c.blocked ?? 0
  if (blocked) parts.push(`blocked ${blocked}`)
  if (c.queued) parts.push(`queued ${c.queued}`)
  if (c.coding) parts.push(`coding ${c.coding}`)
  if (c.review) parts.push(`review ${c.review}`)
  if (c.test) parts.push(`test ${c.test}`)
  if (c.merge) parts.push(`merge ${c.merge}`)
  if (c.total) parts.push(`integrated ${c.integrated}/${c.total - c.dropped}`)
  // A row that carries the blocked count reads in the error tone.
  const toneOf = (text: string): Tone | "fg" => (text.startsWith("blocked ") ? "error" : "fg")
  let row = ""
  for (const part of parts) {
    const next = row ? `${row} · ${part}` : part
    if (row && [...next].length > inner) { rows.push({ text: row, tone: toneOf(row) }); row = part } else row = next
  }
  if (row) rows.push({ text: row, tone: toneOf(row) })
  return rows
}

/**
 * The one dim line about the machine's build load: `load · builds 2/2 · 1 waiting · 3.1 GB free`, in
 * shorter words when the box is narrow. `warn` tone while memory is low. Undefined when the daemon sends no load.
 */
export function loadRow(swarm: SwarmStatus | undefined, inner: number): GoalRow | undefined {
  const r = swarm?.resources
  if (!r) return undefined
  const free = r.mem_available_gb > 0 ? r.mem_available_gb.toFixed(1) : ""
  const wait = (word: string) => (r.waiting > 0 ? [`${r.waiting} ${word}`] : [])
  const variants = [
    ["load", `builds ${r.busy}/${r.slots}`, ...wait("waiting"), ...(free ? [`${free} GB free`] : [])],
    [`builds ${r.busy}/${r.slots}`, ...wait("wait"), ...(free ? [`${free} GB`] : [])],
    [`${r.busy}/${r.slots} builds`, ...(free ? [`${free}G`] : [])],
  ].map((v) => v.join(" · "))
  const text = variants.find((v) => [...v].length <= inner) ?? clipText(variants[2]!, inner)
  return { text, tone: r.low ? "warn" : "dim" }
}

const clipText = (text: string, max: number) => ([...text].length <= max ? text : `${[...text].slice(0, Math.max(1, max - 1)).join("")}…`)

const who = (owner: string) => owner.replace(/^code(?:r)?-/, "") || "—"

/** The width of the goal box's status column: the longest state word, so a word is never cut. */
export const STATUS_W = 10

/** A task's state word in the goal box's task list: `queued`, `coding`, `review`, `testing`, `merging`, `integrated`, `blocked`. */
export function stateWord(task: SwarmTask): string {
  if (task.held) return "held"
  switch (task.phase) {
    case "rework": return "rework"
    case "review_passed": return "review"
    case "merge_ready": return "ready"
    default: return task.phase.length > STATUS_W ? task.phase.slice(0, STATUS_W) : task.phase
  }
}

const stateTone = (task: SwarmTask): Tone | "fg" => (task.held ? "warn" : task.phase === "queued" ? "dim" : taskMark(task).tone)

/** One row of the task list: the name (cut with … first), the owner, then the state word right-aligned in a fixed column. */
function taskLine(task: SwarmTask, inner: number, ownerW: number): GoalRow {
  const room = Math.max(1, inner - STATUS_W - 1 - (ownerW ? ownerW + 1 : 0))
  const name = clipText(`${task.id} ${task.title}`.trim(), room).padEnd(room)
  const owner = ownerW ? ` ${clipText(who(task.owner), ownerW).padEnd(ownerW)}` : ""
  return { text: `${name}${owner} ${stateWord(task).padStart(STATUS_W)}`, tone: stateTone(task) }
}

/**
 * Everything the goal box scrolls: the phases, a blank row, then one `tasks` list in plan order with
 * every task's state (dropped tasks are left out). At most one row per task of the window.
 */
export function goalRows(swarm: SwarmStatus | undefined, inner = 21, limits = ""): GoalRow[] {
  const pad = (a: string, b: string) => `${a.padEnd(10)}${b}`
  const load = loadRow(swarm, inner)
  const counts = [...countRows(swarm, inner), ...(load ? [load] : []), ...(limits ? [{ text: clipText(limits, inner), tone: "dim" as const }] : [])]
  const rows: GoalRow[] = counts.length ? [...counts, { text: "", tone: "dim" }] : []
  rows.push(...phaseRows(swarm).map((p): GoalRow => ({ text: pad(p.label, p.value), tone: p.tone === "fg" ? "fg" : p.tone })))
  if (!swarm) return rows
  rows.push({ text: "", tone: "dim" }, { text: "tasks", tone: "dim" })
  const shown = swarm.tasks.filter((t) => t.phase !== "dropped")
  const rest = inner - STATUS_W - 1
  const ownerW = Math.min(8, Math.floor(rest / 3), Math.max(0, ...shown.map((t) => [...who(t.owner)].length)))
  for (const t of shown) rows.push(taskLine(t, inner, ownerW))
  if (swarm.task_count > swarm.tasks.length) rows.push({ text: `… ${swarm.task_count - swarm.tasks.length} more`, tone: "dim" })
  return rows
}

// ---- the land report (§8.7) ----

const plural = (n: number, one: string, many = `${one}s`) => `${n} ${n === 1 ? one : many}`

/** The land confirm's copy: the dry run's report above the buttons. No is the default everywhere. */
export function landCard(dry: LandDryRun): { title: string; lines: string[]; verdict: string; no: string; yes: string; keys: string; canLand: boolean } {
  const lines = [
    `${dry.target}${dry.new_branch ? " (new)" : dry.target_tip ? ` @ ${dry.target_tip.slice(0, 7)}` : ""}  ←  ${dry.integration_branch}${dry.integration_head ? ` @ ${dry.integration_head.slice(0, 7)}` : ""}`,
    `Moves    ${plural(dry.tasks, "task")}, ${plural(dry.commits, "commit")}, +${dry.adds} −${dry.dels} in ${plural(dry.files, "file")}`,
    `Fast-forward  ${dry.ff_possible ? "possible" : "not possible: the branch moved on"}`,
    `Tests    ${dry.tests_fresh ? "fresh on the integration head" : `not fresh${dry.tests_note ? `: ${dry.tests_note}` : ""}`}`,
    `Tree     ${dry.tree_clean ? "clean" : "has uncommitted changes"}`,
    "All repos land together, or none do.",
  ]
  if (dry.unfinished.length) lines.push(`Unfinished  ${dry.unfinished.join(", ")} will not be part of this land`)
  if (dry.default_branch) lines.push(`⚠ ${dry.target} is your default branch. Landing moves it. Nothing is pushed.`)
  return {
    title: `Land the work onto ${dry.target}?`,
    lines,
    verdict: dry.would_land ? "Would land." : `Would refuse: ${dry.refusal || "nothing to land"}`,
    no: `No, keep it on ${dry.integration_branch}`,
    yes: "Yes, land it",
    keys: dry.would_land ? "Enter = No · y = Yes · Esc = No" : "Enter or Esc = back",
    canLand: dry.would_land && Boolean(dry.token),
  }
}

/** One touched repo of a land, in the user's words: `✓ player   3 tasks · +120 −4 · tests ✓ · ff ✓` or `✗ app   why not`. */
export function repoLandLine(row: RepoLandRow, width: number): string {
  const name = row.short.padEnd(width)
  if (row.landed) return `✓ ${name}   landed already`
  if (!row.ok) return `✗ ${name}   ${row.problems[0] || "cannot land"}`
  return `✓ ${name}   ${plural(row.tasks, "task")} · +${row.adds} −${row.dels} · tests ${row.tests_fresh ? "✓" : "✗"} · ff ${row.ff_possible ? "✓" : "✗"}`
}

/** True when every repo of a land is ready (a land with one repo has no rows and reads the dry run itself). */
export const landReposReady = (dry: LandDryRun): boolean => (dry.repos ?? []).every((r) => r.ok || r.landed)

/** The land card as an overlay: the report, the verdict, then No and Yes (or only Back when it would refuse). */
export function landSpec(dry: LandDryRun, summary = ""): OverlaySpec {
  const spec = landSpecOf(dry)
  const said = wrapSummary(summary)
  if (!said.length) return spec
  // The chief's offer: what the goal delivered, above the report.
  return { ...spec, lines: [...said.map((text): OverlayLine => ({ text })), { text: "" }, ...spec.lines] }
}

/** What a land-offer frame does to the offer the screen holds (`current` is its token, "" for none): open it, ignore a resend of the same one, or close it. */
export function landOfferStep(current: string, frame: { type: "land_offer"; token: string } | { type: "land_offer_closed"; token: string }): "open" | "keep" | "close" | "ignore" {
  if (frame.type === "land_offer") return current === frame.token ? "keep" : "open"
  return current && (!frame.token || current === frame.token) ? "close" : "ignore"
}

/** What a land-offer frame does to the offer the screen holds: the offer after it, and whether to ask the daemon for the dry run now. */
export function reduceOffer(current: { token: string; summary: string } | null, frame: { type: "land_offer"; token: string; summary: string } | { type: "land_offer_closed"; token: string }): { offer: { token: string; summary: string } | null; askDry: boolean } {
  const step = landOfferStep(current?.token ?? "", frame)
  if (step === "open" && frame.type === "land_offer") return { offer: { token: frame.token, summary: frame.summary }, askDry: true }
  if (step === "close") return { offer: null, askDry: false }
  return { offer: current, askDry: false }
}

/** The chief's summary wrapped to the overlay (it does not wrap itself), at most four lines. */
export function wrapSummary(text: string, width = 76, max = 4): string[] {
  const out: string[] = []
  let line = ""
  for (const word of text.split(/\s+/).filter(Boolean)) {
    if (line && line.length + 1 + word.length > width) { out.push(line); line = word } else line = line ? `${line} ${word}` : word
  }
  if (line) out.push(line)
  if (out.length <= max) return out
  const kept = out.slice(0, max)
  kept[max - 1] = `${kept[max - 1]!.slice(0, width - 1)}…`
  return kept
}

function landSpecOf(dry: LandDryRun): OverlaySpec {
  const repos = dry.repos ?? []
  // Several repos: one row each, and no Yes while any row is red (nothing lands until every repo is ready).
  if (repos.length > 0) return landSpecRepos(dry, repos)
  const card = landCard(dry)
  return {
    title: card.title,
    lines: [
      ...card.lines.map((text): OverlayLine => ({ text, tone: text.startsWith("⚠") ? "warn" : "fg" })),
      { text: "" },
      { text: card.verdict, tone: dry.would_land ? "success" : "error" },
    ],
    no: card.canLand ? card.no : "Back",
    yes: card.canLand ? card.yes : null,
    keys: card.canLand ? card.keys : undefined,
  }
}

function landSpecRepos(dry: LandDryRun, repos: RepoLandRow[]): OverlaySpec {
  const ready = landReposReady(dry)
  const can = ready && dry.would_land && Boolean(dry.token)
  const width = Math.min(16, Math.max(4, ...repos.map((r) => r.short.length)))
  const lines: OverlayLine[] = [
    { text: `${dry.target}${dry.new_branch ? " (new)" : ""}  ←  each repo's ${dry.integration_branch ? "ultra branch" : "work"}` },
    ...repos.map((r): OverlayLine => ({ text: repoLandLine(r, width), tone: r.ok || r.landed ? "fg" : "error" })),
  ]
  if (dry.unfinished.length) lines.push({ text: `Unfinished  ${dry.unfinished.join(", ")} will not be part of this land` })
  lines.push({ text: "All repos land together, or none do." })
  for (const r of repos) if (r.default_branch && r.ok) lines.push({ text: `⚠ ${dry.target} is the default branch of ${r.short}. Landing moves it. Nothing is pushed.`, tone: "warn" })
  lines.push({ text: "" })
  lines.push(can
    ? { text: "Would land in every repo above.", tone: "success" }
    : { text: ready ? `Would refuse: ${dry.refusal || "nothing to land"}` : "Nothing lands until every repo is ready.", tone: "error" })
  return {
    title: `Land the work onto ${dry.target}?`,
    lines,
    no: can ? "No, keep it on the ultra branches" : "Back",
    yes: can ? "Yes, land it" : null,
    keys: can ? "Enter = No · y = Yes · Esc = No" : undefined,
  }
}

/** The avatar a `/lane <name>` means: by id, alias or display name, or the id without its `coder-` style prefix. */
export function findLane(rows: LaneInfo[], wanted: string): string {
  const w = wanted.toLowerCase().replace(/^@/, "")
  const row = rows.find((r) => r.avatar.toLowerCase() === w)
    ?? rows.find((r) => r.alias.toLowerCase() === w || r.display.toLowerCase() === w)
    ?? rows.find((r) => r.avatar.toLowerCase().endsWith(`-${w}`))
  return row?.avatar ?? ""
}
