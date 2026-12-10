import { expect, test } from "bun:test"
import { testRender } from "@opentui/react/test-utils"
import { act, useState } from "react"
import { RoomView } from "./room.tsx"
import { themeFor } from "./theme.ts"
import { deleteCopy, filterNotes, isDeletable, matchShelf, nextKind, noteLine } from "./room-notes.ts"
import { parseRoomFrame, type HelloInfo, type NoteRow, type ShelfRow } from "./room-link.ts"
import type { BrowseData, OpenItem } from "./room-browse.tsx"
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

/** The shelf as the daemon lists it: the notes under kb/, a scout's report under results/, and a security claim. */
const SHELF: ShelfRow[] = [
  ...NOTES.map((n): ShelfRow => ({ key: n.key, revision: 1, updated: n.updated, kind: n.kind, title: n.title, status: "" })),
  { key: "results/kantara-codebase-map", revision: 1, updated: 40, kind: "", title: "Kantara codebase map", status: "" },
  { key: "claims/web/ssrf", revision: 1, updated: 1, kind: "claim", title: "SSRF in fetch", status: "open" },
]
const CONTENT: Record<string, string> = {
  ...Object.fromEntries(NOTES.map((n) => [n.key, JSON.stringify({ kind: n.kind, title: n.title, body: n.body, files: n.files })])),
  "results/kantara-codebase-map": "# Codebase map\n\nThe gateway fronts **three** services.\n\n- player\n- dsm5",
}

type View = Awaited<ReturnType<typeof testRender>>
function Harness({ hello, calls, ultra = true }: { hello: HelloInfo; calls: string[]; ultra?: boolean }) {
  const [draft, setDraft] = useState("")
  const [shelf, setShelf] = useState<ShelfRow[]>(SHELF)
  const [item, setItem] = useState<OpenItem | null>(null)
  const browse: BrowseData = { shelf, goals: [], reports: [] }
  const notes = { data: NOTES, onRefresh: () => { calls.push("notes") }, onDelete: (key: string) => { calls.push(`delete:${key}`); setShelf((rows) => rows.filter((r) => r.key !== key)) } }
  return <RoomView theme={theme} lines={[]} panes={panes} counts={counts} phase="connected" draft={draft} onDraft={setDraft}
    onSend={(t) => calls.push(`send:${t ?? draft}`)} hello={hello} ultra={ultra} notes={notes} browse={browse} item={item}
    onBrowse={() => { calls.push("browse") }} onOpenItem={(key) => { calls.push(`open:${key}`); setItem({ key, revision: 1, updated: 0, content: CONTENT[key] ?? "" }) }} />
}
async function mount(hello: HelloInfo, calls: string[], ultra = true) {
  let view!: View
  await act(async () => { view = await testRender(<Harness hello={hello} calls={calls} ultra={ultra} />, { width: 120, height: 40 }) })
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
/** Move the highlight down to a row that shows `needle`, one arrow at a time. */
async function moveTo(view: View, needle: string) {
  for (let i = 0; i < 20; i++) {
    const text = await frame(view)
    const lines = text.split("\n")
    // The highlighted row has the panel background; find it by the one row that starts with the bullet under the cursor: use the text order instead.
    if (lines.some((l) => l.includes(needle)) && i > 0) return
    await key(() => view.mockInput.pressArrow("down"))
  }
}

for (const name of ["casual", "ultracode"] as const) {
  test(`${name}: /shelf is the same shelf tree as security, with kb/ and results/, and sends nothing to the chief`, async () => {
    const calls: string[] = []
    const view = await mount(hellos[name]!, calls)
    await openShelf(view)
    const text = await frame(view)
    await act(async () => { await view.dispose() })
    expect(calls).toContain("browse")
    expect(calls).toContain("notes")
    expect(calls.some((c) => c.startsWith("send:"))).toBe(false)
    expect(text).toContain(`ultra · ${name} · shelf`)
    expect(text).toContain("▾ kb/")
    expect(text).toContain("▾ results/")
    expect(text).toContain("kantara-codebase-map")
    expect(text).toContain("Paginated list endpoints")
    // The notes-only panel is gone.
    expect(text).not.toContain("3 of 3 notes")
    expect(text).toContain("Search")
  })
}

test("the security room keeps its own header on the same browser", async () => {
  const view = await mount({ preset: "", layout: "security", commands: [], lineup: [], lineup_total: 0 }, [], false)
  await type(view, "/shelf")
  await key(() => view.mockInput.pressEnter())
  const text = await frame(view)
  await act(async () => { await view.dispose() })
  expect(text).toContain("secure room · shelf")
  expect(text).toContain("Search")
})

test("typing searches the shelf by key, title and a note's body; Esc clears the search, then closes", async () => {
  const calls: string[] = []
  const view = await mount(hellos.casual!, calls)
  await openShelf(view)
  await type(view, "idempotent")
  let text = await frame(view)
  // The word is only in the body of one note.
  expect(text).toContain("Retries repeat POSTs")
  expect(text).not.toContain("Paginated list endpoints")
  expect(text).not.toContain("kantara-codebase-map")
  await key(() => view.mockInput.pressEscape())
  text = await frame(view)
  expect(text).toContain("Paginated list endpoints")
  expect(text).toContain("kantara-codebase-map")
  await type(view, "zzz")
  expect(await frame(view)).toContain("The shelf is empty.")
  await key(() => view.mockInput.pressEscape())
  await key(() => view.mockInput.pressEscape())
  text = await frame(view)
  await act(async () => { await view.dispose() })
  expect(text).not.toContain("Search")
  expect(calls.some((c) => c.startsWith("send:"))).toBe(false)
})

test("a letter that is a browser key (j, k, q) types into the search instead of moving or closing", async () => {
  const view = await mount(hellos.casual!, [])
  await openShelf(view)
  await type(view, "qjk")
  const text = await frame(view)
  await act(async () => { await view.dispose() })
  expect(text).toContain("qjk")
  expect(text).toContain("Search")
})

test("a search that matches a result report opens it as rendered markdown, not raw text", async () => {
  const calls: string[] = []
  const view = await mount(hellos.ultracode!, calls)
  await openShelf(view)
  await type(view, "codebase-map")
  await key(() => view.mockInput.pressEnter())
  await key(() => view.mockInput.pressEnter())
  let text = await frame(view)
  // The markdown body lands a few frames after the open.
  for (let i = 0; i < 20 && !text.includes("dsm5"); i++) text = await frame(view)
  await act(async () => { await view.dispose() })
  expect(calls).toContain("open:results/kantara-codebase-map")
  expect(text).toContain("Codebase map")
  expect(text).not.toContain("# Codebase map")
  expect(text).toContain("dsm5")
})

test("Ctrl+X on a kb/ note asks first: Enter and Esc keep it, y deletes it", async () => {
  for (const [fire, deleted] of [
    [(v: View) => v.mockInput.pressEnter(), false],
    [(v: View) => v.mockInput.pressEscape(), false],
    [(v: View) => v.mockInput.typeText("y"), true],
  ] as const) {
    const calls: string[] = []
    const view = await mount(hellos.casual!, calls)
    await openShelf(view)
    await type(view, "paginated")
    await key(() => view.mockInput.pressKey("x", { ctrl: true }))
    const card = await frame(view)
    expect(card).toContain('Delete the pattern "Paginated list endpoints"?')
    expect(card).toContain("[ No, keep it ]")
    expect(card).toContain("This cannot be undone.")
    expect(calls.some((c) => c.startsWith("delete:"))).toBe(false)
    await key(() => fire(view))
    const after = await frame(view)
    await act(async () => { await view.dispose() })
    expect(calls.includes("delete:kb/paginated-lists")).toBe(deleted)
    expect(after).toContain("Search")
    if (deleted) expect(after).not.toContain("Paginated list endpoints")
    else expect(after).toContain("Paginated list endpoints")
  }
})

test("only kb/ notes can be deleted: Ctrl+X on a report or a claim says so and asks nothing", async () => {
  for (const word of ["codebase-map", "ssrf"]) {
    const calls: string[] = []
    const view = await mount(hellos.casual!, calls)
    await openShelf(view)
    await type(view, word)
    await key(() => view.mockInput.pressKey("x", { ctrl: true }))
    const text = await frame(view)
    await act(async () => { await view.dispose() })
    expect(text).not.toContain("Delete the")
    expect(text).toContain("Only notes under kb/ can be deleted.")
    expect(calls.some((c) => c.startsWith("delete:"))).toBe(false)
  }
  expect([isDeletable("kb/a"), isDeletable("results/a"), isDeletable("claims/kb/a"), isDeletable("progress/t1")]).toEqual([true, false, false, false])
})

test("the security shelf (no team notes) has the search but never offers a delete", async () => {
  const calls: string[] = []
  const view = await mount({ preset: "", layout: "security", commands: [], lineup: [], lineup_total: 0 }, calls, false)
  await type(view, "/shelf")
  await key(() => view.mockInput.pressEnter())
  await type(view, "paginated")
  await key(() => view.mockInput.pressKey("x", { ctrl: true }))
  const text = await frame(view)
  await act(async () => { await view.dispose() })
  expect(text).not.toContain("Delete the")
  expect(text).not.toContain("ctrl+x")
  expect(calls.some((c) => c.startsWith("delete:"))).toBe(false)
})

test("deleting from inside a note asks first, and No returns to that note", async () => {
  const calls: string[] = []
  const view = await mount(hellos.casual!, calls)
  await openShelf(view)
  await type(view, "paginated")
  await key(() => view.mockInput.pressEnter())
  const open = await frame(view)
  expect(open).toContain("d deletes this note")
  await type(view, "d")
  expect(await frame(view)).toContain("Delete the pattern")
  await key(() => view.mockInput.pressEnter())
  expect(await frame(view)).toContain("kb/paginated-lists")
  await act(async () => { await view.dispose() })
  expect(calls.some((c) => c.startsWith("delete:"))).toBe(false)
})

test("matchShelf finds a row by its key, kind or title, or its note's body, and keeps the rest out", () => {
  expect(matchShelf(SHELF, NOTES, "idempotent").map((r) => r.key)).toEqual(["kb/retry-posts"])
  expect(matchShelf(SHELF, NOTES, "http.rs").map((r) => r.key)).toEqual(["kb/paginated-lists"])
  expect(matchShelf(SHELF, NOTES, "map").map((r) => r.key)).toEqual(["results/kantara-codebase-map"])
  expect(matchShelf(SHELF, NOTES, "claim ssrf").map((r) => r.key)).toEqual(["claims/web/ssrf"])
  expect(matchShelf(SHELF, NOTES, "  ")).toEqual(SHELF)
  expect(matchShelf(SHELF, [], "idempotent")).toEqual([])
})
