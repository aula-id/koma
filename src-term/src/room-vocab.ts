import type { HelloInfo, LineupMember } from "./room-link.ts"
import { SECURITY_ROSTER, type Roster, type Suggestion } from "./room-suggest.ts"
import { ROOM_TIPS } from "./room-composer.tsx"

/**
 * What a room calls things: the words and the roster of one preset. The security room keeps its
 * own constants (today's strings, byte for byte); every other layout builds its vocabulary from the
 * hello (`lineup`, `commands`, `preset`), so a preset adds no per-preset terminal code but a layout.
 */
export type Vocab = {
  preset: string
  layout: string
  /** The words after `Koma | `. Its width is computed, not fixed. */
  head: string
  /** The composer box title. */
  title: string
  tips: string[]
  placeholder: string
  /** What an empty transcript says. */
  empty: string[]
  roster: Roster
  /** Avatar id to ink name (`accent`, `error`, `info`, `warn`, `success`). */
  ink: Record<string, string>
  /** The slash commands the preset offers, by id (`target`, `checklist`, ...). */
  commands: string[]
}

const CLEAR_DETAIL = "delete this room and start over: asks first, then the preset picker"

export const SECURITY_VOCAB: Vocab = {
  preset: "security",
  layout: "security",
  head: "secure room",
  title: " secure ",
  tips: ROOM_TIPS,
  placeholder: "Message the Chief, @red for a specialist, /status for the lanes",
  empty: ["Message the Chief to start. The Chief hands work to the specialists.", "@red talks to a specialist directly. /status, /shelf, /trajectory and /model open full screen. /screen picks what this view shows."],
  roster: SECURITY_ROSTER,
  ink: {},
  commands: ["model", "status", "shelf", "trajectory", "report", "screen", "stop", "security", "leave"],
}

/**
 * The security preset inside an ultra room: the security room's own words and roster (they stay
 * byte for byte), plus `/minion` after `/model`. A hello with no `minion` command never gets it,
 * so the shipping `/security` room is unchanged.
 */
export const ULTRA_SECURITY_VOCAB: Vocab = (() => {
  const minion = { label: "/minion", detail: "add, edit or delete your own minions", insert: "/minion" }
  const at = SECURITY_ROSTER.commands.findIndex((c) => c.label === "/model") + 1
  const clear = { label: "/clear", detail: CLEAR_DETAIL, insert: "/clear" }
  const commands = [...SECURITY_ROSTER.commands.slice(0, at), minion, clear, ...SECURITY_ROSTER.commands.slice(at)]
  return { ...SECURITY_VOCAB, roster: { ...SECURITY_ROSTER, commands, screens: [...SECURITY_ROSTER.screens, "/minion"] }, commands: [...SECURITY_VOCAB.commands.slice(0, 1), "minion", "clear", ...SECURITY_VOCAB.commands.slice(1)] }
})()

/** What each person does, by avatar id, then by role. A user lane without an entry is just named. */
const DETAIL: Record<string, string> = {
  chief: "coordinates the room",
  red: "probes the target",
  reviewer: "verifies findings independently",
  reporter: "writes the report",
  "red-web": "probes the web surface",
  "red-api": "probes the API surface",
  researcher: "looks into questions",
  re: "reverse engineers binaries",
  builder: "implements coding tasks",
  blue: "defends and hardens",
  coder: "changes the code in this folder",
  "code-reviewer": "reviews each task's diff before it is tested",
  "code-tester": "tests the merge candidate and adds tests",
}

/** Roles that speak only to the chief, so they are not listed. */
const SILENT_ROLES = ["clerk"]

/** `@name` rows from the roster, in lineup order. The clerk is not addressable. */
export function peopleFrom(lineup: LineupMember[]): Suggestion[] {
  return lineup
    .filter((m) => !SILENT_ROLES.includes(m.role))
    .map((m) => ({ label: `@${m.avatar}`, detail: DETAIL[m.avatar] ?? DETAIL[m.role] ?? m.display, insert: `@${m.avatar} ` }))
}

/** The slash commands this terminal can run, with their copy. The manifest picks and orders; `stop` is always there. */
const COMMAND_COPY: Record<string, { detail: string; screen: boolean }> = {
  model: { detail: "choose the model each minion runs", screen: true },
  minion: { detail: "add, edit or delete your own minions", screen: true },
  clear: { detail: CLEAR_DETAIL, screen: false },
  status: { detail: "the checklist and every lane at a glance", screen: true },
  screen: { detail: "what the room shows: combine, split, user (chief only, the default) or team", screen: false },
  shelf: { detail: "the shelf: team notes, reports and findings; search, open, delete a note", screen: true },
  budget: { detail: "spend limits per lane and for all of /ultra; /budget +5 raises the current limit", screen: false },
  target: { detail: "shortcut to set a goal: the repos and the branch (or just tell the chief)", screen: true },
  checklist: { detail: "what is set for this room: goal, repos, test command", screen: true },
  tasks: { detail: "every task: diff, why, pause, retry, drop; pause or drop the goal; land", screen: true },
  lane: { detail: "one lane in full: /lane bob", screen: false },
  land: { detail: "land the finished work on the goal branch, in every repo or none", screen: true },
  stop: { detail: "stop a minion, or everything: /stop coder, /stop all", screen: false },
  leave: { detail: "back to the coding chat: /leave switch keeps the room running, /leave stop ends it", screen: false },
}

function commandsFrom(ids: string[]): { rows: Suggestion[]; screens: string[]; known: string[] } {
  const known = ids.filter((id) => id in COMMAND_COPY)
  if (!known.includes("stop")) {
    const at = known.indexOf("leave")
    known.splice(at < 0 ? known.length : at, 0, "stop")
  }
  const rows = known.map((id) => ({ label: `/${id}`, detail: COMMAND_COPY[id]!.detail, insert: `/${id}` }))
  return { rows, screens: known.filter((id) => COMMAND_COPY[id]!.screen).map((id) => `/${id}`), known }
}

const CHAT_TIPS = [
  "Ask the team. The chief does quick work itself and hands code changes to the coder",
  "@coder talks to a lane directly",
  "!pwd runs a shell command right away, without the model",
  "Shift+Enter or Ctrl+J starts a new line",
  "Ctrl+V pastes an image from the clipboard; a long paste or an image path becomes a chip",
  "Tab completes a command or a name",
  "/status shows every lane",
  "Ctrl+C or Esc stops what is being said; /leave goes back to the chat",
  "/stop coder or /stop all cuts off the work",
  "Esc twice clears the draft; Up on the empty box brings it back",
]

const SWARM_TIPS = [
  "Ask the chief. With a goal it plans the work, and the coders each take a task in their own worktree",
  "/tasks lists every task: see its diff, why it is where it is, pause, retry or drop it",
  "/lane bob opens one lane in full",
  "/land puts the finished work on your goal branch in every repo, after a confirm that defaults to No",
  "Tell the chief the goal in chat (what, which repos, which branch), then press y. /target opens the same box",
  "With no goal the chief just codes and runs git for you. A goal is only for team work and /land",
  "The next goal's y cleans up the last one: its worktrees, branches, tasks and shelf",
  "@alice talks to a lane directly",
  "Shift+Enter or Ctrl+J starts a new line",
  "Ctrl+V pastes an image from the clipboard; a long paste or an image path becomes a chip",
  "Tab completes a command or a name",
  "Ctrl+C or Esc stops what is being said; /leave goes back to the chat",
  "/stop coder-bob or /stop all cuts off the work",
  "Esc twice clears the draft; Up on the empty box brings it back",
]

/** The vocabulary a hello asks for. No hello, or an older daemon's, is the security room. */
export function vocabFor(hello: Partial<HelloInfo> | null | undefined): Vocab {
  if (!hello || !hello.layout || hello.layout === "security") return hello?.commands?.includes("minion") ? ULTRA_SECURITY_VOCAB : SECURITY_VOCAB
  const preset = hello.preset || hello.layout
  const lineup = hello.lineup ?? []
  const people = peopleFrom(lineup)
  const cmds = commandsFrom(hello.commands ?? [])
  const ink: Record<string, string> = {}
  for (const m of lineup) ink[m.avatar] = m.ink
  const lane = people.find((p) => p.label !== "@chief")
  const who = lane ? `${lane.label} to talk to ${lane.label.slice(1)}` : "@chief to talk to the chief"
  const swarm = hello.layout === "swarm"
  const has = (id: string) => cmds.known.includes(id)
  const hints = ["tasks", "land", "budget"].filter(has).map((id) => (id === "lane" ? "/lane bob" : `/${id}`)).join(" · ")
  return {
    preset,
    layout: hello.layout,
    head: `ultra · ${preset}`,
    title: ` ${preset} `,
    tips: swarm ? SWARM_TIPS : CHAT_TIPS,
    placeholder: swarm ? `Ask the chief…   ${hints}` : `Ask the team…  (${who})`,
    empty: swarm
      ? ["Ask the chief anything. It reads, edits and runs commands itself. Say a goal and it brings in the coders.", "/tasks, /lane <name> and /status open full screen. /screen picks what this view shows."]
      : ["Ask the team to start. The chief hands code changes to the coder.", `${lane ? `${lane.label} talks to a lane directly. ` : ""}/status opens full screen. /screen picks what this view shows.`],
    roster: { people, commands: cmds.rows, screens: cmds.screens },
    ink,
    commands: cmds.known,
  }
}

/** The ink name a theme resolves for an author: from the roster when it names the author, else the security rule. */
export function inkName(author: string, vocab: Vocab): string | undefined {
  return vocab.ink[author] ?? vocab.ink[author.toLowerCase()]
}
