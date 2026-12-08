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
import type { ChecklistSlot, HelloInfo, LaneInfo, RoomFrame } from "./room-link.ts"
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
  commands: ["model", "minion", "preset", "status", "budget", "target", "checklist", "leave"],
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
