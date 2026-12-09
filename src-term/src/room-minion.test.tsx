import { expect, test } from "bun:test"
import { testRender } from "@opentui/react/test-utils"
import { act, useState } from "react"
import { MinionPanel } from "./room-minion.tsx"
import { SavePrompt } from "./room-save.tsx"
import { RoomView } from "./room.tsx"
import { themeFor } from "./theme.ts"
import { READ_FIRST } from "./room-brief.ts"
import { LOCKED } from "./room-minion.ts"
import type { DraftError, MinionBrief, MinionDraft, MinionRow, MinionsPage, Proposal } from "./room-link.ts"

const theme = themeFor("dark")
const choices = [{ id: "m1", name: "Fast", model_id: "fast-1", provider: "acme" }, { id: "m2", name: "Strong", model_id: "strong-1", provider: "acme" }]
const kinds = [{ kind: "coder", prefix: "coder-", used: 1, tools: ["read", "write", "bash", "group_task_complete"], shelf: ["get"] }]

const lineup: MinionRow[] = ["chief", "clerk", "coder-alice"].map((id, i) => ({ id, display: id, alias: id.slice(0, 2).toUpperCase(), kind: id.startsWith("coder") ? "coder" : id, origin: "preset", brief_bytes: 0, chat: i === 1 ? "-" : "Opus", work: i === 0 ? "-" : "Haiku" }))
const dana: MinionRow = { id: "coder-dana", display: "Dana", alias: "DA", kind: "coder", origin: "user", brief_bytes: 312, chat: "default", work: "Sonnet" }

function pageOf(rows: MinionRow[], offset = 0, total = rows.length, ks = kinds): MinionsPage {
  return { rows, kinds: ks, total, offset, revision: "r1" }
}

type Calls = { list: number[]; get: string[]; draft: MinionDraft[]; propose: MinionDraft[]; remove: string[]; decide: boolean[]; model: number; back: number; drop: number }

async function panel(opts: { page?: MinionsPage; loaded?: MinionBrief | null; proposal?: Proposal | null; check?: { ok: boolean; errors: DraftError[] } | null; height?: number } = {}) {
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
  await act(async () => { view = await testRender(<H />, { width: 100, height: opts.height ?? 30 }) })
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

test("adding walks name, brief, tools and models, checks the name as typed without the brief, and only proposes at the end", async () => {
  const r = await panel()
  await r.press("a")
  expect(await r.text()).toContain("Add a minion")
  await r.type("mia")
  expect(r.calls.draft.at(-1)).toEqual({ id: "coder-mia", kind: "coder" })
  await r.press("\r") // the name has no error: on to the brief
  await r.type("SQL only")
  await r.press("\t") // brief -> tools
  expect(r.calls.draft.at(-1)).toEqual({ id: "coder-mia", kind: "coder", brief: "SQL only" })
  let t = await r.text()
  expect(t).toContain("[x] bash")
  expect(t).toContain("(always)")
  await r.press("down"); await r.press("down") // read, write, bash
  await r.press(" ")
  expect((await r.text())).toContain("[ ] bash")
  await r.press("\r") // tools -> models
  await r.press("right") // chat: session default -> Fast
  await r.press("down")
  await r.press("right"); await r.press("right") // work: -> Fast -> Strong
  t = await r.text()
  expect(t).toContain("chat: ‹ Fast ›")
  expect(t).toContain("work: ‹ Strong ›")
  expect(r.calls.propose).toEqual([])
  await r.press("\r")
  expect(r.calls.propose).toEqual([{ id: "coder-mia", kind: "coder", brief: "SQL only", tools: ["read", "write", "group_task_complete"], chat_model: "m1", work_model: "m2" }])
  await r.close()
})

test("a name error from the daemon shows at the name step and Enter does not move on", async () => {
  const r = await panel({ check: { ok: false, errors: [{ field: "name", text: "Name taken: coder-alice is a preset member." }, { field: "brief", text: "Briefs can't contain {{." }] } })
  await r.press("a")
  await r.type("alice")
  const t = await r.text()
  expect(t).toContain("Name taken: coder-alice is a preset member.")
  expect(t).not.toContain("Briefs can't contain")
  await r.press("\r")
  expect(await r.text()).not.toContain("enter new line")
  await r.close()
})

// ---- the proposal card: the whole brief, and the scroll rule -------------------------------

const brief = Array.from({ length: 60 }, (_, i) => `Rule ${i + 1}: keep each migration reversible.`).join("\n")
const card = (over: Partial<Proposal> = {}): Proposal => ({
  id: "p1", what: "minion", title: "Save coder-mia for every project?", body: "coder-mia (coder) joins Ultracode in every project on this machine.\nSaved to ~/.koma/ultra/presets/ultracode/minions.toml",
  warnings: [], base_revision: "r1", draft: { id: "coder-mia", kind: "coder", brief, tools: ["read"], work_model: "m1" }, ...over,
})

async function prompt(proposal: Proposal, height = 30) {
  const answers: boolean[] = []
  let view!: Awaited<ReturnType<typeof testRender>>
  await act(async () => { view = await testRender(<SavePrompt theme={theme} proposal={proposal} onAnswer={(y) => answers.push(y)} />, { width: 100, height }) })
  const text = async () => { await act(async () => { await new Promise((r) => setTimeout(r, 40)); await view.renderOnce() }); return view.captureCharFrame() }
  const key = (k: string) => act(async () => {
    if (k === "\x1b") view.mockInput.pressEscape()
    else if (k === "\t") view.mockInput.pressTab()
    else if (k === "\r") await view.mockInput.pressEnter()
    else if (k === "pagedown") view.mockInput.pressKey("\x1b[6~")
    else view.mockInput.pressKeys([k])
    await new Promise((r) => setTimeout(r, 40))
  })
  return { answers, text, key, close: () => act(async () => { await view.dispose() }) }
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
  expect(t).toContain("PgDn for more")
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

test("No and Esc are never held back by the scroll rule; Enter on the default does nothing destructive", async () => {
  for (const [keys, want] of [[["\r"], false], [["\x1b"], false], [["n"], false]] as const) {
    const r = await prompt(card())
    for (const k of keys) await r.key(k)
    expect(r.answers).toEqual([want])
    await r.close()
  }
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
  await r.press("\r")
  await r.press("\t")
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
  await r.press("\r")
  await r.press("\r")
  expect(r.calls.propose.at(-1)!.tools).toEqual(many.filter((n) => n !== "grep"))
  await r.close()
})
