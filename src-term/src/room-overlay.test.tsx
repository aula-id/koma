import { expect, test } from "bun:test"
import { testRender } from "@opentui/react/test-utils"
import { act, useState } from "react"
import { RoomView } from "./room.tsx"
import { themeFor } from "./theme.ts"
import { overlayKey, overlayRows, type OverlaySpec } from "./room-overlay.ts"
import { say } from "./room-turns.ts"

const theme = themeFor("dark")
const counts = { open: 0, verified: 0, returned: 0, reports: 0 }
const panes: any = { lanes: "", swim: "", shelf: "", map: "", table: [], events: [], nowMs: 0 }
const member = (avatar: string, role: string) => ({ avatar, role, display: avatar, alias: "XX", origin: "preset", order: 0, ink: "success" })
const hello: any = { preset: "casual", layout: "chat", commands: ["model", "minion", "clear", "status", "budget", "leave"], lineup: [member("chief", "chief")], lineup_total: 1 }

const full: OverlaySpec = { title: "Clear this room?", lines: [{ text: "This deletes the chat." }, { text: "This cannot be undone.", tone: "warn" }], no: "No, keep it", yes: "Yes, clear" }
const backOnly: OverlaySpec = { title: "Land it?", lines: [{ text: "Would refuse: tree not clean." }], no: "Back", yes: null }

type View = Awaited<ReturnType<typeof testRender>>

function Harness({ spec, answers, sent }: { spec: OverlaySpec; answers: boolean[]; sent: string[] }) {
  const [draft, setDraft] = useState("")
  const [open, setOpen] = useState(true)
  const chat = [say("you", "HELLO-FROM-THE-CHIEF")]
  return <RoomView theme={theme} lines={chat} panes={panes} counts={counts} phase="connected" draft={draft} onDraft={setDraft}
    onSend={(t) => sent.push(t ?? draft)} hello={hello} ultra
    overlay={open ? { spec, onAnswer: (yes) => { answers.push(yes); setOpen(false) } } : null} />
}
async function mount(spec: OverlaySpec, answers: boolean[] = [], sent: string[] = []): Promise<View> {
  let view!: View
  await act(async () => { view = await testRender(<Harness spec={spec} answers={answers} sent={sent} />, { width: 120, height: 32 }) })
  return view
}
async function frame(view: View) {
  await act(async () => { await view.renderOnce(); await Bun.sleep(30); await view.renderOnce() })
  return view.captureCharFrame()
}
async function press(view: View, fire: () => unknown) { await act(async () => { await fire(); await Bun.sleep(30) }) }

test("renders_full_width_directly_above_the_composer_with_chat_visible", async () => {
  const view = await mount(full)
  const rows = (await frame(view)).split("\n")
  await act(async () => { await view.dispose() })
  const chat = rows.findIndex((r) => r.includes("HELLO-FROM-THE-CHIEF"))
  const top = rows.findIndex((r) => r.includes("Clear this room?"))
  const composerTop = rows.findIndex((r, i) => i > top && r.includes("secure") === false && /^\s*╭/.test(r) && r.includes("╮"))
  expect(chat).toBeGreaterThanOrEqual(0)
  expect(top).toBeGreaterThan(chat)
  expect(composerTop).toBeGreaterThan(top)
  // The overlay's bottom border is the row just above the Koma header of the composer, and the composer border sits below it.
  const bottom = rows.findIndex((r, i) => i > top && /^\s*╰.*╯\s*$/.test(r))
  expect(bottom).toBeGreaterThan(top)
  expect(bottom).toBeLessThan(composerTop)
  const width = (row: string) => row.trimEnd().length
  expect(width(rows[top]!)).toBe(width(rows[composerTop]!))
  expect(width(rows[bottom]!)).toBe(width(rows[top]!))
})

test("enter_and_esc_answer_no_and_y_answers_yes", async () => {
  for (const [name, fire, want] of [
    ["enter", (v: View) => v.mockInput.pressEnter(), false],
    ["esc", (v: View) => v.mockInput.pressEscape(), false],
    ["y", (v: View) => v.mockInput.pressKey("y"), true],
  ] as const) {
    const answers: boolean[] = []
    const view = await mount(full, answers)
    await press(view, () => fire(view))
    await act(async () => { await view.dispose() })
    expect({ name, answers }).toEqual({ name, answers: [want] })
  }
})

test("no_yes_spec_shows_only_back", async () => {
  const answers: boolean[] = []
  const view = await mount(backOnly, answers)
  await press(view, () => view.mockInput.pressKey("y"))
  const text = await frame(view)
  expect(answers).toEqual([])
  expect(text).toContain("[ Back ]")
  expect(text).not.toContain("Yes")
  await press(view, () => view.mockInput.pressEnter())
  await act(async () => { await view.dispose() })
  expect(answers).toEqual([false])
})

test("the_composer_ignores_typing_while_the_overlay_is_open", async () => {
  const sent: string[] = []
  const view = await mount(full, [], sent)
  await press(view, () => view.mockInput.typeText("hi there"))
  const text = await frame(view)
  await act(async () => { await view.dispose() })
  expect(text).not.toContain("hi there")
  expect(sent).toEqual([])
})

test("keys and rows: the pure parts", () => {
  expect(overlayKey(true, true, { name: "return" })).toEqual({ yes: true, answer: true })
  expect(overlayKey(false, true, { name: "return" })).toEqual({ yes: false, answer: false })
  expect(overlayKey(false, true, { name: "tab" })).toEqual({ yes: true })
  expect(overlayKey(false, false, { name: "y" })).toEqual({ yes: false })
  expect(overlayKey(false, false, { name: "q" })).toEqual({ yes: false, answer: false })
  const long: OverlaySpec = { ...full, lines: Array.from({ length: 20 }, (_, i) => ({ text: `row ${i}` })) }
  const cut = overlayRows(long, 80, 5, 3)
  expect(cut.scroll).toBe(true)
  expect(cut.shown.map((l) => l.text)).toEqual(["row 3", "row 4", "row 5", "row 6", "row 7"])
  expect(overlayRows(full, 80, 5).scroll).toBe(false)
})
