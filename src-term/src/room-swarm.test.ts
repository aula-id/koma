import { expect, test } from "bun:test"
import type { LaneInfo, LandDryRun, RepoLandRow, SwarmStatus, SwarmTask } from "./room-link.ts"
import { activityParts, countRows, findLane, goalRows, loadRow, landCard, landOfferStep, landSpec, reduceOffer, wrapSummary, phaseRows, taskMark, taskWord } from "./room-swarm.ts"

const lane = (avatar: string, over: Partial<LaneInfo> = {}): LaneInfo => ({
  avatar, display: avatar, alias: avatar.slice(-2).toUpperCase(), role: "coder", lane: "work", phase: "idle", task: "", started_ms: 0, last_event_ms: 0, steps: 0, last_tool: "", error: "", ...over,
})
const task = (id: string, phase: string, owner = "", over: Partial<SwarmTask> = {}): SwarmTask => ({ id, title: `title ${id}`, phase, owner, adds: 0, dels: 0, files: 0, round: 0, ...over })
const counts = (over: Partial<SwarmStatus["counts"]> = {}) => ({ total: 0, queued: 0, coding: 0, review: 0, test: 0, merge: 0, integrated: 0, dropped: 0, ...over })
const swarm = (tasks: SwarmTask[], over: Partial<SwarmStatus> = {}): SwarmStatus => ({
  phase: "fan-out", counts: counts({ total: tasks.length }), tasks, task_count: tasks.length, merge_queue: [], queue_total: 0,
  integration: { branch: "ultra/3f2a/integration", head: "a81c0e2", ahead: 0 }, test_command: "cargo test", ...over,
})

test("a task's phase reads as a glyph, a tone and a short word", () => {
  expect(taskMark(task("t1", "coding"))).toEqual({ glyph: "●", text: "coding", tone: "info" })
  expect(taskMark(task("t1", "conflict")).tone).toBe("warn")
  expect(taskMark(task("t1", "blocked")).tone).toBe("error")
  expect(["queued", "coding", "rework", "review", "review_passed", "testing", "merge_ready", "merging", "conflict", "integrated"].map((p) => taskWord(task("t1", p))))
    .toEqual(["wait", "code", "fix", "review", "ok", "test", "ready", "merge", "conflict", "done"])
  expect(taskWord(task("t1", "coding", "a", { held: true }))).toBe("held")
})

test("the goal box's phase rows count the pipeline stages over the whole plan", () => {
  const rows = (s: SwarmStatus | undefined) => phaseRows(s).map((p) => `${p.label} ${p.value}`)
  expect(rows(undefined)).toEqual(["plan ○", "fan-out ○", "review ○", "test ○", "integrate ○"])
  expect(rows(swarm([], { counts: counts() }))).toEqual(["plan ●", "fan-out ○", "review ○", "test ○", "integrate ○"])
  const mid = swarm([], { counts: counts({ total: 5, queued: 2, coding: 1, review: 1, integrated: 1 }) })
  expect(rows(mid)).toEqual(["plan ✓", "fan-out 3/5", "review 1", "test ○", "integrate 1/5"])
  const late = swarm([], { counts: counts({ total: 3, merge: 1, integrated: 2 }) })
  expect(rows(late)).toEqual(["plan ✓", "fan-out ✓", "review ✓", "test ✓", "integrate 2/3"])
  expect(rows(swarm([], { phase: "landed", counts: counts({ total: 2, integrated: 2 }) }))[4]).toBe("integrate landed ✓")
})

test("the goal box scrolls the phases, then one tasks list in plan order with every task's state in a fixed right column", () => {
  const s = swarm(
    [task("t1", "review", "coder-bob"), task("t2", "coding", "coder-alice"), task("t3", "queued"), task("t4", "integrated", "coder-dana"), task("t5", "merge_ready", "coder-eve"), task("t6", "dropped", "coder-zed")],
    { counts: counts({ total: 6, queued: 1, coding: 1, review: 1, merge: 1, integrated: 1, dropped: 1 }) },
  )
  const rows = goalRows(s, 40).map((r) => r.text)
  expect(rows.slice(0, 3)).toEqual(["queued 1 · coding 1 · review 1 · merge 1", "integrated 1/5", ""])
  expect(rows[rows.length - 6]).toBe("tasks")
  expect(rows.slice(-5).map((r) => r.replace(/ +/g, " "))).toEqual([
    "t1 title t1 bob review",
    "t2 title t2 alice coding",
    "t3 title t3 — queued",
    "t4 title t4 dana integrated",
    "t5 title t5 eve ready",
  ])
  expect(rows.some((r) => r.includes("merge queue") || r.includes("t6"))).toBe(false)
  expect(goalRows(undefined)).toHaveLength(5)
})

test("a blocked task is counted on its own in the error tone and shows its state", () => {
  const s = swarm([task("t1", "blocked", "coder-bob"), task("t2", "queued")], { counts: counts({ total: 5, blocked: 1, queued: 4 }) })
  const rows = goalRows(s, 60)
  expect(rows[0]).toEqual({ text: "blocked 1 · queued 4 · integrated 0/5", tone: "error" })
  const line = rows.find((r) => r.text.startsWith("t1 "))!
  expect(line.tone).toBe("error")
  expect(line.text.endsWith(" blocked")).toBe(true)
})

test("a narrow box cuts long names with an ellipsis and never cuts the status word", () => {
  const long = "refactor the whole authentication pipeline"
  const s = swarm([task("t1", "integrated", "coder-bartholomew", { title: long }), task("t2", "queued", "coder-al", { title: long }), task("t3", "blocked", "", { title: long })])
  for (const inner of [21, 28]) {
    const lines = goalRows(s, inner).map((r) => r.text).slice(-3)
    for (const l of lines) expect([...l].length).toBe(inner)
    expect(lines[0]!.endsWith(" integrated")).toBe(true)
    expect(lines[1]!.endsWith("     queued")).toBe(true)
    expect(lines[2]!.endsWith("    blocked")).toBe(true)
    expect(lines[0]).toContain("…")
  }
})

test("a held task is marked held in the goal box, and a window cut says how many more", () => {
  const s = swarm([task("t1", "coding", "coder-bob", { held: true })], { task_count: 70 })
  const rows = goalRows(s).map((r) => r.text)
  expect(rows.some((r) => r.startsWith("t1 ti") && r.includes("bob") && r.endsWith("      held"))).toBe(true)
  expect(rows[rows.length - 1]).toBe("… 69 more")
})

const dry = (over: Partial<LandDryRun> = {}): LandDryRun => ({
  would_land: true, refusal: "", target: "feat/login", target_tip: "9f8e7d6c5b4a", integration_branch: "ultra/3f2a/integration", integration_head: "a81c0e2d4f3b", ff_possible: true, new_branch: false,
  tasks: 5, commits: 9, adds: 312, dels: 40, files: 14, tests_fresh: true, tests_note: "", tree_clean: true, unfinished: [], default_branch: false, landed: false, token: "tok", ...over,
})

test("the land report names what moves, whether tests are fresh and the tree is clean, with No as the default", () => {
  const card = landCard(dry())
  expect(card.title).toBe("Land the work onto feat/login?")
  expect(card.lines).toEqual([
    "feat/login @ 9f8e7d6  ←  ultra/3f2a/integration @ a81c0e2",
    "Moves    5 tasks, 9 commits, +312 −40 in 14 files",
    "Fast-forward  possible",
    "Tests    fresh on the integration head",
    "Tree     clean",
    "All repos land together, or none do.",
  ])
  expect(card.verdict).toBe("Would land.")
  expect(card.no).toBe("No, keep it on ultra/3f2a/integration")
  expect(card.yes).toBe("Yes, land it")
  expect(card.keys).toBe("Enter = No · y = Yes · Esc = No")
  expect(card.canLand).toBe(true)
  expect(landCard(dry({ tasks: 1, commits: 1, files: 1 })).lines[1]).toBe("Moves    1 task, 1 commit, +312 −40 in 1 file")
})

test("the land report warns for the default branch, notes a new branch and lists unfinished tasks", () => {
  expect(landCard(dry({ target: "main", default_branch: true })).lines.at(-1)).toBe("⚠ main is your default branch. Landing moves it. Nothing is pushed.")
  expect(landCard(dry({ new_branch: true, target_tip: "" })).lines[0]).toContain("feat/login (new)")
  expect(landCard(dry({ unfinished: ["t3", "t5"] })).lines).toContain("Unfinished  t3, t5 will not be part of this land")
  expect(landCard(dry()).lines.some((l) => l.startsWith("⚠"))).toBe(false)
})

test("a dry run that would refuse says why and has no Yes", () => {
  const card = landCard(dry({ would_land: false, token: "", refusal: "Your working tree has uncommitted changes.", tree_clean: false, tests_fresh: false, tests_note: "tests ran on an older head" }))
  expect(card.verdict).toBe("Would refuse: Your working tree has uncommitted changes.")
  expect(card.canLand).toBe(false)
  expect(card.keys).toBe("Enter or Esc = back")
  expect(card.lines).toContain("Tests    not fresh: tests ran on an older head")
  expect(card.lines).toContain("Tree     has uncommitted changes")
})

test("/lane finds a lane by id, alias, display name or the short name after its prefix", () => {
  const rows = [lane("coder-bob", { alias: "BO", display: "Bob" }), lane("coder-alice", { alias: "AL", display: "Alice" })]
  for (const word of ["coder-bob", "bo", "BOB", "bob", "@bob"]) expect(findLane(rows, word)).toBe("coder-bob")
  expect(findLane(rows, "nobody")).toBe("")
})

const repoRow = (short: string, over: Partial<RepoLandRow> = {}): RepoLandRow => ({
  repo: short, short, ok: true, problems: [], target_tip: "", integration_head: "a81c0e2d4f3b", new_branch: true, default_branch: false, tree_clean: true,
  tests_fresh: true, ff_possible: true, tasks: 3, commits: 4, adds: 120, dels: 4, files: 6, landed: false, ...over,
})

test("land_overlay_lists_each_repo_and_has_no_yes_while_any_is_red", () => {
  const green = landSpec(dry({ repos: [repoRow("player"), repoRow("gateway", { tasks: 1, adds: 9, dels: 0 })] }))
  const text = green.lines.map((l) => l.text)
  expect(text).toContain("✓ gateway   1 task · +9 −0 · tests ✓ · ff ✓")
  expect(text).toContain("✓ player    3 tasks · +120 −4 · tests ✓ · ff ✓")
  expect(green.yes).not.toBeNull()
  const red = landSpec(dry({ would_land: false, token: "", refusal: "app: working tree has uncommitted changes", repos: [repoRow("player"), repoRow("app", { ok: false, problems: ["working tree has uncommitted changes"] })] }))
  const lines = red.lines.map((l) => l.text)
  expect(lines).toContain("✗ app      working tree has uncommitted changes")
  expect(lines).toContain("Nothing lands until every repo is ready.")
  expect(red.yes).toBeNull()
  expect(red.no).toBe("Back")
  // The default-branch warning rides with the one Yes.
  expect(landSpec(dry({ repos: [repoRow("player", { default_branch: true })] })).lines.some((l) => l.tone === "warn" && l.text.startsWith("⚠"))).toBe(true)
  // One repo (no rows): today's overlay, unchanged.
  expect(landSpec(dry()).lines.map((l) => l.text)).toEqual(landSpec(dry({ repos: undefined })).lines.map((l) => l.text))
})

test("the goal box counts what is in flight per phase and says scouting while scouts run", () => {
  const s = swarm([], { counts: counts({ total: 7, coding: 3, review: 1, integrated: 2 }), scouts: [{ avatar: "coder-alice", summary: "map it", status: "running" }, { avatar: "coder-bob", summary: "done one", status: "done" }] })
  expect(countRows(s, 40).map((r) => r.text)).toEqual(["scouting 1", "coding 3 · review 1 · integrated 2/7"])
  // Rows wrap at the box's width instead of being cut.
  expect(countRows(s, 20).map((r) => r.text)).toEqual(["scouting 1", "coding 3 · review 1", "integrated 2/7"])
  expect(countRows(swarm([], { counts: counts({}) }), 30)).toEqual([])
  expect(countRows(undefined, 30)).toEqual([])
  // Scouting alone, with no plan yet.
  expect(countRows(swarm([], { counts: counts({}), scouts: [{ avatar: "a", summary: "x", status: "running" }] }), 30).map((r) => r.text)).toEqual(["scouting 1"])
})

test("the running line counts what is happening and is empty when nothing is", () => {
  const s = swarm([], { counts: counts({ total: 5, coding: 3, review: 1, test: 1, merge: 1 }) })
  expect(activityParts(s)).toEqual(["3 coding", "1 in review", "1 testing", "1 merging"])
  expect(activityParts(swarm([], { counts: counts({ total: 2, queued: 2 }) }))).toEqual([])
  expect(activityParts(swarm([], { counts: counts({}), scouts: [{ avatar: "a", summary: "x", status: "running" }, { avatar: "b", summary: "y", status: "running" }] }))).toEqual(["2 scouting"])
  expect(activityParts(undefined)).toEqual([])
})

test("the load line says builds, waiting and free memory, shortens to fit, and turns warn when memory is low", () => {
  const load = (over: Partial<NonNullable<SwarmStatus["resources"]>> = {}) => swarm([], { resources: { slots: 2, busy: 2, waiting: 1, mem_available_gb: 3.14, low: false, ...over } })
  expect(loadRow(load(), 60)).toEqual({ text: "load · builds 2/2 · 1 waiting · 3.1 GB free", tone: "dim" })
  expect(loadRow(load(), 30)?.text).toBe("builds 2/2 · 1 wait · 3.1 GB")
  expect(loadRow(load(), 14)?.text).toBe("2/2 builds · …")
  expect(loadRow(load({ waiting: 0, busy: 1, low: true }), 60)).toEqual({ text: "load · builds 1/2 · 3.1 GB free", tone: "warn" })
  expect(loadRow(load({ mem_available_gb: 0 }), 60)?.text).toBe("load · builds 2/2 · 1 waiting")
  expect(loadRow(swarm([]), 60)).toBeUndefined()
  expect(loadRow(undefined, 60)).toBeUndefined()
})

test("the goal box shows the load line after the counts, before the phases", () => {
  const s = swarm([task("t1", "coding", "coder-bob")], { counts: counts({ total: 1, coding: 1 }), resources: { slots: 2, busy: 1, waiting: 0, mem_available_gb: 5, low: false } })
  const rows = goalRows(s, 60).map((r) => r.text)
  expect(rows.slice(0, 5)).toEqual(["coding 1 · integrated 0/1", "load · builds 1/2 · 5.0 GB free", "", "plan      ✓", "fan-out   1/1"])
})

test("the chief's summary sits above the land report and wraps; no summary leaves the report as it was", () => {
  const plain = landSpec(dry())
  expect(landSpec(dry(), "").lines).toEqual(plain.lines)
  const said = landSpec(dry(), "Login and refresh shipped.")
  expect(said.lines.slice(0, 2).map((l) => l.text)).toEqual(["Login and refresh shipped.", ""])
  expect(said.lines.slice(2)).toEqual(plain.lines)
  expect(said.no).toBe(plain.no)
  const long = wrapSummary("word ".repeat(200))
  expect(long.length).toBe(4)
  expect(long.every((l) => l.length <= 76)).toBe(true)
  expect(long[3]!.endsWith("…")).toBe(true)
  // Several repos: the summary rides above the rows too.
  expect(landSpec(dry({ repos: [repoRow("player")] }), "done").lines[0]!.text).toBe("done")
})

test("a land-offer frame opens the offer, a resend keeps it, a close of another token is ignored", () => {
  expect(landOfferStep("", { type: "land_offer", token: "a" })).toBe("open")
  expect(landOfferStep("a", { type: "land_offer", token: "a" })).toBe("keep")
  expect(landOfferStep("a", { type: "land_offer", token: "b" })).toBe("open")
  expect(landOfferStep("a", { type: "land_offer_closed", token: "b" })).toBe("ignore")
  expect(landOfferStep("a", { type: "land_offer_closed", token: "a" })).toBe("close")
  expect(landOfferStep("", { type: "land_offer_closed", token: "a" })).toBe("ignore")
})

test("the goal box prints the limits line under the load line", () => {
  const s = swarm([task("t1", "coding", "coder-a")], { counts: counts({ total: 1, coding: 1 }), resources: { slots: 2, busy: 1, waiting: 0, mem_available_gb: 3, low: false } })
  const rows = goalRows(s, 40, "coding 3/3 · live 4/5").map((r) => r.text)
  const at = rows.findIndex((r) => r.startsWith("load"))
  expect(at).toBeGreaterThan(-1)
  expect(rows[at + 1]).toBe("coding 3/3 · live 4/5")
  expect(goalRows(s, 40).map((r) => r.text)).not.toContain("coding 3/3 · live 4/5")
})

test("reduceOffer opens on a new offer, keeps on a resend, closes on its own close and ignores a stale one", () => {
  const frame = (token: string) => ({ type: "land_offer" as const, token, summary: `s-${token}` })
  const opened = reduceOffer(null, frame("a"))
  expect(opened).toEqual({ offer: { token: "a", summary: "s-a" }, askDry: true })
  expect(reduceOffer(opened.offer, frame("a"))).toEqual({ offer: opened.offer, askDry: false })
  expect(reduceOffer(opened.offer, frame("b"))).toEqual({ offer: { token: "b", summary: "s-b" }, askDry: true })
  expect(reduceOffer(opened.offer, { type: "land_offer_closed", token: "zzz" })).toEqual({ offer: opened.offer, askDry: false })
  expect(reduceOffer(opened.offer, { type: "land_offer_closed", token: "a" })).toEqual({ offer: null, askDry: false })
  expect(reduceOffer(null, { type: "land_offer_closed", token: "a" })).toEqual({ offer: null, askDry: false })
})
