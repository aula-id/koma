import { expect, test } from "bun:test"
import { testRender } from "@opentui/react/test-utils"
import { act, useState } from "react"
import { RoomView } from "./room.tsx"
import { themeFor } from "./theme.ts"
import { deleteCopy, filterNotes, nextKind, noteLine } from "./room-notes.ts"
import { parseRoomFrame, type HelloInfo, type NoteRow } from "./room-link.ts"
import { vocabFor } from "./room-vocab.ts"

const theme = themeFor("dark")
const counts = { open: 0, verified: 0, returned: 0, reports: 0 }
const panes = { lanes: "", swim: "", shelf: "", map: "" }
const member = (avatar: string, role: string) => ({ avatar, role, display: avatar, alias: "XX", origin: "preset", order: 0, ink: "success" })
const lineup = [member("chief", "chief"), member("coder", "coder")]
const note = (key: string, kind: string, title: string, body: string, updated: number, extra: Partial<NoteRow> = {}): NoteRow => ({ key, revision: 1, updated, kind, title, body, files: [], author: "coder", ...extra })
const NOTES: NoteRow[] = [
  note("kb/paginated-lists", "pattern", "Paginated list endpoints", "Use Page<T> from src/http.rs", 30, { files: ["src/http.rs"] }),
  note("kb/session-token", "contract", "Session token header", "X-Session carries 32 hex chars", 20, { author: "coder-bob" }),
  note("kb/retry-posts", "gotcha", "Retries repeat POSTs", "The client retries POST twice, so make handlers idempotent", 10),
]
const hellos: Record<string, HelloInfo> = {
  casual: { preset: "casual", layout: "chat", commands: ["model", "minion", "clear", "status", "budget", "shelf", "leave"], lineup, lineup_total: 2 },
  ultracode: { preset: "ultracode", layout: "swarm", commands: ["model", "minion", "clear", "status", "budget", "shelf", "target", "checklist", "lane", "tasks", "land", "leave"], lineup, lineup_total: 2 },
}

test("filterNotes searches title, body and files, filters by kind, and lists the newest first", () => {
  expect(filterNotes(NOTES, "", "").map((n) => n.key)).toEqual(["kb/paginated-lists", "kb/session-token", "kb/retry-posts"])
  expect(filterNotes(NOTES, "idempotent", "").map((n) => n.key)).toEqual(["kb/retry-posts"])
  expect(filterNotes(NOTES, "http.rs page", "").map((n) => n.key)).toEqual(["kb/paginated-lists"])
  expect(filterNotes(NOTES, "bob", "").map((n) => n.key)).toEqual(["kb/session-token"])
  expect(filterNotes(NOTES, "", "contract").map((n) => n.key)).toEqual(["kb/session-token"])
  expect(filterNotes(NOTES, "page", "gotcha")).toEqual([])
  expect([nextKind(""), nextKind("pattern"), nextKind("gotcha")]).toEqual(["pattern", "contract", ""])
})

test("a list line shows kind, title and author, and clips a long title", () => {
  expect(noteLine(NOTES[1]!, 60)).toBe("contract Session token header  coder-bob")
  expect(noteLine(note("k", "pattern", "x".repeat(80), "b", 1), 40).length).toBeLessThanOrEqual(40)
  expect(deleteCopy(NOTES[0]!).no).toBe("No, keep it")
})

test("a notes frame parses into rows, and an older daemon's missing fields are safe", () => {
  const frame = parseRoomFrame({ notes: { notes: [{ key: "kb/a", revision: 2, updated: 5, kind: "gotcha", title: "T", body: "B", files: ["a.rs"], author: "coder" }, { key: "kb/b" }] } })
  expect(frame).toEqual({ type: "notes", notes: [
    { key: "kb/a", revision: 2, updated: 5, kind: "gotcha", title: "T", body: "B", files: ["a.rs"], author: "coder" },
    { key: "kb/b", revision: 0, updated: 0, kind: "", title: "", body: "", files: [], author: "" },
  ] })
})

test("casual and ultracode offer /shelf, the security vocab keeps its own", () => {
  for (const hello of Object.values(hellos)) {
    const vocab = vocabFor(hello)
    expect(vocab.commands).toContain("shelf")
    expect(vocab.roster.commands.some((c) => c.label === "/shelf" && c.detail.includes("notes"))).toBe(true)
    expect(vocab.roster.screens).toContain("/shelf")
  }
})

type View = Awaited<ReturnType<typeof testRender>>
function Harness({ hello, calls, initial }: { hello: HelloInfo; calls: string[]; initial: NoteRow[] | null }) {
  const [draft, setDraft] = useState("")
  const [data, setData] = useState<NoteRow[] | null>(initial)
  const notes = { data, onRefresh: () => { calls.push("refresh") }, onDelete: (key: string) => { calls.push(`delete:${key}`); setData((d) => (d ?? []).filter((n) => n.key !== key)) } }
  return <RoomView theme={theme} lines={[]} panes={panes} counts={counts} phase="connected" draft={draft} onDraft={setDraft}
    onSend={(t) => calls.push(`send:${t ?? draft}`)} hello={hello} ultra notes={notes} />
}
async function mount(hello: HelloInfo, calls: string[], initial: NoteRow[] | null = NOTES) {
  let view!: View
  await act(async () => { view = await testRender(<Harness hello={hello} calls={calls} initial={initial} />, { width: 120, height: 34 }) })
  return view
}
async function frame(view: View) {
  await act(async () => { await view.renderOnce(); await Bun.sleep(30); await view.renderOnce() })
  return view.captureCharFrame()
}
async function type(view: View, text: string) { await act(async () => { await view.mockInput.typeText(text); await Bun.sleep(30) }) }
async function key(fire: () => unknown) { await act(async () => { await fire(); await Bun.sleep(30) }) }
async function openShelf(view: View) {
  await type(view, "/shelf")
  await key(() => view.mockInput.pressEnter())
}

for (const name of Object.keys(hellos)) {
  test(`${name}: /shelf lists the notes, asks the daemon for them, and sends nothing to the chief`, async () => {
    const calls: string[] = []
    const view = await mount(hellos[name]!, calls)
    await openShelf(view)
    const text = await frame(view)
    await act(async () => { await view.dispose() })
    expect(calls).toEqual(["refresh"])
    expect(text).toContain(`ultra · ${name} · shelf`)
    expect(text).toContain("3 of 3 notes")
    expect(text).toContain("pattern  Paginated list endpoints")
    expect(text).toContain("contract Session token header  coder-bob")
    expect(text).toContain("Search")
  })
}

test("typing searches the notes by title and body, Tab filters by kind, Esc clears then closes", async () => {
  const calls: string[] = []
  const view = await mount(hellos.casual!, calls)
  await openShelf(view)
  await type(view, "idempotent")
  let text = await frame(view)
  expect(text).toContain("1 of 3 notes")
  expect(text).toContain("Retries repeat POSTs")
  expect(text).not.toContain("Paginated list endpoints")
  await key(() => view.mockInput.pressEscape())
  text = await frame(view)
  expect(text).toContain("3 of 3 notes")
  await key(() => view.mockInput.pressTab())
  text = await frame(view)
  expect(text).toContain("shelf · pattern")
  expect(text).toContain("1 of 3 notes")
  await type(view, "zzz")
  expect(await frame(view)).toContain("Nothing matches.")
  await key(() => view.mockInput.pressEscape())
  await key(() => view.mockInput.pressEscape())
  text = await frame(view)
  await act(async () => { await view.dispose() })
  expect(text).not.toContain("Nothing matches.")
  expect(text).not.toContain("Search")
})

test("Enter opens a note in full with its author and files, Esc goes back to the list", async () => {
  const view = await mount(hellos.ultracode!, [])
  await openShelf(view)
  await key(() => view.mockInput.pressEnter())
  const text = await frame(view)
  expect(text).toContain("pattern · kb/paginated-lists")
  expect(text).toContain("Use Page<T> from src/http.rs")
  expect(text).toContain("files: src/http.rs")
  expect(text).toContain("by coder")
  await key(() => view.mockInput.pressEscape())
  expect(await frame(view)).toContain("3 of 3 notes")
  await act(async () => { await view.dispose() })
})

test("deleting asks first: Enter and Esc keep the note, y deletes it", async () => {
  for (const [fire, deleted] of [
    [(v: View) => v.mockInput.pressEnter(), false],
    [(v: View) => v.mockInput.pressEscape(), false],
    [(v: View) => v.mockInput.typeText("y"), true],
  ] as const) {
    const calls: string[] = []
    const view = await mount(hellos.casual!, calls)
    await openShelf(view)
    await key(() => view.mockInput.pressKey("x", { ctrl: true }))
    const card = await frame(view)
    expect(card).toContain('Delete the pattern "Paginated list endpoints"?')
    expect(card).toContain("[ No, keep it ]")
    expect(card).toContain("This cannot be undone.")
    expect(calls).toEqual(["refresh"])
    await key(() => fire(view))
    const after = await frame(view)
    await act(async () => { await view.dispose() })
    expect(calls.includes("delete:kb/paginated-lists")).toBe(deleted)
    expect(after).toContain(deleted ? "2 of 2 notes" : "3 of 3 notes")
    expect(after).toContain(deleted ? "Session token header" : "Paginated list endpoints")
    if (deleted) expect(after).not.toContain("Paginated list endpoints")
  }
})

test("in the search box the Delete key edits text and never opens the delete card; the hint names ctrl+x", async () => {
  const calls: string[] = []
  const view = await mount(hellos.casual!, calls)
  await openShelf(view)
  await key(() => view.mockInput.pressKey("DELETE"))
  const after = await frame(view)
  await act(async () => { await view.dispose() })
  expect(after).not.toContain("Delete the pattern")
  expect(after).toContain("ctrl+x delete")
  expect(after).not.toContain("ctrl+d")
  expect(calls.some((c) => c.startsWith("delete:"))).toBe(false)
})

test("deleting from inside a note asks first, and No returns to that note", async () => {
  const calls: string[] = []
  const view = await mount(hellos.casual!, calls)
  await openShelf(view)
  await key(() => view.mockInput.pressEnter())
  await type(view, "d")
  expect(await frame(view)).toContain("Delete the pattern")
  await key(() => view.mockInput.pressEnter())
  expect(await frame(view)).toContain("pattern · kb/paginated-lists")
  await act(async () => { await view.dispose() })
  expect(calls.some((c) => c.startsWith("delete:"))).toBe(false)
})

test("an empty shelf says what goes there, and a room still waiting for the daemon says loading", async () => {
  const empty = await mount(hellos.casual!, [], [])
  await openShelf(empty)
  expect(await frame(empty)).toContain("No notes yet.")
  await act(async () => { await empty.dispose() })
  const waiting = await mount(hellos.casual!, [], null)
  await openShelf(waiting)
  expect(await frame(waiting)).toContain("loading…")
  await act(async () => { await waiting.dispose() })
})
