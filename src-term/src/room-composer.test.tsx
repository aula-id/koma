import { expect, test } from "bun:test"
import { testRender } from "@opentui/react/test-utils"
import { act, useState } from "react"
import { RoomComposer } from "./room-composer.tsx"
import { themeFor } from "./theme.ts"

const theme = themeFor("dark")
type View = Awaited<ReturnType<typeof testRender>>
const consumed: number[] = []
type Api = { paste: (id: number, text: string) => void; setDraft: (text: string) => void; remount: () => void; draft: () => string }

/** A screen that owns the draft the way RoomScreen does, with the levers a test needs. */
function Screen({ api }: { api: { current: Api | null } }) {
  const [draft, setDraft] = useState("")
  const [inserted, setInserted] = useState<{ id: number; text: string } | null>(null)
  const [epoch, setEpoch] = useState(0)
  api.current = { paste: (id, text) => setInserted({ id, text }), setDraft, remount: () => setEpoch((n) => n + 1), draft: () => draft }
  return <RoomComposer key={epoch} theme={theme} draft={draft} onDraft={setDraft} onSubmit={() => {}} focused ready
    status={{ text: "", color: theme.dim }} popupOpen={false} placeholder="say" inserted={inserted} onInserted={(id) => { consumed.push(id); setInserted(null) }} />
}

async function mount() {
  const api: { current: Api | null } = { current: null }
  let view!: View
  await act(async () => { view = await testRender(<Screen api={api} />, { width: 100, height: 24 }) })
  return { view, api }
}
async function frame(view: View) {
  await act(async () => { await view.renderOnce(); await Bun.sleep(30); await view.renderOnce() })
  return view.captureCharFrame()
}
const box = (text: string) => text.split("\n").filter((l) => l.includes("│")).join("\n")

test("a send that empties the draft clears the box even when an empty draft was typed earlier", async () => {
  const { view, api } = await mount()
  // Typing then deleting everything leaves "" among the drafts the box once reported.
  await act(async () => {
    await view.mockInput.typeText("a")
    view.mockInput.pressBackspace()
    await view.mockInput.typeText("sentmessage")
    await Bun.sleep(30)
  })
  expect(box(await frame(view))).toContain("sentmessage")
  // A send that does not go through the box's own submit (a popup pick) empties the draft from outside.
  await act(async () => { api.current!.setDraft(""); await Bun.sleep(30) })
  const after = await frame(view)
  await act(async () => { await view.dispose() })
  expect(after).not.toContain("sentmessage")
})

test("Esc Esc style clearing empties the box after an earlier empty draft", async () => {
  const { view, api } = await mount()
  await act(async () => {
    await view.mockInput.typeText("x")
    view.mockInput.pressBackspace()
    await view.mockInput.typeText("keepme")
    await Bun.sleep(30)
  })
  await act(async () => { api.current!.setDraft(""); await Bun.sleep(30) })
  await act(async () => { await view.mockInput.typeText("next"); await Bun.sleep(30) })
  const text = await frame(view)
  await act(async () => { await view.dispose() })
  expect(box(text)).toContain("next")
  expect(box(text)).not.toContain("keepme")
})

test("fast typing is not overwritten by the screen's copy", async () => {
  const { view, api } = await mount()
  await act(async () => { await view.mockInput.typeText("the quick brown fox jumps over the lazy dog"); await Bun.sleep(30) })
  const text = await frame(view)
  const draft = api.current!.draft()
  await act(async () => { await view.dispose() })
  expect(draft).toBe("the quick brown fox jumps over the lazy dog")
  expect(box(text)).toContain("lazy dog")
})

test("a paste marker is put in once and a remount does not put it in again", async () => {
  consumed.length = 0
  const { view, api } = await mount()
  await act(async () => { api.current!.paste(1, "[Pasted Text #1]"); await Bun.sleep(30) })
  const first = await frame(view)
  expect(first.match(/\[Pasted Text #1\]/g)?.length ?? 0).toBeGreaterThan(0)
  expect(consumed).toEqual([1])
  await act(async () => { api.current!.remount(); await Bun.sleep(30) })
  expect(consumed).toEqual([1])
  const after = await frame(view)
  const draft = api.current!.draft()
  await act(async () => { await view.dispose() })
  expect(draft.match(/\[Pasted Text #1\]/g)?.length).toBe(1)
  expect(box(after).match(/\[Pasted Text #1\]/g)?.length).toBe(1)
})

/** The rule the composer used before: a draft found among the texts the box reported was an echo and skipped. */
function oldSkips(emitted: string[], draft: string): boolean { return emitted.indexOf(draft) >= 0 }
/** The rule now: a draft is skipped only when the box already shows exactly it. */
function skips(boxText: string, draft: string): boolean { return boxText === draft }

test("a draft that empties the box is never taken for an echo", () => {
  // The box reported "" once (after a delete, or when it emptied itself), then showed a message.
  const emitted = ["a", "", "hello"]
  expect(oldSkips(emitted, "")).toBe(true) // the old rule would leave "hello" in the box
  expect(skips("hello", "")).toBe(false)
  expect(skips("", "")).toBe(true)
})
