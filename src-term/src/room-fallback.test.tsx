import { expect, test } from "bun:test"
import { testRender } from "@opentui/react/test-utils"
import { act, useState } from "react"
import { RoomView } from "./room.tsx"
import { themeFor } from "./theme.ts"
import { say } from "./room-turns.ts"
import { parseRoomFrame, type FallbackLane } from "./room-link.ts"
import { GUARD_MS } from "./room-overlay.tsx"
import { fallbackChip, fallbackLine, fallbackSpec, guidedSummary, guidedTitle, guidedLanes, reasonWords } from "./room-fallback.ts"

const theme = themeFor("dark")
const counts = { open: 0, verified: 0, returned: 0, reports: 0 }
const panes: any = { lanes: "", swim: "", shelf: "", map: "", table: [], events: [], nowMs: 0 }
const member = (avatar: string, role: string) => ({ avatar, role, display: avatar, alias: "XX", origin: "preset", order: 0, ink: "success" })
const hello: any = { preset: "casual", layout: "chat", commands: ["model", "clear", "status", "leave"], lineup: [member("chief", "chief")], lineup_total: 1 }

const lanes: FallbackLane[] = [
  { avatar: "reviewer", display: "Reviewer", lane: "work", was: "Opus 4.7", reason: "no_key", now: "koma/apple" },
  { avatar: "scout", display: "Scout", lane: "chat", was: "GPT-5", reason: "provider_removed", now: "koma/apple" },
]
const models = {
  choices: [
    { id: "m1", name: "Fast", model_id: "fast-1", provider: "acme" },
    { id: "m9", name: "PlanM", model_id: "plan-1", provider: "plan", available: false, reason: "ClaudeAI (Plan) isn't available in /ultra." },
  ],
  lanes: [
    { avatar: "reviewer", display: "Reviewer", lane: "work", model: "Opus 4.7" },
    { avatar: "scout", display: "Scout", lane: "chat", model: "GPT-5" },
  ],
}

test("the frame is parsed and an unknown frame is still ignored", () => {
  expect(parseRoomFrame({ fallback: { lanes } })).toEqual({ type: "fallback", lanes })
  expect(parseRoomFrame({ fallback: { lanes: [] } })).toEqual({ type: "fallback", lanes: [] })
  expect(parseRoomFrame({ not_a_frame: {} })).toBeNull()
})

test("the prompt names every lane, warns about the free gateway and makes the safe answer the default", () => {
  const spec = fallbackSpec(lanes)
  expect(spec.title).toBe("2 lanes are waiting for your choice")
  expect(spec.lines.map((l) => l.text)).toContain(fallbackLine(lanes[0]!))
  expect(fallbackLine(lanes[1]!)).toBe("Scout · chat   was GPT-5 (provider removed)  ->  koma/apple")
  expect(spec.lines.some((l) => l.text.includes("sent there"))).toBe(true)
  expect(spec.no).toBe("Pick another model")
  expect(spec.yes).toBe("Keep free model")
  expect(spec.keys).toContain("Esc = ask later")
  expect(JSON.stringify(spec)).not.toContain("Claude Code")
  expect(reasonWords("not_signed_in")).toBe("not signed in")
  expect(reasonWords("key_rejected")).toBe("key or model rejected by the provider")
  expect(fallbackChip([])).toBe("")
  expect(fallbackChip(lanes.slice(0, 1))).toBe("1 lane waiting for your choice")
  expect(guidedTitle(guidedLanes(lanes), 1)).toBe("model · lane 2 of 2 · Scout · chat (was GPT-5)")
  expect(guidedSummary(1, 1)).toBe("1 lane answered, 1 skipped, still waiting")
})

type View = Awaited<ReturnType<typeof testRender>>
type Calls = { keep: number; later: number; done: [number, number][]; proposed: string[]; models: number }

function Harness({ calls }: { calls: Calls }) {
  const [draft, setDraft] = useState("")
  return <RoomView theme={theme} lines={[say("you", "HELLO")]} panes={panes} counts={counts} phase="connected" draft={draft} onDraft={setDraft}
    onSend={() => {}} hello={hello} ultra models={models}
    onOpenModels={() => { calls.models++ }}
    onPropose={(avatar, lane, choice) => calls.proposed.push(`${avatar}/${lane}/${choice}`)}
    fallback={{ lanes, asking: true, onKeep: () => { calls.keep++ }, onLater: () => { calls.later++ }, onDone: (a, s) => calls.done.push([a, s]) }} />
}
async function mount(calls: Calls): Promise<View> {
  let view!: View
  await act(async () => { view = await testRender(<Harness calls={calls} />, { width: 120, height: 36 }) })
  return view
}
const fresh = (): Calls => ({ keep: 0, later: 0, done: [], proposed: [], models: 0 })
async function frame(view: View) {
  await act(async () => { await view.renderOnce(); await Bun.sleep(30); await view.renderOnce() })
  return view.captureCharFrame()
}
async function press(view: View, fire: () => unknown) { await act(async () => { await fire(); await Bun.sleep(30) }) }

test("the prompt holds the lanes: Esc asks later and keeps nothing, only y keeps the free model", async () => {
  const calls = fresh()
  const view = await mount(calls)
  const shown = await frame(view)
  expect(shown).toContain("Reviewer · work")
  expect(shown).toContain("Scout · chat")
  expect(shown).toContain("Keep free model")
  expect(shown).toContain("waiting for your choice")
  // The prompt opens on its own: keys typed in its first moments (a stray y) do nothing.
  await press(view, () => view.mockInput.pressKey("y"))
  await press(view, () => view.mockInput.pressEnter())
  expect(calls).toMatchObject({ keep: 0, later: 0, models: 0 })
  await Bun.sleep(GUARD_MS + 50)
  await press(view, () => view.mockInput.pressEscape())
  expect(calls).toMatchObject({ keep: 0, later: 1 })
  // Armed: y alone only highlights Keep, Enter then keeps.
  await press(view, () => view.mockInput.pressKey("y"))
  expect(calls.keep).toBe(0)
  await press(view, () => view.mockInput.pressEnter())
  expect(calls.keep).toBe(1)
  view.renderer.destroy()
})

test("Enter picks another model: the walk lists only usable models, lane by lane, and skip leaves the lane held", async () => {
  const calls = fresh()
  const view = await mount(calls)
  await frame(view)
  await Bun.sleep(GUARD_MS + 50)
  await press(view, () => view.mockInput.pressEnter())
  expect(calls.keep).toBe(0)
  expect(calls.models).toBe(1)
  const first = await frame(view)
  expect(first).toContain("lane 1 of 2")
  expect(first).toContain("Reviewer")
  expect(first).toContain("Fast")
  expect(first).not.toContain("PlanM")
  expect(first).not.toContain("session default")
  expect(first).toContain("skip for now")
  // Skip the first lane.
  await press(view, () => view.mockInput.pressEnter())
  const second = await frame(view)
  expect(second).toContain("lane 2 of 2")
  expect(second).toContain("Scout")
  expect(calls.done).toEqual([])
  // Pick Fast for the second lane (down past the skip row).
  await press(view, () => view.mockInput.pressArrow("down"))
  await press(view, () => view.mockInput.pressEnter())
  expect(calls.proposed).toEqual(["scout/chat/m1"])
  view.renderer.destroy()
})
