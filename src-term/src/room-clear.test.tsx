import { expect, test } from "bun:test"
import { testRender } from "@opentui/react/test-utils"
import { act, useState } from "react"
import { RoomView } from "./room.tsx"
import { ClearConfirm } from "./ultra-pick.tsx"
import { EMPTY_SHELF, clearSpec, escBacksOut } from "./ultra-pick.ts"
import { themeFor } from "./theme.ts"
import type { HelloInfo, WipeInfo } from "./room-link.ts"

const theme = themeFor("dark")
const counts = { open: 0, verified: 0, returned: 0, reports: 0 }
const panes = { lanes: "", swim: "", shelf: "", map: "" }
const member = (avatar: string, role: string) => ({ avatar, role, display: avatar, alias: "XX", origin: "preset", order: 0, ink: "success" })
const lineup = [member("chief", "chief"), member("coder", "coder")]
const info: WipeInfo = { token: "t", lanes_running: 0, tasks_unmerged: 0, files_changed: 0, integration_ahead: 0, shelf_items: 3, lanes: 2, worktrees: [], empty: false }

const presets: Record<string, HelloInfo> = {
  casual: { preset: "casual", layout: "chat", commands: ["model", "minion", "clear", "status", "budget", "leave"], lineup, lineup_total: 2 },
  ultracode: { preset: "ultracode", layout: "swarm", commands: ["model", "minion", "clear", "status", "budget", "target", "checklist", "lane", "tasks", "land", "leave"], lineup, lineup_total: 2 },
  // The security preset inside /ultra: its own vocabulary, plus /minion and /clear.
  security: { preset: "security", layout: "security", commands: ["model", "minion", "clear", "status", "budget", "shelf", "trajectory", "report", "leave"], lineup: [], lineup_total: 0 },
}

/** The room the way RoomScreen wires it: /clear opens the confirm as an overlay above the composer. */
function Harness({ hello, calls, onClear }: { hello: HelloInfo; calls: string[]; onClear?: () => void }) {
  const [draft, setDraft] = useState("")
  const [asking, setAsking] = useState(false)
  const overlay = asking ? { spec: clearSpec(hello.preset, info), onAnswer: (yes: boolean) => { calls.push(yes ? "yes" : "no"); setAsking(false) } } : null
  return <RoomView overlay={overlay} theme={theme} lines={[]} panes={panes} counts={counts} phase="connected" draft={draft} onDraft={setDraft}
    onSend={(t) => calls.push(`send:${t ?? draft}`)} hello={hello} ultra onClear={onClear ?? (() => { calls.push("clear"); setAsking(true) })} />
}
type View = Awaited<ReturnType<typeof testRender>>
async function mount(hello: HelloInfo, calls: string[], onClear?: () => void) {
  let view!: View
  await act(async () => { view = await testRender(<Harness hello={hello} calls={calls} onClear={onClear} />, { width: 120, height: 32 }) })
  return view
}
async function frame(view: View) {
  await act(async () => { await view.renderOnce(); await Bun.sleep(30); await view.renderOnce() })
  return view.captureCharFrame()
}
async function type(view: View, text: string) { await act(async () => { await view.mockInput.typeText(text); await Bun.sleep(30) }) }
async function key(fire: () => unknown) { await act(async () => { await fire(); await Bun.sleep(30) }) }

for (const name of Object.keys(presets)) {
  test(`${name}: typing /clear shows the confirm, never reaches the chief, and /preset is gone`, async () => {
    const calls: string[] = []
    const view = await mount(presets[name]!, calls)
    await type(view, "/cl")
    expect(await frame(view)).toContain("/clear")
    await type(view, "ear")
    await key(() => view.mockInput.pressEnter())
    const text = await frame(view)
    await act(async () => { await view.dispose() })
    expect(calls).toEqual(["clear"])
    expect(text).toContain("Clear this /ultra room?")
    expect(text).toContain("[ No, keep it ]")
    expect(text).toContain("[ Yes, clear ]")
    expect(text).toContain("Enter = No · y = Yes · Esc = No")
    // The room stays in view: the composer is still on screen under the overlay.
    expect(text).toContain("Koma |")
  })

  test(`${name}: /preset is no longer a command`, async () => {
    const calls: string[] = []
    const view = await mount(presets[name]!, calls)
    await type(view, "/pre")
    const hints = await frame(view)
    await act(async () => { await view.dispose() })
    expect(hints).not.toContain("switch")
    expect(calls).toEqual([])
  })
}

test("a room that lists /clear but is given no way to clear says so instead of sending it to the chief", async () => {
  const calls: string[] = []
  let view!: View
  await act(async () => {
    view = await testRender(<RoomView theme={theme} lines={[]} panes={panes} counts={counts} phase="connected" draft="/clear" onDraft={() => {}} onSend={(t) => calls.push(String(t))} hello={presets.casual} ultra />, { width: 120, height: 32 })
  })
  await key(() => view.mockInput.pressEnter())
  const text = await frame(view)
  await act(async () => { await view.dispose() })
  expect(calls).toEqual([])
  expect(text).toContain("this room cannot be cleared from here")
})

test("the confirm starts on No: Enter and Esc answer No, y answers Yes", async () => {
  for (const [fire, want] of [
    [(v: View) => v.mockInput.pressEnter(), "no"],
    [(v: View) => v.mockInput.pressEscape(), "no"],
    [(v: View) => v.mockInput.typeText("y"), "yes"],
  ] as const) {
    const answers: boolean[] = []
    let view!: View
    await act(async () => { view = await testRender(<ClearConfirm theme={theme} current="ultracode" info={info} onAnswer={(y) => answers.push(y)} />, { width: 120, height: 32 }) })
    const text = await frame(view)
    expect(text).toContain("its worktrees and the ultra/<id>/* branches")
    await key(() => fire(view))
    await act(async () => { await view.dispose() })
    expect(answers).toEqual([want === "yes"])
  }
})

test("casual: /target and /checklist show a short hint and never reach the chief", async () => {
  for (const word of ["/target", "/checklist"]) {
    const calls: string[] = []
    let view!: View
    await act(async () => {
      view = await testRender(<RoomView theme={theme} lines={[]} panes={panes} counts={counts} phase="connected" draft={word} onDraft={() => {}} onSend={(t) => calls.push(String(t))} hello={presets.casual} ultra />, { width: 120, height: 32 })
    })
    await key(() => view.mockInput.pressEnter())
    const text = await frame(view)
    await act(async () => { await view.dispose() })
    expect(calls).toEqual([])
    expect(text).toContain("Casual has no target branch.")
  }
})

test("/clear waiting for the daemon's summary can be backed out of with Esc; the confirm and the wipe cannot", () => {
  expect(escBacksOut("ask")).toBe(true)
  expect(escBacksOut("confirm")).toBe(false)
  expect(escBacksOut("wiping")).toBe(false)
  expect(escBacksOut(undefined)).toBe(false)
})

test("a wipe leaves the shelf screens empty so a re-picked room never shows the old notes", () => {
  expect(EMPTY_SHELF).toEqual({ browse: null, notes: null, item: null })
})
