import { expect, test } from "bun:test"
import { testRender } from "@opentui/react/test-utils"
import { act, useState } from "react"
import { RoomView, closedNotice } from "./room.tsx"
import { themeFor } from "./theme.ts"
import type { Proposal } from "./room-link.ts"

const theme = themeFor("dark")
const panes: any = { lanes: "", swim: "", shelf: "", map: "", table: [], events: [], nowMs: 0 }
const counts = { open: 0, verified: 0, returned: 0, reports: 0 }
const plan = "ClaudeAI (Plan) isn't available in /ultra: it allows 2 sessions per machine, shared with your coding chat, too few for a team."
const models = {
  choices: [
    { id: "m1", name: "Fast", model_id: "fast-1", provider: "acme" },
    { id: "m9", name: "PlanM", model_id: "plan-1", provider: "claude", available: false, reason: plan },
  ],
  lanes: [{ avatar: "chief", display: "Chief", lane: "chat", model: "session default" }],
}
const proposal: Proposal = { id: "p1", what: "model", title: "Save Fast for Chief (chat) for every project?", body: "Every Casual room picks it up.", warnings: [], base_revision: "ab12" }

type Calls = { propose: string[][]; decide: [boolean][]; set: string[][] }

async function room(ultra: boolean) {
  const calls: Calls = { propose: [], decide: [], set: [] }
  function H() {
    const [p, setP] = useState<Proposal | null>(null)
    return (
      <box flexDirection="column" flexGrow={1} paddingLeft={2} paddingRight={2}>
        <RoomView
          theme={theme} lines={[]} panes={panes} counts={counts} phase="connected" draft="/model" onDraft={() => {}} onSend={() => {}}
          models={models} onOpenModels={() => {}} onSetModel={(a, l, m) => calls.set.push([a, l, m])}
          ultra={ultra} proposal={p}
          onPropose={(a, l, c) => { calls.propose.push([a, l, c]); setP(proposal) }}
          onDecide={(yes) => { calls.decide.push([yes]); setP(null) }}
        />
      </box>
    )
  }
  let view!: Awaited<ReturnType<typeof testRender>>
  await act(async () => { view = await testRender(<H />, { width: 100, height: 28 }) })
  const text = async () => { await act(async () => { await new Promise((r) => setTimeout(r, 40)); await view.renderOnce() }); return view.captureCharFrame() }
  const enter = async () => { await act(async () => { await view.mockInput.pressEnter() }) }
  const down = async () => { await act(async () => { view.mockInput.pressArrow("down") }) }
  await enter() // opens /model
  await enter() // the only minion; its only lane is chat, so the model step is next
  return { view, calls, text, enter, down, press: (k: string) => act(async () => { if (k === "\x1b") view.mockInput.pressEscape(); else view.mockInput.pressKeys([k]); await new Promise((r) => setTimeout(r, 40)) }), close: () => act(async () => { await view.dispose() }) }
}

test("an ultra room lists the Plan row disabled with the canonical line and never proposes it", async () => {
  const r = await room(true)
  let t = await r.text()
  expect(t).toContain("ultra · model")
  expect(t).toContain("PlanM")
  expect(t).toContain("not available")
  expect(t).toContain("ClaudeAI (Plan) isn't available in /ultra")
  await r.down() // Fast
  await r.down() // PlanM
  await r.enter()
  expect(r.calls.propose).toEqual([])
  t = await r.text()
  expect(t).toContain("ClaudeAI (Plan) isn't available in /ultra")
  await r.close()
})

test("an ultra room proposes instead of applying, and the prompt opens on No", async () => {
  const r = await room(true)
  await r.down() // session default -> Fast
  await r.enter()
  expect(r.calls.propose).toEqual([["chief", "chat", "m1"]])
  expect(r.calls.set).toEqual([])
  const t = await r.text()
  expect(t).toContain("Save Fast for Chief (chat) for every project?")
  expect(t).toContain("▸ [ No, discard ]")
  expect(t).toContain("[ Yes, save ]")
  // Enter on the default answers No.
  await r.enter()
  expect(r.calls.decide).toEqual([[false]])
  await r.close()
})

test("the prompt answers Yes on y and on Tab then Enter, and No on Esc", async () => {
  for (const [keys, want] of [[["y"], true], [["\t", "\r"], true], [["\x1b"], false]] as const) {
    const r = await room(true)
    await r.down()
    await r.enter()
    for (const k of keys) await r.press(k)
    expect(r.calls.decide).toEqual([[want]])
    await r.close()
  }
})

test("a secure room still applies a model at once and shows no prompt", async () => {
  const r = await room(false)
  await r.down()
  await r.enter()
  expect(r.calls.set).toEqual([["chief", "chat", "m1"]])
  expect(r.calls.propose).toEqual([])
  expect(await r.text()).not.toContain("every project")
  await r.close()
})

test("a closed proposal leaves a line only for saved and discarded", () => {
  expect([closedNotice("saved"), closedNotice("discarded"), closedNotice("conflict"), closedNotice("expired")]).toEqual(["Saved for every project.", "Not saved.", "", ""])
})
