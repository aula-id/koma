/**
 * The memory budget of the room (§11.5): about 85 MB steady for every layout, gate at 90 MB.
 *
 * Scenario (a): the casual `chat` layout with three lanes streaming for a long simulated run.
 * It is opt-in (`KOMA_TERM_FOOTPRINT_TEST=1`), like footprint-budget.test.tsx: other suites share
 * this process, and the real number needs NODE_ENV=production (React's development build keeps
 * every fiber's debug info and is what once looked like gigabytes of growth). The parent spawns a
 * child `bun test` with NODE_ENV=production and the perf guard preloaded, and the child measures
 * with `memoryFootprint` (not RSS).
 *
 * Assertions: the ceiling (the median window under 90 MB, any one under 90 + 8 for the collector's
 * transients), growth since first paint, and no upward trend across the last windows. The pure parts (the lane churn script) run in every `bun test`.
 */
import { expect, test } from "bun:test"
import { mkdtempSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { useEffect, useState } from "react"
import { testRender } from "@opentui/react/test-utils"
import { RoomView } from "./room.tsx"
import { capLines, reduceLines, type Line } from "./room-turns.ts"
import type { ChecklistSlot, HelloInfo, LaneInfo, MinionBrief, MinionRow, MinionsPage, RoomFrame, SwarmStatus, SwarmTask } from "./room-link.ts"
import { memoryFootprint } from "./footprint.ts"
import { fullSweep } from "./pressure.ts"
import { themeFor } from "./theme.ts"

const MIB = 1024 * 1024
const CHILD = process.env.KOMA_TERM_FOOTPRINT_CHILD === "1"
const OPT_IN = process.env.KOMA_TERM_FOOTPRINT_TEST === "1"
/** The same absolute ceiling for every layout: ~85 MB steady, gated at 90 MB. */
export const CEILING = 90 * MIB
/**
 * Growth allowed from the first paint (an empty room) to the end of the run, after a sweep. The
 * transcript fills to its cap in that time, so this is the room filling up, not a leak: the leak
 * check is the warm-up bound and the trend below.
 */
export const GROWTH_BUDGET = 56 * MIB
/** Growth allowed from the first full window to the last: steady means flat. */
export const STEADY_BUDGET = 6 * MIB
/** How much the last three windows may average above the three before them (the sawtooth of a collector reading ±5 MiB). */
export const TREND_SLACK = 6 * MIB
/** The collector holds memory for a window or two, so one window may touch the ceiling plus this much. */
export const TRANSIENT = 8 * MIB
const hello: HelloInfo = {
  preset: "casual", layout: "chat", lineup_total: 3,
  commands: ["model", "minion", "clear", "status", "budget", "target", "checklist", "leave"],
  lineup: [
    { avatar: "chief", role: "chief", display: "Chief", alias: "CF", origin: "preset", order: 0, ink: "accent" },
    { avatar: "clerk", role: "clerk", display: "Clerk", alias: "CK", origin: "preset", order: 1, ink: "success" },
    { avatar: "coder", role: "coder", display: "Coder", alias: "CD", origin: "preset", order: 2, ink: "success" },
  ],
}
const checklist: ChecklistSlot[] = [{ slot: "target_branch", hard: true, value: { kind: "branch", name: "feat/login" }, set_by: "user" }]

const LANES = ["chief", "clerk", "coder"] as const

/** Three lanes streaming: text deltas, tool calls and results, and their rows going busy and idle. */
export function script(step: number): { frames: RoomFrame[]; table: LaneInfo[] } {
  const frames: RoomFrame[] = []
  const lane = LANES[step % 3]!
  frames.push({ type: "part", author: lane, lane: lane === "chief" ? "chat" : "work", part: { kind: "text_delta", text: `step ${step}: reading src/login.tsx and checking the form state. ` } })
  if (step % 17 === 0) frames.push({ type: "part", author: "coder", lane: "work", part: { kind: "tool_call", id: `c${step}`, name: "bash", args: JSON.stringify({ command: "bun test src/login.test.tsx" }) } })
  if (step % 17 === 3) frames.push({ type: "part", author: "coder", lane: "work", part: { kind: "tool_result", id: `c${step - 3}`, ok: true, result: "12 pass\n".repeat(20) } })
  if (step % 29 === 0) frames.push({ type: "visible", author: "chief", text: `Checkpoint ${step}: the coder is changing the login form.`, audience: "user" })
  const table: LaneInfo[] = LANES.map((avatar, i) => ({
    avatar, display: avatar, alias: avatar.slice(0, 2).toUpperCase(), role: avatar, lane: "work",
    phase: (step + i) % 11 < 8 ? "running" : "idle", task: `editing src/file-${step % 7}.tsx`,
    started_ms: 0, last_event_ms: step, steps: step % 40, last_tool: "bash", error: "",
  }))
  return { frames, table }
}

test("the churn script streams three lanes and the transcript stays capped", () => {
  let lines: Line[] = []
  for (let step = 0; step < 3000; step++) lines = capLines(script(step).frames.reduce(reduceLines, lines))
  expect(lines.length).toBeLessThanOrEqual(400)
  expect(script(5).table.filter((l) => l.phase === "running").length).toBeGreaterThan(0)
})

async function scenarioA() {
  const theme = themeFor("dark")
  let push: (step: number) => void = () => {}
  function Harness() {
    const [state, setState] = useState<{ lines: Line[]; table: LaneInfo[] }>({ lines: [], table: [] })
    useEffect(() => {
      push = (step) => setState((current) => {
        const next = script(step)
        return { lines: capLines(next.frames.reduce(reduceLines, current.lines)), table: next.table }
      })
      return () => { push = () => {} }
    }, [])
    return <RoomView theme={theme} lines={state.lines} panes={{ lanes: "", swim: "", shelf: "", map: "", table: state.table }} counts={{ open: 0, verified: 0, returned: 0, reports: 0 }} phase="connected" draft="" onDraft={() => {}} onSend={() => {}} hello={hello} checklist={checklist} />
  }
  const view = await testRender(<Harness />, { width: 110, height: 40 })
  const idle = async (passes = 2) => { for (let i = 0; i < passes; i++) { await Bun.sleep(5); await view.waitForVisualIdle(); await view.renderOnce() } }
  await idle(4)
  // The header is read once, at first paint: a frame can still hold the output buffer later.
  let text = ""
  for (let attempt = 0; attempt < 50 && !text; attempt++) {
    try { text = view.captureCharFrame() } catch { await Bun.sleep(20) }
  }
  fullSweep()
  await idle(2)
  const first = memoryFootprint()
  // About ten simulated minutes at one frame per 400 ms, sampled in eight windows.
  const WINDOWS = 8
  const PER_WINDOW = 150
  const samples: number[] = []
  let step = 0
  for (let w = 0; w < WINDOWS; w++) {
    for (let i = 0; i < PER_WINDOW; i++) {
      push(step++)
      if (i % 5 === 0) await idle(1)
    }
    await idle(2)
    // The footprint is read after a sweep, three times; the lowest is the steady figure, the rest is collector noise.
    const reads: number[] = []
    for (let r = 0; r < 3; r++) {
      fullSweep()
      await Bun.sleep(300)
      reads.push(memoryFootprint())
    }
    samples.push(Math.min(...reads))
  }
  view.renderer.destroy()
  return { first, samples, text }
}

test.skipIf(!OPT_IN || CHILD)("room footprint (a): casual chat layout, three lanes streaming, stays under 90 MB with no upward trend (child bun, NODE_ENV=production)", async () => {
  const env: Record<string, string> = {}
  for (const [key, value] of Object.entries(process.env)) if (value !== undefined) env[key] = value
  delete env.KOMA_TERM_PROFILE
  // React's production build, as the app launches: the development build is not the app's footprint.
  env.NODE_ENV = "production"
  const dir = mkdtempSync(join(tmpdir(), "room-footprint-"))
  const config = join(dir, "bunfig.toml")
  writeFileSync(config, "")
  const proc = Bun.spawn(
    [process.execPath, `--config=${config}`, "test", "--preload", "./src/prod-act-shim.ts", "--preload", "./src/perf-guard-install.ts", "--preload", "./test-preload.ts", "./src/room-footprint.test.tsx", "-t", "child room footprint"],
    { cwd: `${import.meta.dir}/..`, env: { ...env, KOMA_TERM_FOOTPRINT_CHILD: "1" }, stdout: "pipe", stderr: "pipe" },
  )
  const [out, err] = await Promise.all([new Response(proc.stdout).text(), new Response(proc.stderr).text()])
  const code = await proc.exited
  rmSync(dir, { recursive: true, force: true })
  const report = /room-footprint: (.*)/.exec(out + err)?.[1] ?? "no report"
  console.log(`child ${report}`)
  if (code !== 0) console.log((out + err).slice(-4000))
  expect(report).not.toBe("no report")
  expect(code).toBe(0)
}, 900_000)

test.skipIf(!CHILD)("child room footprint: casual chat, three lanes streaming", async () => {
  expect(process.env.NODE_ENV).toBe("production")
  const { first, samples, text } = await scenarioA()
  const mb = (n: number) => (n / MIB).toFixed(1)
  const last = samples[samples.length - 1]!
  const lastThree = samples.slice(-3)
  console.log(`room-footprint: chat first paint ${mb(first)} MiB, windows ${samples.map(mb).join(" ")} MiB, growth ${mb(last - first)} MiB (budget ${GROWTH_BUDGET / MIB}), ceiling ${CEILING / MIB} MiB`)
  expect(text).toContain("ultra · casual")
  const sorted = [...samples].sort((a, b) => a - b)
  expect(sorted[Math.floor(sorted.length / 2)]!).toBeLessThan(CEILING)
  expect(Math.max(...samples)).toBeLessThan(CEILING + TRANSIENT)
  expect(last - first).toBeLessThan(GROWTH_BUDGET)
  const mean = (xs: number[]) => xs.reduce((a, b) => a + b, 0) / xs.length
  expect(mean(samples.slice(-3)) - mean(samples.slice(0, 3))).toBeLessThan(STEADY_BUDGET)
  // No upward trend: the last three windows do not average above the three before them.
  expect(mean(lastThree) - mean(samples.slice(-6, -3))).toBeLessThan(TREND_SLACK)
}, 600_000)


// ---- scenario (c): 200 defined lanes, a few 1 MiB briefs, the /minion panel ------------------------------

const PAGE_ROWS = 48
const TOTAL_LANES = 200
const BIG = 1 << 20

/** The team the panel pages through: the locked lineup, then user lanes, every 70th with a 1 MiB brief. */
export function team(total = TOTAL_LANES): MinionRow[] {
  const locked: MinionRow[] = hello.lineup.map((m) => ({ id: m.avatar, display: m.display, alias: m.alias, kind: m.role, origin: "preset", brief_bytes: 0, focus: "", chat: "Opus", work: "Haiku" }))
  const mine = Array.from({ length: total - locked.length }, (_, i): MinionRow => ({
    id: `coder-n${String(i).padStart(3, "0")}`, display: `n${i}`, alias: `N${i % 10}`, kind: "coder", origin: "user", brief_bytes: i % 70 === 0 ? BIG : 40, focus: "", chat: "default", work: "Sonnet",
  }))
  return [...locked, ...mine]
}

export function pageOf(rows: MinionRow[], offset: number): MinionsPage {
  return { rows: rows.slice(offset, offset + PAGE_ROWS), kinds: [{ kind: "coder", prefix: "coder-", used: rows.length - 3, tools: ["read", "write", "bash", "group_task_complete"], shelf: ["get"] }], total: rows.length, offset, revision: "r1" }
}

test("the scenario (c) team has 200 lanes, pages of 48 and a few 1 MiB briefs that never ride in a page", () => {
  const rows = team()
  expect(rows).toHaveLength(TOTAL_LANES)
  expect(rows.filter((r) => r.brief_bytes === BIG).length).toBeGreaterThanOrEqual(2)
  const page = pageOf(rows, 192)
  expect(page.rows).toHaveLength(8)
  expect(JSON.stringify(pageOf(rows, 0)).length).toBeLessThan(20_000)
})

async function scenarioC() {
  const theme = themeFor("dark")
  const rows = team()
  const wide = rows.find((r) => r.brief_bytes === BIG && r.origin === "user")!
  let setDraft: (text: string) => void = () => {}
  function Harness() {
    const [draft, setD] = useState("")
    const [page, setPage] = useState<MinionsPage | null>(null)
    const [loaded, setLoaded] = useState<MinionBrief | null>(null)
    useEffect(() => { setDraft = setD; return () => { setDraft = () => {} } }, [])
    return (
      <RoomView
        theme={theme} lines={[]} panes={{ lanes: "", swim: "", shelf: "", map: "", table: [] }} counts={{ open: 0, verified: 0, returned: 0, reports: 0 }} phase="connected"
        draft={draft} onDraft={setD} onSend={() => {}} hello={hello} ultra
        minion={{
          page, loaded, check: null,
          onList: (offset) => setPage(pageOf(rows, offset)),
          // A fresh 1 MiB string per fetch, as a frame off the socket would be.
          onGet: (id) => setLoaded({ id, brief: "word ".repeat(BIG / 5) }),
          onDraft: () => {}, onPropose: () => {}, onRemove: () => {},
          onDrop: () => setLoaded(null),
        }}
      />
    )
  }
  const view = await testRender(<Harness />, { width: 110, height: 40 })
  const idle = async (passes = 2) => { for (let i = 0; i < passes; i++) { await Bun.sleep(5); await view.waitForVisualIdle(); await view.renderOnce() } }
  const press = async (key: string) => {
    if (key === "enter") await view.mockInput.pressEnter()
    else if (key === "escape") view.mockInput.pressEscape()
    else if (key === "pagedown") view.mockInput.pressKey("\x1b[6~")
    else if (key === "pageup") view.mockInput.pressKey("\x1b[5~")
    else if (key === "down") view.mockInput.pressArrow("down")
    else view.mockInput.pressKeys([key])
    await idle(1)
  }
  // A frame can still hold the output buffer: read again.
  const grab = async () => {
    for (let attempt = 0; attempt < 50; attempt++) {
      try { return view.captureCharFrame() } catch { await Bun.sleep(20) }
    }
    return ""
  }
  await idle(4)
  fullSweep()
  await idle(2)
  const first = memoryFootprint()
  const WINDOWS = 8
  const samples: number[] = []
  let sawPanel = false
  let sawBrief = false
  for (let w = 0; w < WINDOWS; w++) {
    for (let round = 0; round < 3; round++) {
      // Open the panel, page through all 200 lanes, open one 1 MiB brief for edit, close it, back out.
      setDraft("/minion")
      await idle(1)
      await press("enter")
      await idle(2)
      sawPanel ||= (await grab()).includes("minions")
      for (let i = 0; i < 12; i++) await press("pagedown")
      // Back to the top, then down to the wide lane's row on its page.
      for (let i = 0; i < 12; i++) await press("pageup")
      await idle(2)
      const at = rows.indexOf(wide)
      for (let i = 0; i < at; i++) await press("down")
      await idle(3)
      await press("e")
      await idle(3)
      sawBrief ||= (await grab()).includes(`Edit ${wide.id}`)
      await press("escape") // closes the form and drops the brief
      await idle(2)
      await press("escape") // leaves the panel
      await idle(2)
    }
    const reads: number[] = []
    for (let r = 0; r < 3; r++) {
      fullSweep()
      await Bun.sleep(300)
      reads.push(memoryFootprint())
    }
    samples.push(Math.min(...reads))
  }
  setDraft("")
  await idle(3)
  fullSweep()
  await Bun.sleep(300)
  const after = memoryFootprint()
  view.renderer.destroy()
  return { first, samples, after, sawPanel, sawBrief }
}

test.skipIf(!OPT_IN || CHILD)("room footprint (c): 200 lanes, 1 MiB briefs, the /minion panel paged and a brief opened, stays under 90 MB and returns to baseline (child bun, NODE_ENV=production)", async () => {
  const env: Record<string, string> = {}
  for (const [key, value] of Object.entries(process.env)) if (value !== undefined) env[key] = value
  delete env.KOMA_TERM_PROFILE
  env.NODE_ENV = "production"
  const dir = mkdtempSync(join(tmpdir(), "room-footprint-c-"))
  const config = join(dir, "bunfig.toml")
  writeFileSync(config, "")
  const proc = Bun.spawn(
    [process.execPath, `--config=${config}`, "test", "--preload", "./src/prod-act-shim.ts", "--preload", "./src/perf-guard-install.ts", "--preload", "./test-preload.ts", "./src/room-footprint.test.tsx", "-t", "child footprint scenario c"],
    { cwd: `${import.meta.dir}/..`, env: { ...env, KOMA_TERM_FOOTPRINT_CHILD: "1" }, stdout: "pipe", stderr: "pipe" },
  )
  const [out, err] = await Promise.all([new Response(proc.stdout).text(), new Response(proc.stderr).text()])
  const code = await proc.exited
  rmSync(dir, { recursive: true, force: true })
  const report = /room-footprint-c: (.*)/.exec(out + err)?.[1] ?? "no report"
  console.log(`child ${report}`)
  if (code !== 0) console.log((out + err).slice(-4000))
  expect(report).not.toBe("no report")
  expect(code).toBe(0)
}, 900_000)

test.skipIf(!CHILD)("child footprint scenario c: the minion panel over 200 lanes", async () => {
  expect(process.env.NODE_ENV).toBe("production")
  const { first, samples, after, sawPanel, sawBrief } = await scenarioC()
  const mb = (n: number) => (n / MIB).toFixed(1)
  console.log(`room-footprint-c: first paint ${mb(first)} MiB, windows ${samples.map(mb).join(" ")} MiB, after close ${mb(after)} MiB, ceiling ${CEILING / MIB} MiB`)
  expect(sawPanel).toBe(true)
  expect(sawBrief).toBe(true)
  const sorted = [...samples].sort((a, b) => a - b)
  expect(sorted[Math.floor(sorted.length / 2)]!).toBeLessThan(CEILING)
  expect(Math.max(...samples)).toBeLessThan(CEILING + TRANSIENT)
  const mean = (xs: number[]) => xs.reduce((a, b) => a + b, 0) / xs.length
  expect(mean(samples.slice(-3)) - mean(samples.slice(-6, -3))).toBeLessThan(TREND_SLACK)
  // Growth from first paint is the code and the rendered panel warming up, bounded like scenario (a).
  expect(samples[samples.length - 1]! - first).toBeLessThan(GROWTH_BUDGET)
  // Once the cards are closed the footprint is back at the steady figure of the first window: the
  // briefs that were opened did not stay.
  expect(after - samples[0]!).toBeLessThan(STEADY_BUDGET)
}, 600_000)


// ---- scenario (b): the swarm, 30 defined lanes, 10 streaming, a churning merge queue ----------------------

const SWARM_LANES = 30
const swarmHello: HelloInfo = {
  preset: "ultracode", layout: "swarm", lineup_total: SWARM_LANES + 2,
  commands: ["model", "minion", "clear", "status", "budget", "target", "checklist", "lane", "tasks", "land", "leave"],
  lineup: [
    { avatar: "chief", role: "chief", display: "Chief", alias: "CF", origin: "preset", order: 0, ink: "accent" },
    { avatar: "clerk", role: "clerk", display: "Clerk", alias: "CK", origin: "preset", order: 1, ink: "success" },
    ...Array.from({ length: SWARM_LANES }, (_, i) => ({ avatar: `coder-${i}`, role: "coder", display: `coder-${i}`, alias: `C${i}`, origin: i < 3 ? "preset" : "user", order: i + 2, ink: "success" })),
  ],
}
const PHASES = ["coding", "review", "review_passed", "testing", "merge_ready", "merging", "rework", "queued"]

/** One status step: ten lanes running, the rest idle; each lane's task cycles through the pipeline and the merge queue churns. */
export function swarmScript(step: number): { frames: RoomFrame[]; table: LaneInfo[]; swarm: SwarmStatus } {
  const frames: RoomFrame[] = []
  const owner = `coder-${step % 10}`
  frames.push({ type: "part", author: owner, lane: "work", part: { kind: "text_delta", text: `step ${step}: editing src/part-${step % 9}.rs and running the tests. ` } })
  if (step % 17 === 0) frames.push({ type: "part", author: owner, lane: "work", part: { kind: "tool_call", id: `c${step}`, name: "bash", args: JSON.stringify({ command: "cargo test -p agent" }) } })
  if (step % 17 === 3) frames.push({ type: "part", author: owner, lane: "work", part: { kind: "tool_result", id: `c${step - 3}`, ok: true, result: "test result: ok\n".repeat(20) } })
  // Finished edits are what the changes box reads: a new file now and then, the same files again and again.
  if (step % 5 === 0) {
    frames.push({ type: "part", author: owner, lane: "work", part: { kind: "tool_call", id: `e${step}`, name: "edit", args: JSON.stringify({ path: `src/part-${step % 9}.rs`, old: "let a = 1;", new: `let a = ${step};\nlet b = 2;` }) } })
    frames.push({ type: "part", author: owner, lane: "work", part: { kind: "tool_result", id: `e${step}`, ok: true, result: "edited" } })
  }
  if (step % 23 === 0) frames.push({ type: "visible", author: "chief", text: `Checkpoint ${step}: ${step % 10} tasks are in review.`, audience: "user" })
  const table: LaneInfo[] = [
    { avatar: "chief", display: "Chief", alias: "CF", role: "chief", lane: "chat", phase: "idle", task: "", started_ms: 0, last_event_ms: step, steps: 0, last_tool: "", error: "" },
    ...Array.from({ length: SWARM_LANES }, (_, i): LaneInfo => ({
      avatar: `coder-${i}`, display: `coder-${i}`, alias: `C${i}`, role: "coder", lane: "work",
      phase: i < 10 && (step + i) % 13 < 11 ? "running" : "idle", task: i < 10 ? `code: t${i}` : "", started_ms: 0, last_event_ms: step, steps: (step + i) % 40, last_tool: "bash", error: "",
      spend_usd: (step % 50) / 10,
    })),
  ]
  const tasks: SwarmTask[] = Array.from({ length: 10 }, (_, i) => ({
    id: `t${i}`, title: `task ${i} of step ${step % 100}`, phase: PHASES[(step + i) % PHASES.length]!, owner: `coder-${i}`, adds: (step * 7 + i) % 300, dels: (step + i) % 40, files: 1 + (step + i) % 9, round: (step + i) % 3,
  }))
  const swarm: SwarmStatus = {
    phase: "fan-out", counts: { total: 40, queued: 10, coding: 10, review: 6, test: 4, merge: 4, integrated: 6 + (step % 5), dropped: 0 },
    tasks, task_count: 40, merge_queue: tasks.slice(0, step % 9).map((t) => ({ task: t.id, owner: t.owner, state: "ready" })), queue_total: step % 9,
    integration: { branch: "ultra/3f2a/integration", head: `a81c0e${step % 10}`, ahead: step % 7 }, test_command: "cargo test",
  }
  return { frames, table, swarm }
}

test("the swarm churn script has ten lanes running, a bounded task window and a merge queue that changes", () => {
  const a = swarmScript(5)
  expect(a.table.filter((l) => l.phase === "running").length).toBeGreaterThan(5)
  expect(a.swarm.tasks.length).toBeLessThanOrEqual(64)
  expect(swarmScript(3).swarm.merge_queue.length).not.toBe(swarmScript(4).swarm.merge_queue.length)
  let lines: Line[] = []
  for (let step = 0; step < 3000; step++) lines = capLines(swarmScript(step).frames.reduce(reduceLines, lines))
  expect(lines.length).toBeLessThanOrEqual(400)
})

async function scenarioB() {
  const theme = themeFor("dark")
  let push: (step: number) => void = () => {}
  function Harness() {
    const [state, setState] = useState<{ lines: Line[]; table: LaneInfo[]; swarm: SwarmStatus | undefined }>({ lines: [], table: [], swarm: undefined })
    useEffect(() => {
      push = (step) => setState((current) => {
        const next = swarmScript(step)
        return { lines: capLines(next.frames.reduce(reduceLines, current.lines)), table: next.table, swarm: next.swarm }
      })
      return () => { push = () => {} }
    }, [])
    return <RoomView theme={theme} lines={state.lines} panes={{ lanes: "", swim: "", shelf: "", map: "", table: state.table }} counts={{ open: 0, verified: 0, returned: 0, reports: 0 }} phase="connected" draft="" onDraft={() => {}} onSend={() => {}} hello={swarmHello} checklist={checklist} ultra swarm={state.swarm} />
  }
  const view = await testRender(<Harness />, { width: 120, height: 50 })
  const idle = async (passes = 2) => { for (let i = 0; i < passes; i++) { await Bun.sleep(5); await view.waitForVisualIdle(); await view.renderOnce() } }
  await idle(4)
  let text = ""
  for (let attempt = 0; attempt < 50 && !text; attempt++) {
    try { text = view.captureCharFrame() } catch { await Bun.sleep(20) }
  }
  fullSweep()
  await idle(2)
  const first = memoryFootprint()
  const WINDOWS = 8
  const PER_WINDOW = 150
  const samples: number[] = []
  let step = 0
  let sawGrid = false
  for (let w = 0; w < WINDOWS; w++) {
    for (let i = 0; i < PER_WINDOW; i++) {
      push(step++)
      if (i % 5 === 0) await idle(1)
      if (w === 0 && i === 40) {
        try { { const frame = view.captureCharFrame(); sawGrid ||= frame.includes("latest changes") && /src\/part-\d\.rs/.test(frame) && frame.includes("agents ·") } } catch {}
      }
    }
    await idle(2)
    const reads: number[] = []
    for (let r = 0; r < 3; r++) {
      fullSweep()
      await Bun.sleep(300)
      reads.push(memoryFootprint())
    }
    samples.push(Math.min(...reads))
  }
  view.renderer.destroy()
  return { first, samples, text, sawGrid }
}

test.skipIf(!OPT_IN || CHILD)("room footprint (b): swarm layout, 30 defined lanes, 10 streaming, a churning merge queue, stays under 90 MB with no upward trend (child bun, NODE_ENV=production)", async () => {
  const env: Record<string, string> = {}
  for (const [key, value] of Object.entries(process.env)) if (value !== undefined) env[key] = value
  delete env.KOMA_TERM_PROFILE
  env.NODE_ENV = "production"
  const dir = mkdtempSync(join(tmpdir(), "room-footprint-b-"))
  const config = join(dir, "bunfig.toml")
  writeFileSync(config, "")
  const proc = Bun.spawn(
    [process.execPath, `--config=${config}`, "test", "--preload", "./src/prod-act-shim.ts", "--preload", "./src/perf-guard-install.ts", "--preload", "./test-preload.ts", "./src/room-footprint.test.tsx", "-t", "child footprint scenario b"],
    { cwd: `${import.meta.dir}/..`, env: { ...env, KOMA_TERM_FOOTPRINT_CHILD: "1" }, stdout: "pipe", stderr: "pipe" },
  )
  const [out, err] = await Promise.all([new Response(proc.stdout).text(), new Response(proc.stderr).text()])
  const code = await proc.exited
  rmSync(dir, { recursive: true, force: true })
  const report = /room-footprint-b: (.*)/.exec(out + err)?.[1] ?? "no report"
  console.log(`child ${report}`)
  if (code !== 0) console.log((out + err).slice(-4000))
  expect(report).not.toBe("no report")
  expect(code).toBe(0)
}, 900_000)

test.skipIf(!CHILD)("child footprint scenario b: the swarm over 30 lanes", async () => {
  expect(process.env.NODE_ENV).toBe("production")
  const { first, samples, text, sawGrid } = await scenarioB()
  const mb = (n: number) => (n / MIB).toFixed(1)
  const last = samples[samples.length - 1]!
  console.log(`room-footprint-b: swarm first paint ${mb(first)} MiB, windows ${samples.map(mb).join(" ")} MiB, growth ${mb(last - first)} MiB (budget ${GROWTH_BUDGET / MIB}), ceiling ${CEILING / MIB} MiB`)
  expect(text).toContain("ultra · ultracode")
  expect(sawGrid).toBe(true)
  const sorted = [...samples].sort((a, b) => a - b)
  expect(sorted[Math.floor(sorted.length / 2)]!).toBeLessThan(CEILING)
  expect(Math.max(...samples)).toBeLessThan(CEILING + TRANSIENT)
  expect(last - first).toBeLessThan(GROWTH_BUDGET)
  const mean = (xs: number[]) => xs.reduce((a, b) => a + b, 0) / xs.length
  expect(mean(samples.slice(-3)) - mean(samples.slice(0, 3))).toBeLessThan(STEADY_BUDGET)
  expect(mean(samples.slice(-3)) - mean(samples.slice(-6, -3))).toBeLessThan(TREND_SLACK)
}, 600_000)
