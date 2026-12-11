import { expect, test } from "bun:test"
import { testRender } from "@opentui/react/test-utils"
import { act } from "react"
import { RoomView } from "./room.tsx"
import { say, type Line } from "./room-turns.ts"
import { themeFor } from "./theme.ts"
import type { GoalPreview, HelloInfo, LaneInfo } from "./room-link.ts"

const theme = themeFor("dark")
const counts = { open: 0, verified: 0, returned: 0, reports: 0 }
const panes = { lanes: "", swim: "", shelf: "", map: "" }

const member = (avatar: string, role: string, ink: string, display: string, alias: string) => ({ avatar, role, display, alias, origin: "preset", order: 0, ink })
const casual: HelloInfo = {
  preset: "casual",
  layout: "chat",
  commands: ["model", "minion", "clear", "status", "budget", "screen", "leave"],
  lineup: [member("chief", "chief", "accent", "Chief", "CF"), member("clerk", "clerk", "success", "Clerk", "CK"), member("coder", "coder", "success", "Coder", "CD")],
  lineup_total: 3,
}
const security: HelloInfo = { preset: "security", layout: "security", commands: ["model", "status", "shelf"], lineup: [], lineup_total: 0 }

const lane = (avatar: string, phase: string, task = "", extra: Partial<LaneInfo> = {}): LaneInfo => ({
  avatar, display: avatar[0]!.toUpperCase() + avatar.slice(1), alias: avatar.slice(0, 2).toUpperCase(), role: avatar, lane: "work", phase, task,
  started_ms: 0, last_event_ms: 0, steps: 1, last_tool: "", error: "", ...extra,
})

const goal = { preview: { token: "t", branch: "feat/login", reason: "", by_chief: false, rows: [], available: [], cleanup: null, needs_default_confirm: false, refusal: "" } as GoalPreview, onDraft: () => {}, onAnswer: () => {} }

type View = Awaited<ReturnType<typeof testRender>>
async function mount(over: Partial<Parameters<typeof RoomView>[0]> = {}, size = { width: 110, height: 28 }) {
  let view!: View
  await act(async () => {
    view = await testRender(<RoomView theme={theme} lines={[]} panes={panes} counts={counts} phase="connected" draft="" onDraft={() => {}} onSend={() => {}} {...over} />, size)
  })
  return view
}
/** The screen once it has painted; markdown bodies land a few frames late, so wait for `needle` when given. */
async function shot(view: View, needle?: string): Promise<string> {
  const deadline = Date.now() + 3000
  let text = ""
  do {
    await act(async () => { await view.waitForVisualIdle(); await view.renderOnce(); await Bun.sleep(20); await view.renderOnce() })
    text = view.captureCharFrame()
  } while (needle && !text.includes(needle) && Date.now() < deadline)
  return text
}
/** One key, then a beat for the handler. */
async function press(fire: () => unknown) { await act(async () => { await fire(); await Bun.sleep(30) }) }
async function end(view: View) { await act(async () => { await view.dispose() }) }

test("the chat layout names the preset in its head and has no security vocabulary", async () => {
  const view = await mount({ hello: casual, lines: [say("you", "make the login form remember the email"), say("chief", "On it.", "chat")] })
  const text = await shot(view)
  await end(view)
  expect(text).toContain("Koma | ultra · casual")
  expect(text).not.toContain("target")
  expect(text).toContain(" casual ")
  expect(text).toContain("Ask the team")
  expect(text).toContain("make the login form remember the email")
  expect(text).not.toContain("secure")
  expect(text).not.toContain("Message the Chief")
})

test("the casual transcript follows /screen: user, team, combine and a split of two panes", async () => {
  const lines: Line[] = [say("you", "hi"), say("chief", "To the team", undefined, "team"), say("chief", "Hello", "chat", "user")]
  const seen = async (screen: "user" | "team" | "combine" | "split") => {
    const view = await mount({ hello: casual, lines, screen })
    const text = await shot(view, screen === "team" ? "To the team" : "Hello")
    await end(view)
    return text
  }
  const user = await seen("user")
  expect(user).toContain("Hello")
  expect(user).not.toContain("To the team")
  const team = await seen("team")
  expect(team).toContain("To the team")
  expect(team).not.toContain("Hello")
  const all = await seen("combine")
  expect(all).toContain("To the team")
  expect(all).toContain("Hello")
  expect(all).not.toContain("┌")
  const split = await seen("split")
  expect(split).toContain("┌─ you")
  expect(split).toContain("┌─ team")
})

test("casual starts on the chief only, and /screen is offered with its four modes", async () => {
  const view = await mount({ hello: casual, draft: "/screen " })
  const text = await shot(view)
  await end(view)
  for (const mode of ["combine", "split", "user", "team"]) expect(text).toContain(mode)
})

test("casual has no target chip in the header and no strip above the composer", async () => {
  const view = await mount({ hello: casual })
  const text = await shot(view)
  await end(view)
  expect(text).not.toContain("no target")
  expect(text).not.toContain("target branch")
  expect(text).not.toContain("code work waits")
})

const edit = (author: string, path: string, old: string, next: string): Line => ({ id: `${author}-${path}`, author, lane: "work", items: [{ kind: "tool", id: path, name: "edit", args: JSON.stringify({ path, old, new: next }), result: { ok: true, text: "" } }] })
const rowOf = (text: string, needle: string) => text.split("\n").findIndex((l) => l.includes(needle))

test("the casual layout is the chat, then a sidebar of the agents box over the changes box", async () => {
  const table = [lane("chief", "running", "", { role: "chief", spend_usd: 0.22 }), lane("clerk", "idle", "", { role: "clerk" }), lane("coder", "running", "code: remember email", { role: "coder", last_tool: "edit", spend_usd: 0.19 })]
  const lines = [say("you", "make the login form remember the last email"), say("chief", "On it.", "chat"), edit("coder", "src/login.tsx", "a", "a\nb"), edit("coder", "src/login.test.tsx", "a\nb", "a")]
  const view = await mount({ hello: casual, lines, panes: { ...panes, table }, spend: { total: { usd: 0.41, tokens: 0, unpriced_calls: 0 }, by_phase: {} } }, { width: 110, height: 30 })
  const text = await shot(view, "On it.")
  await end(view)
  expect(text).toContain("agents · $0.41")
  expect(text).toMatch(/[⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏] chief +talk +\$0\.22/)
  expect(text).toMatch(/· clerk +idle +\$0\.00/)
  expect(text).toMatch(/[⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏] coder +edit +\$0\.19/)
  expect(text).toContain("remember email")
  expect(text).toContain("no limit · /budget")
  expect(text).toContain("changes")
  expect(text).toMatch(/coder +login\.test\.tsx +\+1−2/)
  expect(text).toMatch(/coder +login\.tsx +\+2−1/)
  // The chat is boxless on the left (about 70%), the sidebar starts at the computed column.
  const lines2 = text.split("\n")
  expect(lines2[rowOf(text, "agents ·")]!.indexOf("╭")).toBe(77)
  expect(lines2[rowOf(text, "╭─ changes")]!.indexOf("╭")).toBe(77)
  expect(text).toContain("make the login form remember the last email")
  // The old helper strip is gone.
  expect(text).not.toContain("Coder editing")
})

test("the changes box is six rows under the agents box and never grows", async () => {
  const many = Array.from({ length: 25 }, (_, i) => edit("coder", `src/f${i}.ts`, "a", "b"))
  const view = await mount({ hello: casual, lines: many }, { width: 110, height: 30 })
  const text = await shot(view, "f24.ts")
  await end(view)
  const top = rowOf(text, "╭─ changes")
  expect(text.split("\n")[top + 7]!.includes("╰")).toBe(true)
  expect(text.split("\n").filter((l) => /coder +f\d+\.ts/.test(l))).toHaveLength(6)
  expect(rowOf(text, "agents ·")).toBeLessThan(top)
})

test("the coders scroll under pinned bots, the limit stays on the last line", async () => {
  const table = [lane("chief", "idle", "", { role: "chief" }), lane("clerk", "idle", "", { role: "clerk" }), ...Array.from({ length: 12 }, (_, i) => lane(`coder-${i}`, "idle", "", { role: "coder" }))]
  const view = await mount({ hello: casual, panes: { ...panes, table } }, { width: 110, height: 30 })
  await shot(view, "chief")
  await shot(view)
  const text = await shot(view)
  await end(view)
  expect(text).toMatch(/↓ \d+ more/)
  expect(text).toContain("chief")
  expect(text).toContain("clerk")
  expect(text).toContain("no limit · /budget")
  expect(text).not.toContain("coder-11")
})

test("the limit line shows used over limit near the cap", async () => {
  const view = await mount({ hello: casual, spend: { total: { usd: 9.5, tokens: 0, unpriced_calls: 0 }, by_phase: {}, hard: 10 } })
  const text = await shot(view, "$9.50 / $10.00")
  await end(view)
  expect(text).toContain("$9.50 / $10.00")
})

test("below the minimum size one line says to widen the terminal, and the composer stays", async () => {
  for (const size of [{ width: 109, height: 40 }, { width: 120, height: 23 }]) {
    const view = await mount({ hello: casual, lines: [say("chief", "On it.", "chat")] }, size)
    const text = await shot(view, "Widen the terminal")
    await end(view)
    expect(text).toContain("Widen the terminal (110x24 or more) for /ultra, or press Esc to go back to the coding agent.")
    expect(text).not.toContain("agents ·")
    expect(text).not.toContain("On it.")
    expect(text).toContain("Ask the team")
  }
})

test("commands come from the manifest: /target and /checklist are not offered for casual, nor /shelf", async () => {
  const typed = async (draft: string) => {
    const view = await mount({ hello: casual, draft })
    const text = await shot(view)
    await end(view)
    return text
  }
  const slash = await typed("/")
  for (const word of ["/status", "/leave", "/stop"]) expect(slash).toContain(word)
  expect(slash).not.toContain("/target")
  expect(slash).not.toContain("/checklist")
  expect(slash).not.toContain("/shelf")
  expect(slash).toContain("/screen")
  expect(await typed("@")).toContain("@coder")
})

test("/status in the chat layout shows the lanes and no checklist", async () => {
  const view = await mount({ hello: casual, draft: "/status" })
  await press(() => view.mockInput.pressEnter())
  const text = await shot(view)
  await end(view)
  expect(text).toContain("ultra · casual · status")
  expect(text).not.toContain("Before code work")
  expect(text).not.toContain("Target branch")
  expect(text).toContain("Lanes")
})

test("/checklist and /target are not casual commands: typing them asks the daemon nothing", async () => {
  const calls: string[] = []
  for (const draft of ["/checklist", "/target"]) {
    const view = await mount({ hello: casual, draft, onGetChecklist: () => calls.push("get"), onAskTarget: () => calls.push("ask") })
    await press(() => view.mockInput.pressEnter())
    const text = await shot(view)
    await end(view)
    expect(text).not.toContain("ultra · casual · checklist")
  }
  expect(calls).toEqual([])
})

test("even a stray goal overlay from the daemon draws no card in the casual chat", async () => {
  const view = await mount({ hello: casual, goal })
  const text = await shot(view)
  await end(view)
  expect(text).not.toContain("Start this goal?")
  expect(text).toContain("Koma | ultra · casual")
})

test("the security layout is unchanged whether the hello names it or not", async () => {
  const draw = async (hello: HelloInfo | null) => {
    const view = await mount({ hello, lines: [say("you", "scan"), say("chief", "ok", "chat")] }, { width: 110, height: 24 })
    const text = await shot(view)
    await end(view)
    return text
  }
  for (const text of [await draw(null), await draw(security)]) {
    expect(text).toContain("Koma | secure room")
    expect(text).toContain(" secure ")
    expect(text).toContain("Message the Chief, @red for a specialist")
    expect(text).toContain("open · 0 verified")
    expect(text).not.toContain("ultra")
  }
})

test("a goal overlay from a daemon in the security layout is not drawn", async () => {
  const view = await mount({ hello: security, goal })
  const text = await shot(view)
  await end(view)
  expect(text).toContain("Koma | secure room")
  expect(text).not.toContain("Start this goal?")
})

// The activity line under the composer: a spinner and "running" while any lane runs, nothing when idle.
const RUNNING = /[⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏] running/
const busyTable = [lane("chief", "running", "", { role: "chief" }), lane("clerk", "idle", "", { role: "clerk" })]
const idleTable = [lane("chief", "idle", "", { role: "chief" }), lane("clerk", "idle", "", { role: "clerk" })]

test("the casual composer says running with a spinner while a lane runs, and the row is gone when idle", async () => {
  const idle = await mount({ hello: casual, panes: { ...panes, table: idleTable } }, { width: 110, height: 30 })
  const idleText = await shot(idle)
  await end(idle)
  expect(idleText).not.toMatch(RUNNING)
  expect(idleText).not.toContain("running")

  const view = await mount({ hello: casual, panes: { ...panes, table: busyTable } }, { width: 110, height: 30 })
  const text = await shot(view, "running")
  expect(text).toMatch(RUNNING)
  // The row sits in the footer, so the composer does not move when the line appears or goes.
  expect(text.split("\n").length).toBe(idleText.split("\n").length)
  expect(rowOf(text, "Koma |")).toBe(rowOf(idleText, "Koma |"))
  // The spinner frame moves on the room's own tick.
  const frames = new Set<string>()
  const deadline = Date.now() + 3000
  while (frames.size < 2 && Date.now() < deadline) {
    frames.add(text.match(/([⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏]) running/)?.[1] ?? "")
    frames.add((await shot(view)).match(/([⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏]) running/)?.[1] ?? "")
    await Bun.sleep(100)
  }
  await end(view)
  expect(frames.size).toBeGreaterThan(1)
})

test("the security layout never shows the running line, even with a lane busy", async () => {
  const view = await mount({ hello: security, panes: { ...panes, table: busyTable } }, { width: 110, height: 30 })
  const text = await shot(view, "Koma | secure room")
  await end(view)
  expect(text).toContain("Koma | secure room")
  expect(text).not.toMatch(RUNNING)
})

test("the agents box has one row per coder: no blank line under a coder with nothing to say", async () => {
  const hello: HelloInfo = { ...casual, lineup: [...casual.lineup, member("coder-alice", "coder", "success", "Alice", "AL"), member("coder-bob", "coder", "success", "Bob", "BO"), member("coder-carol", "coder", "success", "Carol", "CA")], lineup_total: 6 }
  const view = await mount({ hello, panes: { ...panes, table: [lane("coder-alice", "idle"), lane("coder-bob", "idle"), lane("coder-carol", "idle")], events: [], nowMs: 0 } as any }, { width: 120, height: 30 })
  const text = await shot(view, "carol")
  await end(view)
  const at = (name: string) => text.split("\n").findIndex((l) => new RegExp(`· ${name} `).test(l))
  expect(at("alice")).toBeGreaterThan(0)
  // The next coder is on the very next row.
  expect(at("bob")).toBe(at("alice") + 1)
  expect(at("carol")).toBe(at("bob") + 1)
})

test("a coder with a task keeps its second line under the name", async () => {
  const hello: HelloInfo = { ...casual, lineup: [...casual.lineup, member("coder-alice", "coder", "success", "Alice", "AL"), member("coder-bob", "coder", "success", "Bob", "BO")], lineup_total: 5 }
  const view = await mount({ hello, panes: { ...panes, table: [lane("coder-alice", "running", "code: fix the login form"), lane("coder-bob", "idle")], events: [], nowMs: 0 } as any }, { width: 120, height: 30 })
  const text = await shot(view, "fix the login form")
  await end(view)
  const rows = text.split("\n")
  const alice = rows.findIndex((l) => /alice/.test(l))
  expect(rows[alice + 1]).toContain("fix the login form")
  expect(rows.findIndex((l) => /· bob /.test(l))).toBe(alice + 2)
})

test("the chat status line explains the limits while a coder waits", async () => {
  const rows = [lane("coder", "running", "code: a"), lane("coder-bob", "waiting", "code: b", { waiting: "coding lanes 1/1" })]
  const limits = { live: 3, running: 2, coding: 1, running_code: 1 }
  const view = await mount({ hello: casual, panes: { ...panes, table: rows, events: [], nowMs: 0, limits } })
  expect(await shot(view)).toContain("coding 1/1 · live 2/3")
  await end(view)
  const quiet = await mount({ hello: casual, panes: { ...panes, table: [lane("coder", "running", "code: a")], events: [], nowMs: 0, limits: { ...limits, running_code: 0 } } })
  expect(await shot(quiet)).not.toContain("coding 0/1")
  await end(quiet)
})
