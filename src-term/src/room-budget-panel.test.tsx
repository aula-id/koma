import { expect, test } from "bun:test"
import { testRender } from "@opentui/react/test-utils"
import { act, useState } from "react"
import { BudgetPanel } from "./room-budget.tsx"
import { themeFor } from "./theme.ts"
import type { BudgetEdit, BudgetView, Proposal } from "./room-link.ts"

const theme = themeFor("dark")
const view: BudgetView = {
  preset: "casual", preset_display: "Casual",
  all: { soft: 20, spent: 3.12, unpriced: false },
  lanes: [
    { avatar: "chief", display: "Chief", origin: "preset", spent: 1, tokens: 10, spend_unknown: false, no_hard: true },
    { avatar: "coder", display: "Coder", origin: "preset", spent: 0, tokens: 41000, spend_unknown: true, no_hard: false },
  ],
  lanes_total: 2,
  concurrency: { live: 3, parallel_code: 1, default_live: 3, default_parallel_code: 1, ceiling: 16 },
  goal_extra: 0, revision: "r1",
}
const proposal: Proposal = { id: "b1", what: "budget", title: "Save budget for every project?", body: "all soft 20 -> 30", warnings: [], base_revision: "r1" }

async function mount() {
  const log = { drafts: [] as BudgetEdit[][], saves: [] as BudgetEdit[][], decides: [] as boolean[], back: 0 }
  function H() {
    const [p, setP] = useState<Proposal | null>(null)
    return <BudgetPanel theme={theme} view={view} check={null} proposal={p}
      onDraft={(e) => log.drafts.push(e)} onSave={(e) => { log.saves.push(e); setP(proposal) }}
      onDecide={(y) => { log.decides.push(y); setP(null) }} onBack={() => { log.back++ }} />
  }
  let r!: Awaited<ReturnType<typeof testRender>>
  await act(async () => { r = await testRender(<H />, { width: 100, height: 40 }) })
  const text = async () => { await act(async () => { await new Promise((x) => setTimeout(x, 40)); await r.renderOnce() }); return r.captureCharFrame() }
  const key = (k: string) => act(async () => { if (k === "\r") r.mockInput.pressEnter(); else if (k === "\x1b") r.mockInput.pressEscape(); else r.mockInput.pressKeys([k]); await new Promise((x) => setTimeout(x, 40)) })
  return { r, log, text, key, type: (t: string) => act(async () => { await r.mockInput.typeText(t) }) }
}

test("the panel shows empty cells, the chief's n/a and unknown spend", async () => {
  const m = await mount()
  const t = await m.text()
  expect(t).toContain("hard —")
  expect(t).toContain("hard n/a")
  expect(t).toContain("spend unknown · 41k tokens")
  await act(async () => { await m.r.dispose() })
})

test("edit, save asks, and No leaves nothing pending", async () => {
  const m = await mount()
  await m.key("\r")
  await act(async () => { m.r.mockInput.pressBackspace(); m.r.mockInput.pressBackspace() }) // the cell opens on its value
  await m.type("30")
  await m.key("\r")
  expect(m.log.drafts.at(-1)).toEqual([{ kind: "all", field: "soft", value: 30 }])
  await m.key("s")
  expect(m.log.saves).toEqual([[{ kind: "all", field: "soft", value: 30 }]])
  expect(await m.text()).toContain("Save budget for every project?")
  await m.key("\r") // Enter on the default is No
  expect(m.log.decides).toEqual([false])
  expect(m.log.drafts.at(-1)).toEqual([])
  await act(async () => { await m.r.dispose() })
})
