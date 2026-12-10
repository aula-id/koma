import { expect, test } from "bun:test"
import { PEOPLE, COMMANDS, classify, suggest } from "./room-suggest.ts"
import { ROOM_TIPS } from "./room-composer.tsx"
import { SECURITY_VOCAB, peopleFrom, vocabFor } from "./room-vocab.ts"
import type { HelloInfo, LineupMember } from "./room-link.ts"

const member = (avatar: string, role = avatar, ink = "success", display = avatar): LineupMember => ({ avatar, role, display, alias: avatar.slice(0, 2).toUpperCase(), origin: "preset", order: 0, ink })

const SECURITY_LINEUP = ["chief", "red", "reviewer", "reporter", "clerk", "red-web", "red-api", "researcher", "re", "builder", "blue"].map((id) => member(id))
const security: HelloInfo = { preset: "security", layout: "security", commands: ["model", "status"], lineup: SECURITY_LINEUP, lineup_total: 11 }
const casual: HelloInfo = {
  preset: "casual", layout: "chat", commands: ["model", "minion", "clear", "status", "budget", "screen", "leave"], lineup_total: 3,
  lineup: [member("chief", "chief", "accent", "Chief"), member("clerk", "clerk", "success", "Clerk"), member("coder", "coder", "success", "Coder")],
}

test("no hello, an older daemon's or the security layout is today's vocabulary, unchanged", () => {
  expect(vocabFor(null)).toBe(SECURITY_VOCAB)
  expect(vocabFor({})).toBe(SECURITY_VOCAB)
  expect(vocabFor(security)).toBe(SECURITY_VOCAB)
  expect(SECURITY_VOCAB.head).toBe("secure room")
  expect(SECURITY_VOCAB.title).toBe(" secure ")
  expect(SECURITY_VOCAB.tips).toBe(ROOM_TIPS)
  expect(SECURITY_VOCAB.roster.people).toBe(PEOPLE)
  expect(SECURITY_VOCAB.roster.commands).toBe(COMMANDS)
})

test("the roster the security manifest names rebuilds today's people list, without the clerk", () => {
  expect(peopleFrom(SECURITY_LINEUP).map((p) => p.label)).toEqual(PEOPLE.map((p) => p.label))
  expect(peopleFrom(SECURITY_LINEUP)).toEqual(PEOPLE)
})

test("the casual vocabulary comes from the hello: computed head, roster people, manifest commands", () => {
  const vocab = vocabFor(casual)
  expect(vocab.head).toBe("ultra · casual")
  expect(vocab.title).toBe(" casual ")
  expect(vocab.layout).toBe("chat")
  expect(vocab.roster.people.map((p) => p.label)).toEqual(["@chief", "@coder"])
  expect(vocab.placeholder).toContain("@coder")
  // Only what this terminal can run is offered, in manifest order, with /stop before /leave.
  expect(vocab.roster.commands.map((c) => c.label)).toEqual(["/model", "/minion", "/clear", "/status", "/budget", "/screen", "/stop", "/leave"])
  expect(vocab.roster.commands.some((c) => c.label === "/target" || c.label === "/checklist")).toBe(false)
  expect(JSON.stringify(vocab.tips) + JSON.stringify(vocab.empty)).not.toMatch(/target|checklist/)
  expect(vocab.ink.coder).toBe("success")
  expect(vocab.ink.chief).toBe("accent")
  expect(JSON.stringify(vocab)).not.toMatch(/secure|\/shelf|@red/)
})

test("a user lane in the roster is addressable and a typo is judged against the preset's own commands", () => {
  const vocab = vocabFor({ ...casual, lineup: [...casual.lineup!, { ...member("coder-dana", "coder"), origin: "user" }] })
  expect(suggest("@coder-", vocab.roster).rows.map((r) => r.label)).toEqual(["@coder-dana"])
  expect(suggest("/ta", vocab.roster).rows).toEqual([])
  expect(suggest("/sh", vocab.roster).rows).toEqual([])
  expect(classify("/shelf", vocab.roster)).toEqual({ kind: "unknown", word: "/shelf", near: "" })
  expect(classify("/screen split", vocab.roster)).toEqual({ kind: "screen", mode: "split" })
  expect(classify("/target", vocab.roster)).toMatchObject({ kind: "unknown", word: "/target" })
  expect(classify("/stop coder", vocab.roster)).toEqual({ kind: "stop", who: "coder" })
  // The security room still knows its own words.
  expect(classify("/shelf")).toEqual({ kind: "message" })
})

test("casual offers /stop with the roster and no target or checklist command", () => {
  const vocab = vocabFor(casual)
  expect(suggest("/stop ", vocab.roster).rows.map((r) => r.label)).toEqual(["all", "coder"])
})

test("the security preset inside an ultra room gains /minion; the shipping security room's own hello does not", () => {
  expect(vocabFor(security)).toBe(SECURITY_VOCAB)
  const ultra = vocabFor({ ...security, commands: ["model", "minion", "status"] })
  expect(ultra.roster.commands.map((c) => c.label)).toEqual(["/model", "/minion", "/clear", "/status", "/shelf", "/trajectory", "/report", "/screen", "/stop", "/security", "/leave"])
  expect(ultra.roster.screens).toContain("/minion")
  expect(classify("/minion", ultra.roster)).toEqual({ kind: "message" })
  expect(classify("/minion x", ultra.roster)).toEqual({ kind: "args", word: "/minion" })
  expect(ultra.head).toBe("secure room")
  // The constants themselves are untouched.
  expect(COMMANDS.map((c) => c.label)).not.toContain("/minion")
})

test("the ultracode vocabulary offers /tasks and never /plan or /queue; casual has no /tasks", () => {
  const ultracode: HelloInfo = {
    preset: "ultracode", layout: "swarm", lineup_total: 2, commands: ["model", "minion", "clear", "status", "budget", "target", "checklist", "lane", "tasks", "land", "screen", "leave"],
    lineup: [member("chief", "chief", "accent", "Chief"), member("coder-alice", "coder", "success", "coder-alice")],
  }
  const vocab = vocabFor(ultracode)
  const labels = vocab.roster.commands.map((c) => c.label)
  expect(labels).toContain("/tasks")
  expect(labels).not.toContain("/plan")
  expect(labels).not.toContain("/queue")
  expect(vocab.roster.screens).toContain("/tasks")
  expect(vocab.placeholder).toBe("Ask the chief…   /tasks · /land · /budget")
  expect(classify("/tasks", vocab.roster).kind).not.toBe("unknown")
  expect(classify("/plan", vocab.roster)).toMatchObject({ kind: "unknown", word: "/plan" })
  expect(classify("/queue", vocab.roster)).toMatchObject({ kind: "unknown", word: "/queue" })
  expect(vocab.tips.join("\n")).not.toMatch(/\/plan|\/queue/)
  expect(classify("/tasks", vocabFor(casual).roster)).toMatchObject({ kind: "unknown" })
})

test("casual and ultracode take /screen with its four modes", () => {
  const swarm = vocabFor({ preset: "ultracode", layout: "swarm", lineup_total: 2, commands: ["model", "tasks", "screen", "leave"], lineup: [member("chief", "chief")] })
  for (const vocab of [vocabFor(casual), swarm]) {
    expect(vocab.roster.commands.some((c) => c.label === "/screen")).toBe(true)
    expect(classify("/screen team", vocab.roster)).toEqual({ kind: "screen", mode: "team" })
    expect(classify("/screen nope", vocab.roster)).toMatchObject({ kind: "unknown" })
  }
})
