import { expect, test } from "bun:test"
import { testRender } from "@opentui/react/test-utils"
import { act } from "react"
import { RoomView } from "./room.tsx"
import { say, type Line } from "./room-turns.ts"
import { themeFor } from "./theme.ts"
import type { ChecklistSlot, HelloInfo, LaneInfo, TargetAsk, TargetValue } from "./room-link.ts"

const theme = themeFor("dark")
const counts = { open: 0, verified: 0, returned: 0, reports: 0 }
const panes = { lanes: "", swim: "", shelf: "", map: "" }

const member = (avatar: string, role: string, ink: string, display: string, alias: string) => ({ avatar, role, display, alias, origin: "preset", order: 0, ink })
const casual: HelloInfo = {
  preset: "casual",
  layout: "chat",
  commands: ["model", "minion", "preset", "status", "budget", "target", "checklist", "leave"],
  lineup: [member("chief", "chief", "accent", "Chief", "CF"), member("clerk", "clerk", "success", "Clerk", "CK"), member("coder", "coder", "success", "Coder", "CD")],
  lineup_total: 3,
}
const security: HelloInfo = { preset: "security", layout: "security", commands: ["model", "status", "shelf"], lineup: [], lineup_total: 0 }

const lane = (avatar: string, phase: string, task = "", extra: Partial<LaneInfo> = {}): LaneInfo => ({
  avatar, display: avatar[0]!.toUpperCase() + avatar.slice(1), alias: avatar.slice(0, 2).toUpperCase(), role: avatar, lane: "work", phase, task,
  started_ms: 0, last_event_ms: 0, steps: 1, last_tool: "", error: "", ...extra,
})

const emptyTarget: ChecklistSlot[] = [{ slot: "target_branch", hard: true }]
const setTarget: ChecklistSlot[] = [{ slot: "target_branch", hard: true, value: { kind: "branch", name: "feat/login" }, set_by: "user" }]
const ask: TargetAsk = { reason: "", current: "feat/login", default_branch: "main", candidates: ["feat/login", "main"], repo: true }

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
  const view = await mount({ hello: casual, checklist: setTarget, lines: [say("you", "make the login form remember the email"), say("chief", "On it.", "chat")] })
  const text = await shot(view)
  await end(view)
  expect(text).toContain("Koma | ultra · casual")
  expect(text).toContain("✓ target feat/login")
  expect(text).toContain(" casual ")
  expect(text).toContain("Ask the team")
  expect(text).toContain("make the login form remember the email")
  expect(text).not.toContain("secure")
  expect(text).not.toContain("Message the Chief")
})

test("the chat layout shows one transcript, never the split or team panes", async () => {
  const lines: Line[] = [say("you", "hi"), say("chief", "To the team", undefined, "team"), say("chief", "Hello", "chat", "user")]
  const view = await mount({ hello: casual, checklist: setTarget, lines, screen: "split" })
  const text = await shot(view, "To the team")
  await end(view)
  expect(text).not.toContain("┌")
  expect(text).toContain("To the team")
  expect(text).toContain("Hello")
})

test("an empty target is red in the header and a strip above the composer says code work waits", async () => {
  const view = await mount({ hello: casual, checklist: emptyTarget })
  const text = await shot(view)
  await end(view)
  expect(text).toContain("✗ no target · /target")
  expect(text).toContain("✗ target branch not set · code work waits · /target")
})

test("a set target removes the strip", async () => {
  const view = await mount({ hello: casual, checklist: setTarget })
  const text = await shot(view)
  await end(view)
  expect(text).not.toContain("code work waits")
})

const edit = (author: string, path: string, old: string, next: string): Line => ({ id: `${author}-${path}`, author, lane: "work", items: [{ kind: "tool", id: path, name: "edit", args: JSON.stringify({ path, old, new: next }), result: { ok: true, text: "" } }] })
const rowOf = (text: string, needle: string) => text.split("\n").findIndex((l) => l.includes(needle))

test("the casual layout is the chat, then a sidebar of the agents box over the changes box", async () => {
  const table = [lane("chief", "running", "", { role: "chief", spend_usd: 0.22 }), lane("clerk", "idle", "", { role: "clerk" }), lane("coder", "running", "code: remember email", { role: "coder", last_tool: "edit", spend_usd: 0.19 })]
  const lines = [say("you", "make the login form remember the last email"), say("chief", "On it.", "chat"), edit("coder", "src/login.tsx", "a", "a\nb"), edit("coder", "src/login.test.tsx", "a\nb", "a")]
  const view = await mount({ hello: casual, checklist: setTarget, lines, panes: { ...panes, table }, spend: { total: { usd: 0.41, tokens: 0, unpriced_calls: 0 }, by_phase: {} } }, { width: 110, height: 30 })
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
  const view = await mount({ hello: casual, checklist: setTarget, lines: many }, { width: 110, height: 30 })
  const text = await shot(view, "f24.ts")
  await end(view)
  const top = rowOf(text, "╭─ changes")
  expect(text.split("\n")[top + 7]!.includes("╰")).toBe(true)
  expect(text.split("\n").filter((l) => /coder +f\d+\.ts/.test(l))).toHaveLength(6)
  expect(rowOf(text, "agents ·")).toBeLessThan(top)
})

test("the coders scroll under pinned bots, the limit stays on the last line", async () => {
  const table = [lane("chief", "idle", "", { role: "chief" }), lane("clerk", "idle", "", { role: "clerk" }), ...Array.from({ length: 12 }, (_, i) => lane(`coder-${i}`, "idle", "", { role: "coder" }))]
  const view = await mount({ hello: casual, checklist: setTarget, panes: { ...panes, table } }, { width: 110, height: 30 })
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
  const view = await mount({ hello: casual, checklist: setTarget, spend: { total: { usd: 9.5, tokens: 0, unpriced_calls: 0 }, by_phase: {}, hard: 10 } })
  const text = await shot(view, "$9.50 / $10.00")
  await end(view)
  expect(text).toContain("$9.50 / $10.00")
})

test("below the minimum size one line says to widen the terminal, and the composer stays", async () => {
  for (const size of [{ width: 109, height: 40 }, { width: 120, height: 23 }]) {
    const view = await mount({ hello: casual, checklist: setTarget, lines: [say("chief", "On it.", "chat")] }, size)
    const text = await shot(view, "Widen the terminal")
    await end(view)
    expect(text).toContain("Widen the terminal (110x24 or more) for /ultra, or press Esc to go back to the coding agent.")
    expect(text).not.toContain("agents ·")
    expect(text).not.toContain("On it.")
    expect(text).toContain("Ask the team")
  }
})

test("commands come from the manifest: /target and /checklist are offered, /shelf and /screen are not", async () => {
  const typed = async (draft: string) => {
    const view = await mount({ hello: casual, checklist: setTarget, draft })
    const text = await shot(view)
    await end(view)
    return text
  }
  const slash = await typed("/")
  for (const word of ["/target", "/checklist", "/status", "/leave", "/stop"]) expect(slash).toContain(word)
  expect(slash).not.toContain("/shelf")
  expect(slash).not.toContain("/screen")
  expect(await typed("@")).toContain("@coder")
})

test("/status in the chat layout puts the checklist rows above the lanes", async () => {
  const view = await mount({ hello: casual, checklist: emptyTarget, draft: "/status" })
  await press(() => view.mockInput.pressEnter())
  const text = await shot(view)
  await end(view)
  expect(text).toContain("ultra · casual · status")
  expect(text).toContain("Before code work")
  expect(text).toContain("✗ Target branch   not set        required · code work waits")
  expect(text).toContain("Lanes")
})

test("/checklist opens the card, asks the daemon for a fresh one, and t opens the target card", async () => {
  const calls: string[] = []
  const view = await mount({ hello: casual, checklist: emptyTarget, draft: "/checklist", onGetChecklist: () => calls.push("get"), onAskTarget: () => calls.push("ask") })
  await press(() => view.mockInput.pressEnter())
  const text = await shot(view)
  expect(text).toContain("ultra · casual · checklist")
  expect(text).toContain("t set target branch · Esc back")
  expect(calls).toEqual(["get"])
  await press(() => view.mockInput.pressKey("t"))
  await shot(view)
  await end(view)
  expect(calls).toEqual(["get", "ask"])
})

test("/target asks the daemon for the card and clears the draft", async () => {
  const calls: string[] = []
  const drafts: string[] = []
  const view = await mount({ hello: casual, checklist: emptyTarget, draft: "/target", onAskTarget: () => calls.push("ask"), onDraft: (d) => drafts.push(d) })
  await press(() => view.mockInput.pressEnter())
  await shot(view)
  await end(view)
  expect(calls).toEqual(["ask"])
  expect(drafts.at(-1)).toBe("")
})

test("the casual card asks once, with Enter and Esc meaning No and y meaning Yes", async () => {
  const picks: Array<[TargetValue | null, boolean]> = []
  const open = async () => mount({ hello: casual, checklist: emptyTarget, ask, onTarget: (t, c) => picks.push([t, c]) })
  let view = await open()
  const text = await shot(view)
  expect(text).toContain("Code changes go on feat/login?")
  expect(text).toContain("[ No, not now ]")
  expect(text).toContain("[ Yes, use feat/login ]")
  expect(text).toContain("Enter = No · y = Yes · Esc = No")
  expect(text).toContain("You commit from the chat as usual.")
  expect(text).not.toContain("Ask the team")
  await press(() => view.mockInput.pressEnter())
  await end(view)
  view = await open()
  await press(() => view.mockInput.pressKey("y"))
  await end(view)
  view = await open()
  await press(() => view.mockInput.pressEscape())
  await end(view)
  expect(picks).toEqual([[null, false], [{ kind: "branch", name: "feat/login" }, false], [null, false]])
})

test("with a target already set, Esc and No on the casual card keep it: no clear is sent", async () => {
  const picks: Array<[TargetValue | null, boolean]> = []
  const kept: string[] = []
  const setSlot = [{ slot: "target_branch", hard: true, value: { kind: "branch" as const, name: "feat/login" }, set_by: "user" as const }]
  const open = async () => mount({ hello: casual, checklist: setSlot, ask, onTarget: (t, c) => picks.push([t, c]), onKeepTarget: () => kept.push("kept") })
  let view = await open()
  await press(() => view.mockInput.pressEscape())
  await end(view)
  view = await open()
  await press(() => view.mockInput.pressEnter())
  await end(view)
  expect(picks).toEqual([])
  expect(kept).toEqual(["kept", "kept"])
})

test("arrows move to Yes and Enter then confirms it; the card sets the default branch only with its warning", async () => {
  const picks: Array<[TargetValue | null, boolean]> = []
  const view = await mount({ hello: casual, checklist: emptyTarget, ask: { ...ask, current: "main" }, onTarget: (t, c) => picks.push([t, c]) })
  const text = await shot(view)
  expect(text).toContain("⚠ main is your default branch")
  await press(() => view.mockInput.pressArrow("right"))
  await press(() => view.mockInput.pressEnter())
  await end(view)
  expect(picks).toEqual([[{ kind: "branch", name: "main" }, true]])
})

test("a detached HEAD has no Yes, and outside a repo Yes edits in place", async () => {
  const detached = await mount({ hello: casual, ask: { ...ask, current: "", detached: "3f2a91c" } })
  const a = await shot(detached)
  await end(detached)
  expect(a).toContain("detached at 3f2a91c")
  expect(a).not.toContain("[ Yes")
  const picks: Array<TargetValue | null> = []
  const folder = await mount({ hello: casual, ask: { ...ask, repo: false, current: "" }, onTarget: (t) => picks.push(t) })
  const b = await shot(folder)
  expect(b).toContain("[ Yes, edit in place ]")
  await press(() => folder.mockInput.pressKey("y"))
  await end(folder)
  expect(picks).toEqual([{ kind: "workspace" }])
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

test("a target card from a daemon in the security layout is not drawn", async () => {
  const view = await mount({ hello: security, ask })
  const text = await shot(view)
  await end(view)
  expect(text).toContain("Koma | secure room")
  expect(text).not.toContain("Code changes go on")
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
