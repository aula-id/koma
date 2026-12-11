import { expect, test } from "bun:test"
import { testRender } from "@opentui/react/test-utils"
import { act, useState } from "react"
import { MinionPanel } from "./room-minion.tsx"
import { SavePrompt } from "./room-save.tsx"
import { RoomView } from "./room.tsx"
import { themeFor } from "./theme.ts"
import { READ_FIRST } from "./room-brief.ts"
import { LOCKED } from "./room-minion.ts"
import type { DraftError, DraftResult, MinionBrief, MinionDraft, MinionRow, MinionsPage, Proposal } from "./room-link.ts"

const theme = themeFor("dark")
const choices = [{ id: "m1", name: "Fast", model_id: "fast-1", provider: "acme" }, { id: "m2", name: "Strong", model_id: "strong-1", provider: "acme" }]
const kinds = [{ kind: "coder", prefix: "coder-", used: 1, tools: ["read", "write", "bash", "group_task_complete"], shelf: ["get"] }]

const lineup: MinionRow[] = ["chief", "clerk", "coder-alice"].map((id, i) => ({ id, display: id, alias: id.slice(0, 2).toUpperCase(), kind: id.startsWith("coder") ? "coder" : id, origin: "preset", brief_bytes: 0, focus: "", chat: i === 1 ? "-" : "Opus", work: i === 0 ? "-" : "Haiku" }))
const dana: MinionRow = { id: "coder-dana", display: "Dana", alias: "DA", kind: "coder", origin: "user", brief_bytes: 312, focus: "", chat: "default", work: "Sonnet" }

function pageOf(rows: MinionRow[], offset = 0, total = rows.length, ks = kinds): MinionsPage {
  return { rows, kinds: ks, total, offset, revision: "r1" }
}

type Calls = { list: number[]; get: string[]; draft: MinionDraft[]; propose: MinionDraft[]; remove: string[]; decide: boolean[]; model: number; back: number; drop: number }

async function panel(opts: { page?: MinionsPage; loaded?: MinionBrief | null; proposal?: Proposal | null; check?: DraftResult | null; height?: number; width?: number } = {}) {
  const calls: Calls = { list: [], get: [], draft: [], propose: [], remove: [], decide: [], model: 0, back: 0, drop: 0 }
  const page = opts.page ?? pageOf([...lineup, dana])
  function H() {
    return (
      <box flexDirection="column" flexGrow={1} paddingLeft={1}>
        <MinionPanel
          theme={theme} preset="ultracode" page={page} loaded={opts.loaded ?? null} check={opts.check ?? null} choices={choices} notice="" proposal={opts.proposal ?? null}
          onList={(o) => calls.list.push(o)} onGet={(id) => calls.get.push(id)} onDraft={(d) => calls.draft.push(d)} onPropose={(d) => calls.propose.push(d)}
          onRemove={(id) => calls.remove.push(id)} onDecide={(y) => calls.decide.push(y)} onModel={() => { calls.model++ }} onBack={() => { calls.back++ }} onDrop={() => { calls.drop++ }}
        />
      </box>
    )
  }
  let view!: Awaited<ReturnType<typeof testRender>>
  await act(async () => { view = await testRender(<H />, { width: opts.width ?? 100, height: opts.height ?? 30 }) })
  const text = async () => { await act(async () => { await new Promise((r) => setTimeout(r, 40)); await view.renderOnce() }); return view.captureCharFrame() }
  const press = (k: string) => act(async () => {
    if (k === "\x1b") view.mockInput.pressEscape()
    else if (k === "\t") view.mockInput.pressTab()
    else if (k === "\r") await view.mockInput.pressEnter()
    else if (k === "backspace") view.mockInput.pressBackspace()
    else if (k === "pagedown") view.mockInput.pressKey("\x1b[6~")
    else if (k === "down" || k === "up" || k === "left" || k === "right") view.mockInput.pressArrow(k)
    else view.mockInput.pressKeys([k])
    await new Promise((r) => setTimeout(r, 40))
  })
  const type = (s: string) => act(async () => { await view.mockInput.typeText(s); await new Promise((r) => setTimeout(r, 40)) })
  return { view, calls, text, press, type, close: () => act(async () => { await view.dispose() }) }
}

test("the panel lists the locked lineup and the user's lane with a count that has no limit", async () => {
  const r = await panel({ page: pageOf([...lineup, dana], 0, 4) })
  const t = await r.text()
  expect(t).toContain("ultra · ultracode · minions")
  expect(t).toMatch(/🔒 chief/)
  expect(t).toContain("coder-dana")
  expect(t).toContain("(yours)")
  expect(t).toContain("Added coders: 1 (no limit)")
  expect(t).toContain("a add · e edit · d delete · m model · Esc back")
  expect(t).toContain("preset members: only their model can change.")
  await r.close()
})

test("e and d on a locked row only flash the lock line; m opens the model picker; esc goes back", async () => {
  const r = await panel()
  await r.press("e")
  expect(await r.text()).toContain(LOCKED)
  await r.press("d")
  expect(r.calls.remove).toEqual([])
  expect(r.calls.get).toEqual([])
  await r.press("m")
  expect(r.calls.model).toBe(1)
  await r.press("\x1b")
  expect(r.calls.back).toBe(1)
  await r.close()
})

test("d on the user's own lane asks the daemon for a delete proposal, and e fetches that one brief", async () => {
  const r = await panel()
  for (let i = 0; i < 3; i++) await r.press("down")
  await r.press("d")
  expect(r.calls.remove).toEqual(["coder-dana"])
  await r.press("e")
  expect(r.calls.get).toEqual(["coder-dana"])
  expect(await r.text()).toContain("Edit coder-dana")
  // Esc closes the form and drops the fetched brief.
  await r.press("\x1b")
  expect(r.calls.drop).toBe(1)
  await r.close()
})

test("moving past the end of a page asks for the next one, once", async () => {
  const rows = Array.from({ length: 48 }, (_, i) => ({ ...dana, id: `coder-n${String(i).padStart(3, "0")}` }))
  const r = await panel({ page: pageOf(rows, 0, 200) })
  expect(await r.text()).toContain("Added coders: 1 (no limit)")
  for (let i = 0; i < 6; i++) await r.press("pagedown")
  expect(r.calls.list[0]).toBe(48)
  expect(r.calls.list.filter((o) => o === 48)).toHaveLength(1)
  for (let i = 0; i < 6; i++) await r.press("pagedown")
  expect(r.calls.list).toContain(96)
  await r.close()
})

const rowsOf = (t: string) => t.split("\n").map((l) => l.trimEnd())

test("adding is a field list: typing the name, then fields opened with Enter, and only the Save row proposes", async () => {
  const r = await panel()
  await r.press("a")
  let t = await r.text()
  expect(t).toContain("Add a coder")
  for (const label of ["Name", "Focus", "Brief", "Tools", "Chat", "Work", "Save for every project…"]) expect(t).toContain(label)
  expect(t).toContain("editing")
  await r.type("mia")
  expect(r.calls.draft.at(-1)).toEqual({ id: "coder-mia", kind: "coder" })
  await r.press("\r") // the name is done: the cursor moves to Brief
  t = await r.text()
  expect(t).not.toContain("editing")
  expect(t).toMatch(/▸ Brief/)
  await r.press("up") // Focus sits above Brief and is optional
  await r.press("\r") // the focus is one typed line
  expect(await r.text()).toContain("editing")
  await r.type("SQL migrations")
  await r.press("\r") // done: the cursor moves to Brief
  expect(await r.text()).toMatch(/▸ Brief/)
  await r.press("\r") // opens the full-screen editor
  await r.type("SQL only")
  await r.press("\x1b") // done, text kept
  expect(r.calls.draft.at(-1)).toEqual({ id: "coder-mia", kind: "coder", focus: "SQL migrations", brief: "SQL only" })
  expect(await r.text()).toContain("8 bytes")
  await r.press("down") // tools
  await r.press("\r")
  t = await r.text()
  expect(t).toContain("[x] bash")
  expect(t).toContain("(always)")
  await r.press("down"); await r.press("down") // read, write, bash
  await r.press(" ")
  expect(await r.text()).toContain("[ ] bash")
  await r.press("\r") // done
  expect(await r.text()).toContain("3 of 4")
  await r.press("down") // chat
  await r.press("\r")
  await r.type("fast")
  await r.press("\r")
  expect(await r.text()).toContain("Chat   Fast")
  await r.press("down") // work
  await r.press("\r")
  await r.type("strong")
  await r.press("\r")
  expect(await r.text()).toContain("Work   Strong")
  expect(r.calls.propose).toEqual([])
  await r.press("down") // save
  await r.press("\r")
  expect(r.calls.propose).toEqual([{ id: "coder-mia", kind: "coder", focus: "SQL migrations", brief: "SQL only", tools: ["read", "write", "group_task_complete"], chat_model: "m1", work_model: "m2" }])
  await r.close()
})

test("a name error shows on every key with no daemon reply, in the daemon's words, and Enter does not move on", async () => {
  const r = await panel()
  await r.press("a")
  await r.type("Mia")
  let t = await r.text()
  expect(t).toContain("Name must be coder-<name>.")
  expect(r.calls.draft).toEqual([]) // a bad name never goes to the daemon
  await r.press("\r")
  expect(await r.text()).toContain("editing")
  await r.close()
})

test("the name rules: lower-case start, letters digits and underscore, at most 48 with the prefix", async () => {
  for (const [name, bad] of [["9a", true], ["a-b", true], ["a".repeat(43), true], ["a".repeat(42), false], ["a_1", false]] as const) {
    const r = await panel()
    await r.press("a")
    await r.type(name)
    expect((await r.text()).includes("Name must be coder-<name>.")).toBe(bad)
    await r.close()
  }
})

test("a valid name shows the checkmark and the alias the daemon answered with", async () => {
  const r = await panel({ check: { ok: true, errors: [], alias: "MI", id: "coder-mia" } })
  await r.press("a")
  await r.type("mia")
  expect(await r.text()).toContain("✓ coder-mia · alias MI")
  await r.close()
})

test("a stale daemon answer for another name is dropped: no alias and no error from it", async () => {
  const r = await panel({ check: { ok: false, errors: [{ field: "name", text: "Name taken: coder-old is a preset member." }], alias: "OL", id: "coder-old" } })
  await r.press("a")
  await r.type("mia")
  const t = await r.text()
  expect(t).not.toContain("Name taken")
  expect(t).not.toContain("alias OL")
  await r.close()
})

test("a name error from the daemon shows under Name and Enter does not move on", async () => {
  const r = await panel({ check: { ok: false, errors: [{ field: "name", text: "Name taken: coder-alice is a preset member." }, { field: "brief", text: "Briefs can't contain {{." }] } })
  await r.press("a")
  await r.type("alice")
  const t = await r.text()
  expect(t).toContain("Name taken: coder-alice is a preset member.")
  await r.press("\r")
  expect(await r.text()).toContain("editing")
  await r.close()
})

test("the arrows leave the typing field, and the field is then not focused: letters go nowhere", async () => {
  const r = await panel()
  await r.press("a")
  await r.type("mia")
  await r.press("down")
  let t = await r.text()
  expect(t).not.toContain("editing")
  expect(t).toMatch(/▸ Focus/)
  await r.type("zzz")
  expect(await r.text()).not.toContain("miazzz")
  await r.press("up")
  expect(await r.text()).toMatch(/▸ Name/)
  // Enter opens the field again, with the text kept.
  await r.press("\r")
  t = await r.text()
  expect(t).toContain("editing")
  expect(t).toContain("mia")
  await r.press("up") // up from typing leaves it too
  expect(await r.text()).not.toContain("editing")
  await r.close()
})

test("the brief editor keeps the text on Esc, counts bytes and shows the {{ error at once", async () => {
  const r = await panel()
  await r.press("a")
  await r.type("mia")
  await r.press("\r")
  await r.press("\r")
  await r.type("use {{x")
  const t = await r.text()
  expect(t).toContain("7 bytes")
  expect(t).toContain("Briefs can't contain {{.")
  await r.press("\x1b")
  const back = await r.text()
  expect(back).toContain("Briefs can't contain {{.") // still shown under the Brief row
  await r.press("\r")
  expect(await r.text()).toContain("use {{x") // reopened with the text intact
  await r.close()
})

test("Save is dim with the reason while an error exists, and Enter on it does nothing", async () => {
  const r = await panel()
  await r.press("a")
  await r.type("Bad")
  await r.press("down")
  for (let i = 0; i < 5; i++) await r.press("down")
  let t = await r.text()
  expect(t).toMatch(/▸ Save for every project…  \(Name must be coder-<name>\.\)/)
  await r.press("\r")
  expect(r.calls.propose).toEqual([])
  // An empty name blocks too.
  await r.close()
  const e = await panel()
  await e.press("a")
  for (let i = 0; i < 5; i++) await e.press("down")
  expect(await e.text()).toContain("Give it a name first.")
  await e.close()
})

test("an error the daemon found blocks Save", async () => {
  const r = await panel({ check: { ok: false, errors: [{ field: "tools", text: "nope isn't a coder tool." }] } })
  await r.press("a")
  await r.type("mia")
  await r.press("down")
  for (let i = 0; i < 4; i++) await r.press("down")
  expect(await r.text()).toContain("(nope isn't a coder tool.)")
  await r.press("\r")
  expect(r.calls.propose).toEqual([])
  await r.close()
})

test("an edit has the same form with the name dimmed and skipped", async () => {
  const r = await panel({ loaded: { id: "coder-dana", brief: "Old brief", tools: null, shelf: null } })
  for (let i = 0; i < 3; i++) await r.press("down")
  await r.press("e")
  let t = await r.text()
  expect(t).toContain("Edit coder-dana")
  expect(t).toContain("Name   coder-dana")
  expect(t).toMatch(/▸ Brief/)
  await r.press("up") // Focus is the first row of an edit: the name is not reachable
  expect(await r.text()).toMatch(/▸ Focus/)
  await r.press("up")
  expect(await r.text()).toMatch(/▸ Focus/)
  expect(t).toContain("keep as it is")
  await r.close()
})

test("an edit loads the stored focus into its row, even when the brief is empty, and a changed focus is dirty", async () => {
  const r = await panel({ loaded: { id: "coder-dana", brief: "", focus: "frontend: React/TS", tools: undefined, shelf: undefined } })
  for (let i = 0; i < 3; i++) await r.press("down")
  await r.press("e")
  const t = await r.text()
  expect(t).toContain("Focus  frontend: React/TS")
  await r.press("\x1b") // untouched: closes at once
  expect(await r.text()).not.toContain("Edit coder-dana")
  await r.close()
})

test("a focus that is too long shows the daemon's words under its row and blocks Save", async () => {
  const r = await panel()
  await r.press("a")
  await r.type("mia")
  await r.press("\r")
  await r.press("up")
  await r.press("\r")
  await r.type("x".repeat(121))
  const t = await r.text()
  expect(t).toContain("A focus is one line of at most 120 characters.")
  await r.close()
})

test("Esc on the field list asks before throwing away changes, defaulting to No; an untouched form closes at once", async () => {
  const r = await panel()
  await r.press("a")
  await r.press("\x1b") // nothing typed yet, still in the name: first Esc stops typing
  expect(r.calls.drop).toBe(0)
  await r.press("\x1b") // untouched: closes directly, no question
  expect(r.calls.drop).toBe(1)
  expect(await r.text()).toContain("a add")
  await r.press("a")
  await r.type("mia")
  await r.press("\x1b"); // stop typing
  await r.press("\x1b")
  let t = await r.text()
  expect(t).toContain("Discard the new coder-mia?")
  expect(t).toContain("▸ [ No, keep editing ]")
  // Enter, Esc and n are No: the form is back, intact.
  for (const k of ["\r", "\x1b", "n"]) {
    await r.press(k)
    t = await r.text()
    expect(t).toContain("mia")
    expect(t).not.toContain("Discard the new")
    await r.press("\x1b")
    expect(await r.text()).toContain("Discard the new coder-mia?")
  }
  expect(r.calls.drop).toBe(1)
  await r.press("y")
  expect(r.calls.drop).toBe(2)
  expect(await r.text()).toContain("a add")
  await r.close()
})

test("No on the save card returns to the form with everything intact; the form closes only when the daemon says saved", async () => {
  const calls: boolean[] = []
  let dropped = 0
  const p = card({ draft: { id: "coder-mia", kind: "coder", brief: "SQL only." } })
  function H() {
    const [proposal, setProposal] = useState<Proposal | null>(null)
    const [saved, setSaved] = useState(0)
    return (
      <box flexDirection="column" flexGrow={1} paddingLeft={1}>
        <MinionPanel theme={theme} preset="ultracode" page={pageOf([...lineup, dana])} loaded={null} check={null} saved={saved} choices={choices} notice="" proposal={proposal}
          onList={() => {}} onGet={() => {}} onDraft={() => {}} onPropose={() => setProposal(p)} onRemove={() => {}}
          onDecide={(y) => { calls.push(y); setProposal(null); if (y) setSaved((n) => n + 1) }} onModel={() => {}} onBack={() => {}} onDrop={() => { dropped++ }} />
      </box>
    )
  }
  let view!: Awaited<ReturnType<typeof testRender>>
  await act(async () => { view = await testRender(<H />, { width: 100, height: 30 }) })
  const frame = async () => { await act(async () => { await new Promise((r) => setTimeout(r, 60)); await view.renderOnce() }); return view.captureCharFrame() }
  const key = (k: string) => act(async () => { if (k === "\r") await view.mockInput.pressEnter(); else if (k === "down") view.mockInput.pressArrow("down"); else view.mockInput.pressKeys([k]); await new Promise((r) => setTimeout(r, 40)) })
  await key("a")
  await act(async () => { await view.mockInput.typeText("mia"); await new Promise((r) => setTimeout(r, 40)) })
  await key("down")
  for (let i = 0; i < 5; i++) await key("down")
  await key("\r") // Save row: the card
  expect(await frame()).toContain("Save coder-mia for every project?")
  await key("\r") // default No
  expect(calls).toEqual([false])
  let t = await frame()
  expect(t).toContain("Add a coder")
  expect(t).toContain("coder-mia")
  expect(dropped).toBe(0)
  // Yes: the form stays until the daemon reports the save.
  await key("\r")
  await key("y")
  expect(calls).toEqual([false, true])
  t = await frame()
  expect(dropped).toBe(1)
  expect(t).toContain("a add")
  await act(async () => { await view.dispose() })
})

// ---- the proposal card: the whole brief, and the scroll rule -------------------------------

const brief = Array.from({ length: 60 }, (_, i) => `Rule ${i + 1}: keep each migration reversible.`).join("\n")
const card = (over: Partial<Proposal> = {}): Proposal => ({
  id: "p1", what: "minion", title: "Save coder-mia for every project?", body: "coder-mia (coder) joins Ultracode in every project on this machine.\nSaved to ~/.koma/ultra/presets/ultracode/minions.toml",
  warnings: [], base_revision: "r1", draft: { id: "coder-mia", kind: "coder", brief, tools: ["read"], work_model: "m1" }, ...over,
})

async function prompt(proposal: Proposal, height = 30, edits?: string[]) {
  const answers: boolean[] = []
  let view!: Awaited<ReturnType<typeof testRender>>
  await act(async () => { view = await testRender(<SavePrompt theme={theme} proposal={proposal} onAnswer={(y) => answers.push(y)} onEdit={edits ? () => edits.push(proposal.id) : undefined} />, { width: 100, height }) })
  const text = async () => { await act(async () => { await new Promise((r) => setTimeout(r, 40)); await view.renderOnce() }); return view.captureCharFrame() }
  const key = (k: string) => act(async () => {
    if (k === "\x1b") view.mockInput.pressEscape()
    else if (k === "\t") view.mockInput.pressTab()
    else if (k === "\r") await view.mockInput.pressEnter()
    else if (k === "space") view.mockInput.pressKeys([" "])
    else if (k === "down") view.mockInput.pressArrow("down")
    else if (k === "pagedown") view.mockInput.pressKey("\x1b[6~")
    else view.mockInput.pressKeys([k])
    await new Promise((r) => setTimeout(r, 40))
  })
  const wheel = (dir: "up" | "down") => act(async () => { await view.mockMouse.scroll(10, 8, dir); await new Promise((r) => setTimeout(r, 40)) })
  return { answers, text, key, wheel, close: () => act(async () => { await view.dispose() }) }
}

test("the card shows the brief in full, its facts and the No-default chips", async () => {
  const r = await prompt(card({ draft: { id: "coder-mia", kind: "coder", brief: "You only write SQL migrations.\nKeep each reversible.", tools: ["read", "bash"], work_model: "Haiku" } }))
  const t = await r.text()
  expect(t).toContain("Save coder-mia for every project?")
  expect(t).toContain("coder-mia  (coder)")
  expect(t).toContain("Models: work Haiku")
  expect(t).toContain("Tools: read, bash")
  expect(t).toContain("│ You only write SQL migrations.")
  expect(t).toContain("│ Keep each reversible.")
  expect(t).toContain("▸ [ No, discard ]")
  expect(t).toContain("Saved to ~/.koma/ultra/presets/ultracode/minions.toml")
  // A brief that fits is read as soon as it is shown.
  await r.key("y")
  expect(r.answers).toEqual([true])
  await r.close()
})

test("a brief taller than the card scrolls, and y is ignored with a flash until its end has been shown", async () => {
  const r = await prompt(card(), 30)
  let t = await r.text()
  expect(t).toContain("Rule 1:")
  expect(t).not.toContain("Rule 60:")
  expect(t).toContain("↓ or space for more")
  expect(t).toContain("↓/space reads")
  await r.key("y")
  expect(r.answers).toEqual([])
  expect(await r.text()).toContain(READ_FIRST)
  // Tab then Enter on Yes is held back the same way; a click on Yes too.
  await r.key("\t")
  await r.key("\r")
  expect(r.answers).toEqual([])
  for (let i = 0; i < 12; i++) await r.key("pagedown")
  t = await r.text()
  expect(t).toContain("Rule 60:")
  await r.key("y")
  expect(r.answers).toEqual([true])
  await r.close()
})

test("space, the down arrow and the wheel scroll a long brief", async () => {
  const r = await prompt(card(), 30)
  await r.key("space")
  expect(await r.text()).not.toContain("Rule 1:")
  await r.key("down")
  expect(await r.text()).not.toContain("Rule 6:")
  const before = await r.text()
  await r.wheel("down")
  expect(await r.text()).not.toBe(before)
  for (let i = 0; i < 30; i++) await r.key("space")
  await r.key("y")
  expect(r.answers).toEqual([true])
  await r.close()
})

test("No and Esc are never held back by the scroll rule; Enter on the default does nothing destructive", async () => {
  for (const [keys, want] of [[["\r"], false], [["\x1b"], false], [["n"], false]] as const) {
    const r = await prompt(card())
    for (const k of keys) await r.key(k)
    expect(r.answers).toEqual([want])
    await r.close()
  }
})

test("the card shows the focus a proposal carries", async () => {
  const r = await prompt(card({ draft: { id: "coder-mia", kind: "coder", focus: "frontend: React/TS, UI", brief: "Only UI work." } }))
  expect(await r.text()).toContain("Focus: frontend: React/TS, UI")
  await r.close()
})

test("a delete proposal names its chips for what they do", async () => {
  const r = await prompt({ id: "p2", what: "remove", title: "Delete coder-dana from Ultracode in every project?", body: "Its current task here (if any) is handed back to the queue.", warnings: [], base_revision: "r1", draft: { id: "coder-dana" } })
  const t = await r.text()
  expect(t).toContain("▸ [ No, keep ]")
  expect(t).toContain("[ Yes, delete ]")
  await r.key("y")
  expect(r.answers).toEqual([true])
  await r.close()
})

test("a model proposal has no brief and no scroll rule", async () => {
  const r = await prompt({ id: "p3", what: "model", title: "Save Opus for chief (chat) for every project?", body: "Every Ultracode room picks it up.", warnings: [], base_revision: "r1" })
  await r.key("y")
  expect(r.answers).toEqual([true])
  await r.close()
})

// ---- inside the room -----------------------------------------------------------------------

const panes: any = { lanes: "", swim: "", shelf: "", map: "", table: [], events: [], nowMs: 0 }
const counts = { open: 0, verified: 0, returned: 0, reports: 0 }

test("a chief's proposal replaces the room with the card, and Esc is No", async () => {
  const answers: boolean[] = []
  function H() {
    const [p, setP] = useState<Proposal | null>(card({ draft: { id: "coder-mia", kind: "coder", brief: "SQL only." } }))
    return <RoomView theme={theme} lines={[]} panes={panes} counts={counts} phase="connected" draft="" onDraft={() => {}} onSend={() => {}} ultra proposal={p} onDecide={(y) => { answers.push(y); setP(null) }} />
  }
  let view!: Awaited<ReturnType<typeof testRender>>
  await act(async () => { view = await testRender(<H />, { width: 100, height: 28 }) })
  await act(async () => { await new Promise((r) => setTimeout(r, 40)); await view.renderOnce() })
  expect(view.captureCharFrame()).toContain("Save coder-mia for every project?")
  await act(async () => { view.mockInput.pressEscape(); await new Promise((r) => setTimeout(r, 40)) })
  expect(answers).toEqual([false])
  await act(async () => { await view.dispose() })
})

test("/minion opens the panel in a room whose hello offers it, and is unknown in the shipping security room", async () => {
  const opened: number[] = []
  async function run(hello: any) {
    function H() {
      const [d, setD] = useState("/minion")
      return <RoomView theme={theme} lines={[]} panes={panes} counts={counts} phase="connected" draft={d} onDraft={setD} onSend={() => {}} ultra hello={hello}
        minion={{ page: pageOf([...lineup, dana]), loaded: null, check: null, onList: (o) => opened.push(o), onGet: () => {}, onDraft: () => {}, onPropose: () => {}, onRemove: () => {}, onDrop: () => {} }} />
    }
    let view!: Awaited<ReturnType<typeof testRender>>
    await act(async () => { view = await testRender(<H />, { width: 100, height: 30 }) })
    await act(async () => { await new Promise((r) => setTimeout(r, 80)); await view.renderOnce() })
    await act(async () => { await view.mockInput.pressEnter(); await new Promise((r) => setTimeout(r, 80)); await view.renderOnce() })
    await act(async () => { await new Promise((r) => setTimeout(r, 300)); await view.renderOnce() })
    const t = view.captureCharFrame()
    await act(async () => { await view.dispose() })
    return t
  }
  const security = { preset: "security", layout: "security", commands: ["model", "minion", "status", "leave"], lineup: [], lineup_total: 0 }
  expect(await run(security)).toContain("ultra · security · minions")
  expect(opened).toEqual([0])
  // The shipping room's hello has no commands: /minion is a typo there, as it always was.
  opened.length = 0
  expect(await run({ preset: "", layout: "security", commands: [], lineup: [], lineup_total: 0 })).not.toContain("minions")
  expect(opened).toEqual([])
})

const many = ["read", "write", "bash", "grep", "glob", "fetch", "search", "Task_list", "lsp", "edit", "patch", "web", "group_task_complete"]
const wide = [{ ...kinds[0]!, tools: many }]

async function toolsStep() {
  const r = await panel({ page: pageOf([...lineup, dana], 0, 4, wide) })
  await r.press("a")
  await r.type("mia")
  await r.press("\r") // Name done, on Brief
  await r.press("down") // Tools
  await r.press("\r")
  return r
}
const shown = (t: string) => t.split("\n").filter((l) => /\[[x ]\] /.test(l))

test("the tools step shows at most 5 rows, with a filter line, the count and a down indicator", async () => {
  const r = await toolsStep()
  const t = await r.text()
  expect(shown(t)).toHaveLength(5)
  expect(t).toContain("filter: ")
  expect(t).toContain("13 of 13")
  expect(t).toContain("↓ 8 more")
  expect(t).not.toContain("↑ ")
  await r.close()
})

test("moving down scrolls the 5-row window and shows the up indicator", async () => {
  const r = await toolsStep()
  for (let i = 0; i < 7; i++) await r.press("down")
  const t = await r.text()
  expect(shown(t)).toHaveLength(5)
  expect(t).toContain("Task_list")
  expect(t).not.toContain("[x] read")
  expect(t).toContain("↑ 3 more")
  expect(t).toContain("↓ 5 more")
  await r.close()
})

test("typing filters by case-insensitive substring, backspace edits it, and the count follows", async () => {
  const r = await toolsStep()
  await r.type("TASK")
  let t = await r.text()
  expect(t).toContain("filter: TASK")
  expect(t).toContain("2 of 13")
  expect(shown(t).map((l) => l.replace(/^.*\] /, "").replace(/ +\(always\)/, "").trim())).toEqual(["Task_list", "group_task_complete"])
  await r.press("backspace")
  t = await r.text()
  expect(t).toContain("filter: TAS")
  await r.type("xyz")
  t = await r.text()
  expect(t).toContain("0 of 13")
  expect(t).toContain("no tool matches")
  await r.close()
})

test("space toggles the tool under the cursor of the filtered list; the always tool cannot be toggled", async () => {
  const r = await toolsStep()
  await r.type("gre")
  await r.press(" ")
  let t = await r.text()
  expect(shown(t)).toHaveLength(1)
  expect(t).toContain("[ ] grep")
  await r.press("backspace"); await r.press("backspace"); await r.press("backspace")
  t = await r.text()
  expect(t).toContain("[ ] grep")
  expect(t).toContain("[x] read")
  await r.type("group")
  await r.press(" ")
  t = await r.text()
  expect(t).toContain("[x] group_task_complete  (always)")
  await r.press("\r") // tools done
  for (let i = 0; i < 3; i++) await r.press("down") // chat, work, save
  await r.press("\r")
  expect(r.calls.propose.at(-1)!.tools).toEqual(many.filter((n) => n !== "grep"))
  await r.close()
})

test("an edit that has not loaded its saved minion blocks Save and every sub-screen, with the reason on the Save row", async () => {
  const r = await panel({ loaded: null })
  for (let i = 0; i < 3; i++) await r.press("down")
  await r.press("e")
  await r.press("\r") // Brief: nothing to edit yet
  expect(await r.text()).toContain("Edit coder-dana")
  expect(await r.text()).not.toContain("· Brief")
  await r.press("down")
  await r.press("\r") // Tools: not opened
  expect(await r.text()).not.toContain("filter:")
  await r.press("down"); await r.press("down")
  await r.press("down") // Save
  expect(await r.text()).toContain("Loading the saved minion…")
  await r.press("\r")
  expect(r.calls.propose).toEqual([])
  await r.close()
})

test("typing the name keeps every character: spaces are flagged by the name check, not trimmed away", async () => {
  const r = await panel()
  await r.press("a")
  await r.type("mia ")
  const t = await r.text()
  expect(t).toContain("coder-mia ")
  expect(t).toContain("Name must be coder-<name>.")
  await r.press("\r")
  expect(await r.text()).toContain("editing") // Enter does not move on while the name is bad
  await r.close()
})

test("clicking Back (esc) in the brief editor counts the typed brief as a change and asks before discarding", async () => {
  // An edit: the name and the saved brief are the baseline, so only the typed text can make it dirty.
  const r = await panel({ loaded: { id: "coder-dana", brief: "Old brief", tools: null, shelf: null } })
  for (let i = 0; i < 3; i++) await r.press("down")
  await r.press("e")
  await r.press("\r") // the brief editor, opened on the saved brief
  await r.type(" and more")
  const lines = (await r.text()).split("\n")
  const row = lines.findIndex((l) => l.includes("Back (esc)"))
  const col = lines[row]!.indexOf("Back (esc)")
  await act(async () => { await r.view.mockMouse.click(col + 2, row); await new Promise((res) => setTimeout(res, 40)) })
  expect(await r.text()).toContain("Discard the changes to coder-dana?")
  expect(r.calls.drop).toBe(0)
  await r.close()
})

test("e on a minion card hands the draft to the manual form, and the hint row shows the key", async () => {
  const edits: string[] = []
  const r = await prompt(card({ draft: { id: "coder-mia", kind: "coder", brief: "SQL only." } }), 30, edits)
  expect(await r.text()).toContain("e edits")
  await r.key("e")
  expect(edits).toEqual(["p1"])
  expect(r.answers).toEqual([])
  await r.close()
})

test("a card with no way to edit, or about a model, has no e", async () => {
  const edits: string[] = []
  const none = await prompt(card({ draft: { id: "coder-mia", kind: "coder", brief: "x" } }))
  expect(await none.text()).not.toContain("e edits")
  await none.key("e")
  expect(none.answers).toEqual([])
  await none.close()
  const model = await prompt(card({ what: "model", draft: undefined }), 30, edits)
  expect(await model.text()).not.toContain("e edits")
  await model.key("e")
  expect(edits).toEqual([])
  await model.close()
})

test("a draft to edit opens the form with its name, brief, tools and models, and leaving it asks", async () => {
  const opened: number[] = []
  function H() {
    const [prefill, setPrefill] = useState<MinionDraft | null>({ id: "coder-mia", kind: "coder", brief: "SQL migrations only.", tools: ["read", "bash"], chat_model: "Fast", work_model: "STRONG-1" })
    return (
      <box flexDirection="column" flexGrow={1} paddingLeft={1}>
        <MinionPanel theme={theme} preset="ultracode" prefill={prefill} onPrefilled={() => { opened.push(1); setPrefill(null) }} page={pageOf([...lineup, dana])} loaded={null} check={null} choices={choices} notice="" proposal={null}
          onList={() => {}} onGet={() => {}} onDraft={() => {}} onPropose={() => {}} onRemove={() => {}} onDecide={() => {}} onModel={() => {}} onBack={() => {}} onDrop={() => {}} />
      </box>
    )
  }
  let view!: Awaited<ReturnType<typeof testRender>>
  await act(async () => { view = await testRender(<H />, { width: 100, height: 30 }) })
  await act(async () => { await new Promise((r) => setTimeout(r, 60)); await view.renderOnce() })
  const t = view.captureCharFrame()
  expect(opened).toEqual([1])
  expect(t).toContain("Add a coder")
  expect(t).toContain("mia")
  expect(t).toContain("Brief  20 bytes")
  expect(t).toContain("Tools  3 of 4")
  expect(t).toContain("Fast")
  expect(t).toContain("Strong")
  await act(async () => { await view.dispose() })
})

test("e on the room's minion card discards it and opens the /minion form with the draft", async () => {
  const decided: boolean[] = []
  const listed: number[] = []
  const proposal = card({ draft: { id: "coder-mia", kind: "coder", brief: "SQL only.", work_model: "m2" } })
  const panes: any = { lanes: "", swim: "", shelf: "", map: "", table: [], events: [], nowMs: 0 }
  function H() {
    const [p, setP] = useState<Proposal | null>(proposal)
    return (
      <box flexDirection="column" flexGrow={1} paddingLeft={2}>
        <RoomView
          theme={theme} lines={[]} panes={panes} counts={{ open: 0, verified: 0, returned: 0, reports: 0 }} phase="connected" draft="" onDraft={() => {}} onSend={() => {}}
          models={{ choices, lanes: [] }} ultra={true} proposal={p} onDecide={(y) => { decided.push(y); setP(null) }}
          minion={{ page: pageOf([...lineup, dana]), loaded: null, check: null, onList: (o: number) => listed.push(o), onGet: () => {}, onDraft: () => {}, onPropose: () => {}, onRemove: () => {}, onDrop: () => {} }}
        />
      </box>
    )
  }
  let view!: Awaited<ReturnType<typeof testRender>>
  await act(async () => { view = await testRender(<H />, { width: 100, height: 32 }) })
  const frame = async () => { await act(async () => { await new Promise((r) => setTimeout(r, 60)); await view.renderOnce() }); return view.captureCharFrame() }
  expect(await frame()).toContain("e edits")
  await act(async () => { view.mockInput.pressKeys(["e"]); await new Promise((r) => setTimeout(r, 60)) })
  const t = await frame()
  expect(decided).toEqual([false])
  expect(listed).toEqual([0])
  expect(t).toContain("Add a coder")
  expect(t).toContain("coder-mia")
  expect(t).toContain("Work   Strong")
  await act(async () => { await view.dispose() })
})

test("on a narrow terminal the focus row keeps its editing marker and a long focus does not break it", async () => {
  const r = await panel({ width: 60 })
  await r.press("a")
  await r.type("mia")
  await r.press("\r")
  await r.press("up")
  await r.press("\r")
  await r.type("x".repeat(100))
  const t = await r.text()
  const row = t.split("\n").find((l) => l.includes("Focus")) ?? ""
  expect(row).toContain("editing")
  expect(row.length).toBeLessThanOrEqual(60)
  await r.close()
})
