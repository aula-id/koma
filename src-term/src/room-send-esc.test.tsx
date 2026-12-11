import { expect, test } from "bun:test"
import { testRender } from "@opentui/react/test-utils"
import { act, useState } from "react"
import { RoomView } from "./room.tsx"
import { themeFor } from "./theme.ts"
import type { HelloInfo } from "./room-link.ts"

const theme = themeFor("dark")
const counts = { open: 0, verified: 0, returned: 0, reports: 0 }
const panes = { lanes: "", swim: "", shelf: "", map: "" }
const member = (avatar: string, role: string) => ({ avatar, role, display: avatar, alias: "XX", origin: "preset", order: 0, ink: "success" })
const hello: HelloInfo = { preset: "casual", layout: "chat", commands: ["model", "minion", "clear", "status", "budget", "leave"], lineup: [member("chief", "chief")], lineup_total: 1 }

function Harness({ sent }: { sent: string[] }) {
  const [draft, setDraft] = useState("")
  return <RoomView theme={theme} lines={[]} panes={panes} counts={counts} phase="connected" draft={draft} onDraft={setDraft}
    onSend={(t) => { sent.push(t ?? draft); setDraft("") }} hello={hello} ultra />
}
type View = Awaited<ReturnType<typeof testRender>>
async function mount(sent: string[]) {
  let view!: View
  await act(async () => { view = await testRender(<Harness sent={sent} />, { width: 120, height: 32 }) })
  return view
}
async function frame(view: View) {
  await act(async () => { await view.renderOnce(); await Bun.sleep(30); await view.renderOnce() })
  return view.captureCharFrame()
}
async function type(view: View, text: string) { await act(async () => { await view.mockInput.typeText(text); await Bun.sleep(30) }) }
async function key(fire: () => unknown) { await act(async () => { await fire(); await Bun.sleep(30) }) }
const composerLine = (text: string) => text.split("\n").filter((l) => l.includes("│")).join("\n")

test("Esc on the slash list does not bring back a message that was just sent", async () => {
  const sent: string[] = []
  const view = await mount(sent)
  await type(view, "hellothere")
  await key(() => view.mockInput.pressEnter())
  expect(sent).toEqual(["hellothere"])
  expect(await frame(view)).not.toContain("hellothere")
  await type(view, "/")
  expect(await frame(view)).toContain("/clear")
  await key(() => view.mockInput.pressEscape())
  const after = await frame(view)
  await act(async () => { await view.dispose() })
  expect(after).not.toContain("hellothere")
  expect(composerLine(after)).toContain("/")
  expect(sent).toEqual(["hellothere"])
})

test("a dismissed slash list opens again when typing continues", async () => {
  const view = await mount([])
  await type(view, "/")
  await key(() => view.mockInput.pressEscape())
  expect(await frame(view)).not.toContain("/clear")
  await type(view, "c")
  const text = await frame(view)
  await act(async () => { await view.dispose() })
  expect(text).toContain("/clear")
})

test("Esc twice still clears a typed draft", async () => {
  const view = await mount([])
  await type(view, "keepme")
  await key(() => view.mockInput.pressEscape())
  await key(() => view.mockInput.pressEscape())
  const text = await frame(view)
  await act(async () => { await view.dispose() })
  expect(text).not.toContain("keepme")
})

test("Esc on the slash list does not bring back a sent message after the draft was once emptied by backspace", async () => {
  const sent: string[] = []
  const view = await mount(sent)
  await act(async () => {
    await view.mockInput.typeText("a")
    view.mockInput.pressBackspace()
    await view.mockInput.typeText("hello")
    await Bun.sleep(30)
  })
  await key(() => view.mockInput.pressEnter())
  expect(sent).toEqual(["hello"])
  await type(view, "/")
  expect(await frame(view)).toContain("/clear")
  await key(() => view.mockInput.pressEscape())
  const after = await frame(view)
  await act(async () => { await view.dispose() })
  expect(after).not.toContain("hello")
})

test("Esc on the slash list after a popup command ran does not bring back the last sent message", async () => {
  const sent: string[] = []
  const view = await mount(sent)
  await type(view, "hello")
  await key(() => view.mockInput.pressEnter())
  await type(view, "/")
  await key(() => view.mockInput.pressEnter())
  await type(view, "/")
  await key(() => view.mockInput.pressEscape())
  const after = await frame(view)
  await act(async () => { await view.dispose() })
  expect(after).not.toContain("hello")
})

test("Esc twice empties the box after the draft was once emptied by backspace", async () => {
  const view = await mount([])
  await act(async () => {
    await view.mockInput.typeText("a")
    view.mockInput.pressBackspace()
    await view.mockInput.typeText("keepme")
    await Bun.sleep(30)
  })
  await key(() => view.mockInput.pressEscape())
  await key(() => view.mockInput.pressEscape())
  const text = await frame(view)
  await act(async () => { await view.dispose() })
  expect(composerLine(text)).not.toContain("keepme")
})

test("Up on the empty box after a send does not bring back an older cleared draft", async () => {
  const sent: string[] = []
  const view = await mount(sent)
  await type(view, "older")
  await key(() => view.mockInput.pressEscape())
  await key(() => view.mockInput.pressEscape())
  await type(view, "newer")
  await key(() => view.mockInput.pressEnter())
  await key(() => view.mockInput.pressArrow("up"))
  const text = await frame(view)
  await act(async () => { await view.dispose() })
  expect(sent).toEqual(["newer"])
  expect(composerLine(text)).not.toContain("older")
  expect(composerLine(text)).not.toContain("newer")
})
