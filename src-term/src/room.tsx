import { createContext, memo, useContext, useEffect, useMemo, useRef, useState, type ReactNode } from "react"
import { SyntaxStyle, type ScrollBoxRenderable } from "@opentui/core"
import { useKeyboard, useRenderer, useTerminalDimensions } from "@opentui/react"
import { scrollbars, type Theme } from "./theme.ts"
import { Action, Panel } from "./modes/bits.tsx"
import { AssistantCard, MarkdownBody, Reasoning, SuggestPopup, ToolCard } from "./chat.tsx"
import { RoomComposer } from "./room-composer.tsx"
import { CLOSED, chosen, completion, dismissed, moved, popupView, settled, type PopupState } from "./room-popup.ts"
import { syntaxStyles } from "./syntax.ts"
import { capLines, forSide, mountedFrom, reduceLines, say, teamCount, userCount, type Item, type Line, type Screen } from "./room-turns.ts"
import { saveScreen, savedScreen, splitLayout } from "./room-screen.ts"
import { RoomLink, type BudgetEdit, type BudgetView, type FieldError, type SpendInfo, type ChecklistSlot, type DraftError, type DraftResult, type EventInfo, type HelloInfo, type LaneInfo, type LandDryRun, type LaneRow, type MinionBrief, type MinionDraft, type MinionsPage, type ModelChoice, type NoteRow, type Proposal, type RoomFrame, type SwarmStatus, type GitInitAsk, type GoalPreview, type TaskAction, type TaskDiff, type TaskWhy } from "./room-link.ts"
import { busySummary, chatLine, clip, eventCells, gaugeLine, laneCells, laneHeader, phaseMark, standing } from "./room-status.ts"
import { classify } from "./room-suggest.ts"
import { paletteWindowRows } from "./palette.ts"
import { ModelPicker } from "./room-model.tsx"
import { MinionPanel } from "./room-minion.tsx"
import { OwnProposal } from "./room-minion.ts"
import { SaveOverlay } from "./room-save.tsx"
import { ConfirmOverlay } from "./room-overlay.tsx"
import type { OverlaySpec } from "./room-overlay.ts"
import { BrowseScreen, type BrowseData, type OpenItem } from "./room-browse.tsx"
import { openUltraRoom, retireUltraRoom, stopUltraRoom } from "./paths.ts"
import type { UltraCard } from "./protocol.ts"
import { EMPTY_SHELF, FALLBACK_CARDS, clearSpec, escBacksOut, wipeFailure, wipeSplash } from "./ultra-pick.ts"
import { PresetPicker } from "./ultra-pick.tsx"
import type { AdmissionGauge, FallbackLane, WipeInfo } from "./room-link.ts"
import { LaneView, LandOverlay, SwarmBody } from "./room-swarm.tsx"
import { GoalOverlay } from "./room-goal.tsx"
import { fallbackChip, fallbackSpec, guidedLanes, guidedSummary, type GuidedLane } from "./room-fallback.ts"
import { answerGoal, gitInitSpec } from "./room-goal.ts"
import { activityParts, findLane, reduceOffer } from "./room-swarm.ts"
import { casualWidths, changeRows, laneCard, swarmWidths, tooSmall } from "./room-agents.ts"
import { UltraTooSmall } from "./room-agents.tsx"
import { TasksView, type TasksData, type TasksIo } from "./room-tasks.tsx"
import { InertContext, useKeyboard as usePageKeys } from "./room-inert.ts"
import { ChatBody, ChecklistCard, ChecklistRows, useSpinner } from "./room-chat.tsx"
import { BudgetPanel } from "./room-budget.tsx"
import { parseRaise, spendLabel, spendRows } from "./room-budget.ts"
import { goalBranch, headerTarget, repoCountOf, targetSlot, targetStrip } from "./room-checklist.ts"
import { vocabFor } from "./room-vocab.ts"
import { prettyText, toolDigest } from "./room-pretty.ts"
import { useWarningToasts } from "./runtime-warnings.ts"
import { isTipsCommand, tipsNotice, toggleTips } from "./tips-setting.ts"
import { OpeningSplash } from "./loading.tsx"
import { IDLE_COLLECT_MS, ramTone, useIdleCollect, usePressureValve } from "./pressure.ts"
import { memoryFootprint } from "./footprint.ts"

export type { Line } from "./room-turns.ts"
export type ModelList = { choices: ModelChoice[]; lanes: LaneRow[] }
export type Counts = { open: number; verified: number; returned: number; reports: number }

/** Two Escapes inside this many milliseconds count as a double Esc. */
const DOUBLE_ESC_MS = 600

/** An ultra room: its own daemon, which keeps working after `/leave`. `/leave stop` ends it. */
export function RoomScreen({
  id,
  theme,
  syntaxStyle,
  onLeave,
  ctrlC,
  entry,
  onPreset,
  deps,
}: {
  id: string
  theme: Theme
  syntaxStyle?: SyntaxStyle
  onLeave: () => void
  ctrlC?: { current: () => void }
  /** Set by /ultra: the remembered preset (null shows the picker), and the picker's rows. */
  entry?: { preset: string | null; cards: UltraCard[] }
  /** The preset the room runs, once chosen (the chat's mark). */
  onPreset?: (preset: string | null) => void
  /** A test's way in: its own link and its own way of opening the room. Production passes none. */
  deps?: { open?: (id: string, preset: string | null) => Promise<string>; makeLink?: (onFrame: (frame: RoomFrame) => void, onError: (text: string) => void) => RoomLink }
}) {
  const [lines, setLines] = useState<Line[]>([])
  const [lanes, setLanes] = useState("")
  const [swim, setSwim] = useState("")
  const [shelf, setShelf] = useState("")
  const [map, setMap] = useState("")
  const [roster, setRoster] = useState<Roster>({ table: [], events: [], nowMs: 0 })
  const [counts, setCounts] = useState<Counts>({ open: 0, verified: 0, returned: 0, reports: 0 })
  const [models, setModels] = useState<ModelList>({ choices: [], lanes: [] })
  const [notice, setNotice] = useState("")
  // An ultra room saves a model after a yes or no; a room with no ultra entry (tests only) applies it at once.
  const [ultra, setUltra] = useState(false)
  const [proposal, setProposal] = useState<Proposal | null>(null)
  // The `/minion` panel's data: one page of rows, the one brief an edit fetched, and the last dry run.
  const [minions, setMinions] = useState<MinionsPage | null>(null)
  const [minionSaved, setMinionSaved] = useState(0)
  const [minionBrief, setMinionBrief] = useState<MinionBrief | null>(null)
  const [draftCheck, setDraftCheck] = useState<DraftResult | null>(null)
  const minionOffset = useRef(0)
  const ownMinionProposal = useRef(new OwnProposal())
  const [flash, setFlash] = useState("")
  const [inserted, setInserted] = useState<Inserted | null>(null)
  const [browse, setBrowse] = useState<BrowseData | null>(null)
  const [notes, setNotes] = useState<NoteRow[] | null>(null)
  const [item, setItem] = useState<OpenItem | null>(null)
  const [draft, setDraft] = useState("")
  const [screen, setScreenNow] = useState<Screen>(() => savedScreen())
  const [hello, setHello] = useState<HelloInfo | null>(null)
  const [checklist, setChecklist] = useState<ChecklistSlot[]>([])
  // The goal overlay (chief proposal or `/target`) and the git-init question, until answered.
  const [goal, setGoal] = useState<GoalPreview | null>(null)
  // Lanes that wait for a choice between the free model and another one; Esc hides the question until the daemon asks again.
  const [waiting, setWaiting] = useState<FallbackLane[]>([])
  const [later, setLater] = useState(false)
  const [gitAsk, setGitAsk] = useState<GitInitAsk | null>(null)
  // How many repos the room has, as far as the daemon has said (0 = not known yet).
  const [repoCount, setRepoCount] = useState(0)
  // The daemon offered `git init`: the room has no repository yet.
  const [noRepo, setNoRepo] = useState(false)
  const [budget, setBudget] = useState<BudgetView | null>(null)
  const draftFor = useRef<"budget" | "minion">("minion")
  const [budgetCheck, setBudgetCheck] = useState<{ ok: boolean; errors: FieldError[] } | null>(null)
  const [spend, setSpend] = useState<SpendInfo | null>(null)
  // The swarm (ultracode): kept as the same object while a status frame changes nothing in it, so the boxes are not rebuilt.
  const [swarm, setSwarm] = useState<SwarmStatus | undefined>(undefined)
  // What `/tasks` and `/land` asked the daemon for. Dropped when the dashboard closes (onClear).
  const [dry, setDry] = useState<LandDryRun | null>(null)
  // The chief's offer to land a finished goal: the same overlay as `/land`, with its summary above the rows.
  const [landOffer, setLandOffer] = useState<{ token: string; summary: string } | null>(null)
  const landOfferToken = useRef("")
  const [taskDiff, setTaskDiff] = useState<TaskDiff | null>(null)
  const [taskWhy, setTaskWhy] = useState<TaskWhy | null>(null)
  const [taskResult, setTaskResult] = useState<TaskAction | null>(null)
  const setScreen = (next: Screen) => { setScreenNow(next); saveScreen(next, hello?.preset) }
  const [phase, setPhase] = useState("starting the room daemon")
  // The loading screen covers the wait on both sides: until the room answers, and from the
  // moment `/leave` is typed until the coding daemon is back.
  const [ready, setReady] = useState(false)
  const [failed, setFailed] = useState(false)
  const [going, setGoing] = useState(false)
  // /ultra: which preset runs and the /clear wipe. All hooks stay above the early returns.
  const ultraEntry = entry !== undefined
  const cards = entry?.cards.length ? entry.cards : FALLBACK_CARDS
  const [chosen, setChosen] = useState<string | null>(entry?.preset ?? null)
  type Switch = { stage: "ask" } | { stage: "confirm"; info: WipeInfo } | { stage: "wiping" }
  const [sw, setSw] = useState<Switch | null>(null)
  const swRef = useRef<Switch | null>(null)
  swRef.current = sw
  const picking = ultraEntry && chosen === null
  useEffect(() => { if (ultraEntry) onPreset?.(chosen) }, [ultraEntry, chosen])
  useEffect(() => {
    if (!flash) return
    const timer = setTimeout(() => setFlash(""), 5000)
    return () => clearTimeout(timer)
  }, [flash])
  // A runtime warning shows on the flash line, never on stderr over the screen.
  useWarningToasts(setFlash)
  const link = useRef<RoomLink | null>(null)
  const leaving = useRef(false)

  useEffect(() => {
    let dead = false
    const room = (deps?.makeLink ?? ((onFrame, onError) => new RoomLink(onFrame, onError)))(
      (frame) => {
        if (dead) return
        if (frame.type === "hello") setUltra(frame.kind === "ultra")
        if (frame.type === "wipe_summary") { setSw((current) => current?.stage === "ask" ? { stage: "confirm", info: frame.summary } : current); return }
        if (frame.type === "wipe_done") { wipeDone.current(); return }
        if (frame.type === "notice" && /^Could not wipe/.test(frame.text) && swRef.current) { setSw(null); setFlash(frame.text); return }
        if (frame.type === "budget") { setBudget(frame.view); return }
        // One frame answers both panels' dry runs: the last one asked says whose it is.
        if (frame.type === "draft_check") {
          if (draftFor.current === "budget") setBudgetCheck({ ok: frame.ok, errors: frame.errors })
          else setDraftCheck({ ok: frame.ok, errors: frame.errors, alias: frame.alias, id: frame.id })
          return
        }
        if (frame.type === "status") {
          setSpend(frame.spend ?? null)
          setSwarm((current) => JSON.stringify(current) === JSON.stringify(frame.swarm) ? current : frame.swarm)
        }
        if (frame.type === "land_dry_run") { setDry(frame.dry); return }
        if (frame.type === "land_offer" || frame.type === "land_offer_closed") {
          const next = reduceOffer(landOfferToken.current ? { token: landOfferToken.current, summary: "" } : null, frame)
          if (next.askDry && next.offer) {
            // The same report as `/land`, asked for now; a resend of the same offer (a reconnect) keeps the answer in progress.
            landOfferToken.current = next.offer.token
            setLandOffer(next.offer)
            setDry(null)
            room.landDryRun()
          } else if (!next.offer && landOfferToken.current) {
            landOfferToken.current = ""
            setLandOffer(null)
            setDry(null)
          }
          return
        }
        if (frame.type === "task_diff") { setTaskDiff(frame.diff); return }
        if (frame.type === "task_why") { setTaskWhy(frame.why); return }
        if (frame.type === "task_action") { setTaskResult(frame.result); return }
        if (frame.type === "proposal") { ownMinionProposal.current.seen(frame); setProposal(frame); return }
        if (frame.type === "proposal_closed") {
          // A late close of a replaced card must not take down the one that replaced it.
          setProposal((current) => current && current.id !== frame.id && frame.outcome === "replaced" ? current : null)
          setNotice(closedNotice(frame.outcome))
          // A save changed the team: read the page again.
          const own = ownMinionProposal.current.closed(frame.id)
          if (frame.outcome === "saved") {
            // Only the proposal the form made closes the form: a saved proposal of the chief's does not.
            if (own) setMinionSaved((n) => n + 1)
            room.listMinions(minionOffset.current)
          }
          return
        }
        if (frame.type === "minions") { setMinions(frame); return }
        if (frame.type === "minion") { setMinionBrief(frame); return }
        if (frame.type === "hello" && frame.layout) {
          setHello({ preset: frame.preset ?? "", layout: frame.layout, commands: frame.commands ?? [], lineup: frame.lineup ?? [], lineup_total: frame.lineup_total ?? 0 })
          // Each preset remembers its own screen; the security room keeps today's file.
          setScreenNow(savedScreen(frame.preset))
        } else if (frame.type === "checklist") {
          setChecklist(frame.slots)
        } else if (frame.type === "goal_proposal") {
          // The daemon resends an open proposal on reconnect; the same token keeps what the user is editing.
          setGoal((current) => current && current.token === frame.preview.token ? current : frame.preview)
          if (frame.preview.available.length) { setRepoCount(frame.preview.available.length); setNoRepo(false) }
        } else if (frame.type === "goal_closed") setGoal((current) => current && (!frame.token || current.token === frame.token) ? null : current)
        else if (frame.type === "git_init_proposal") { setGitAsk(frame.ask); setNoRepo(true) }
        applyFrame(frame, setLines, setLanes, setSwim, setShelf, setMap, setPhase, setCounts, setModels, setNotice, setRoster, setFlash, setInserted, setBrowse, setItem, setNotes, (lanes) => { setWaiting(lanes); setLater(false) })
      },
      (text) => { if (!dead && !leaving.current) setPhase(text) },
    )
    link.current = room
    if (ultraEntry && !chosen) return () => { dead = true; room.close() }
    void (deps?.open ? deps.open(id, chosen) : chosen ? openUltraRoom(id, chosen) : Promise.reject(new Error("no room was chosen")))
      .then((roomId) => room.start(roomId))
      .then(() => { if (!dead) setReady(true) })
      .catch((error: unknown) => { if (!dead) { setFailed(true); setPhase(error instanceof Error ? error.message : String(error)) } })
    return () => {
      dead = true
      room.close()
    }
  }, [id, chosen])

  // `WipeDone`: the room has exited. The retire driver deletes it, then the picker opens (any preset, the same one too).
  const wipeDone = useRef(() => {})
  wipeDone.current = () => {
    const now = swRef.current
    if (!now || now.stage !== "wiping" || !chosen) return
    const from = chosen
    link.current?.close()
    void retireUltraRoom(id, null).then((error) => {
      if (error) {
        leaving.current = true
        setSw(null)
        setFailed(true)
        setPhase(wipeFailure(cards, from, error))
        return
      }
      setLines([]); setHello(null); setChecklist([]); setGoal(null); setGitAsk(null); setProposal(null); setDry(null); setTaskDiff(null); setTaskWhy(null); setTaskResult(null); setSwarm(undefined); setReady(false)
      setBrowse(EMPTY_SHELF.browse); setNotes(EMPTY_SHELF.notes); setItem(EMPTY_SHELF.item)
      setSw(null)
      setChosen(null)
    })
  }

  // Leaving only detaches: the room daemon keeps working. `stop` ends it too.
  const leave = (stop = false) => {
    leaving.current = true
    setGoing(true)
    link.current?.close()
    void (stop && chosen ? stopUltraRoom(id, chosen) : Promise.resolve()).then(onLeave).catch((error: unknown) => {
      leaving.current = false
      setGoing(false)
      setFailed(true)
      setPhase(error instanceof Error ? error.message : String(error))
    })
  }

  const leaveRef = useRef(leave)
  leaveRef.current = leave
  // On the loading screen there is no prompt to answer: Ctrl+C or Esc leaves at once.
  const waitingRef = useRef(false)
  waitingRef.current = !ready && !failed && !going && !picking && !sw
  const interruptRef = useRef<() => void>(() => {})
  interruptRef.current = () => link.current?.interrupt()
  useKeyboard((key) => { if (waitingRef.current && key.name === "escape") leaveRef.current() })
  // `/clear` waiting for the summary: Esc backs out, so a lost link cannot trap the user.
  useKeyboard((key) => { if (key.eventType !== "release" && key.name === "escape" && escBacksOut(swRef.current?.stage)) setSw(null) })
  // /ultra only (never the security room): a terminal under the minimum gets one screen, and Esc goes
  // back to the coding agent. The room keeps working; /ultra comes back to it.
  const { width: termWidth, height: termHeight } = useTerminalDimensions()
  const narrow = ultraEntry && !going && tooSmall(termWidth, termHeight)
  const narrowRef = useRef(narrow)
  narrowRef.current = narrow
  useKeyboard((key) => { if (narrowRef.current && !waitingRef.current && key.name === "escape") leaveRef.current() })
  // Ctrl+C never asks. While loading it leaves; otherwise it stops what is being said, like Esc.
  useEffect(() => {
    if (!ctrlC) return
    const before = ctrlC.current
    ctrlC.current = () => { if (waitingRef.current || narrowRef.current) leaveRef.current(); else interruptRef.current() }
    return () => { ctrlC.current = before }
  }, [ctrlC])

  // `/clear`: ask what the wipe would delete; the answer opens the confirm. Nothing is touched until Yes.
  const startClear = () => {
    setSw({ stage: "ask" })
    link.current?.wipePreview(null)
  }

  const send = (override?: string) => {
    const text = (override ?? draft).trim()
    setDraft("")
    if (!text) return
    if (ultraEntry && /^\/clear$/i.test(text)) {
      startClear()
      return
    }
    if (/^\/leave\s+stop$/i.test(text)) {
      leave(true)
      return
    }
    if (/^\/leave(\s+switch)?$/i.test(text)) {
      leave()
      return
    }
    setLines((current) => capLines([...current, say("you", text)]))
    link.current?.sendUser(text)
  }

  if (narrow) return <UltraTooSmall theme={theme} width={termWidth} height={termHeight} />
  if (picking) {
    return <PresetPicker
      theme={theme}
      cards={cards}
      current={null}
      title="Ultra · pick a preset"
      onCancel={() => leaveRef.current()}
      onPick={(next) => setChosen(next)}
    />
  }
  if (sw?.stage === "ask") return <OpeningSplash theme={theme} escBack />
  if (sw?.stage === "wiping" && chosen) return <Splash theme={theme} lines={[wipeSplash(cards, chosen)]} />
  if (going || (!ready && !failed)) return <OpeningSplash theme={theme} escBack={!going} />

  const wipe = sw?.stage === "confirm" && chosen ? sw.info : null
  return (
    <RoomView
      theme={theme}
      syntaxStyle={syntaxStyle}
      overlay={wipe && chosen ? { spec: clearSpec(chosen, wipe), onAnswer: (yes) => {
        if (!yes) { setSw(null); return }
        setSw({ stage: "wiping" })
        link.current?.wipe(wipe.token)
      } } : null}
      lines={lines}
      screen={screen}
      onScreen={setScreen}
      panes={{ lanes, swim, shelf, map, ...roster }}
      counts={counts}
      phase={phase}
      draft={draft}
      onDraft={setDraft}
      onSend={send}
      models={models}
      notice={notice}
      flash={flash}
      inserted={inserted}
      onInserted={() => setInserted(null)}
      onPaste={(text) => link.current?.paste(text)}
      onPasteImage={() => link.current?.pasteImage()}
      onInterrupt={() => link.current?.interrupt()}
      browse={browse}
      item={item}
      notes={{ data: notes, onRefresh: () => link.current?.notes(), onDelete: (key) => link.current?.deleteNote(key) }}
      onBrowse={() => link.current?.browse()}
      onOpenItem={(key) => link.current?.open(key)}
      onStop={(who) => link.current?.stop(who)}
      fallback={waiting.length > 0 ? {
        lanes: waiting,
        asking: !later,
        onKeep: () => { setLater(true); link.current?.fallbackAck(true, waiting) },
        onLater: () => { setLater(true); link.current?.fallbackAck(false) },
        onDone: (answered, skipped) => {
          setNotice(guidedSummary(answered, skipped)); setFlash(guidedSummary(answered, skipped))
          // A walk that leaves lanes held asks later, so the same prompt does not come straight back.
          if (skipped > 0) { setLater(true); link.current?.fallbackAck(false) }
        },
      } : null}
      onOpenModels={() => link.current?.requestModels()}
      onSetModel={(avatar, lane, model) => { setNotice(""); link.current?.setModel(avatar, lane, model) }}
      hello={hello}
      checklist={checklist}
      goal={goal ? {
        preview: goal,
        onDraft: (branch, scope) => link.current?.goalDraft(branch, scope),
        onAnswer: (yes) => {
          setGoal(null)
          answerGoal(link.current, goal, yes)
        },
      } : null}
      gitInit={gitAsk ? { ask: gitAsk, onAnswer: (yes) => { setGitAsk(null); link.current?.gitInit(gitAsk.token, yes) } } : null}
      repos={repoCountOf(swarm, repoCount)}
      noRepo={noRepo && repoCountOf(swarm, repoCount) === 0}
      onAskTarget={() => link.current?.askGoal()}
      onGetChecklist={() => link.current?.getChecklist()}
      ultra={ultra}
      proposal={proposal}
      onPropose={(avatar, lane, choice) => { setNotice(""); link.current?.proposeModel(avatar, lane, choice) }}
      onDecide={(yes) => { if (proposal) link.current?.decide(proposal.id, yes, proposal.base_revision) }}
      onClear={ultraEntry ? startClear : undefined}
      budget={budget}
      budgetCheck={budgetCheck}
      spend={spend}
      swarm={swarm}
      dry={dry}
      onLandDry={() => { setDry(null); link.current?.landDryRun() }}
      landSummary={landOffer?.summary}
      onLandAnswer={(yes) => {
        const token = dry?.token
        setDry(null)
        if (landOffer) { if (!yes) link.current?.landOfferNo(landOffer.token); landOfferToken.current = ""; setLandOffer(null) }
        if (yes && token) link.current?.land(token)
      }}
      tasks={{
        data: { diff: taskDiff, why: taskWhy, result: taskResult, dry, offer: landOffer ? { summary: landOffer.summary } : null },
        io: {
          onDiff: (task, round) => { setTaskDiff(null); link.current?.taskDiff(task, round) },
          onWhy: (task) => { setTaskWhy(null); link.current?.taskWhy(task) },
          onHold: (task) => { setTaskResult(null); link.current?.holdTask(task) },
          onResume: (task) => { setTaskResult(null); link.current?.resumeTask(task) },
          onHoldGoal: () => { setTaskResult(null); link.current?.holdGoal() },
          onResumeGoal: () => { setTaskResult(null); link.current?.resumeGoal() },
          onDropTask: (task) => { setTaskResult(null); link.current?.dropTask(task, "dropped by the user from /tasks") },
          onDropGoal: () => { setTaskResult(null); link.current?.dropGoal("dropped by the user from /tasks") },
          onRetry: (task, note) => { setTaskResult(null); link.current?.retryTask(task, note) },
          onLandDry: () => { setDry(null); link.current?.landDryRun() },
          onLandAnswer: (yes) => {
            const token = dry?.token
            setDry(null)
            if (landOffer) { if (!yes) link.current?.landOfferNo(landOffer.token); landOfferToken.current = ""; setLandOffer(null) }
            if (yes && token) link.current?.land(token)
          },
          onDropRead: () => { setTaskDiff(null); setTaskWhy(null) },
          // A pending offer survives the panel: ask again so the overlay comes back with fresh data.
          onClear: () => { setTaskDiff(null); setTaskWhy(null); setTaskResult(null); setDry(null); if (landOffer) link.current?.landDryRun() },
        },
      }}
      onOpenBudget={() => { setBudgetCheck(null); link.current?.getBudget() }}
      onBudgetDraft={(edits) => { draftFor.current = "budget"; if (edits.length) link.current?.budgetDraft(edits); else setBudgetCheck(null) }}
      onProposeBudget={(edits) => { setNotice(""); link.current?.proposeBudget(edits) }}
      onGoalBudget={(delta) => { setNotice(""); link.current?.goalBudget(delta) }}
      minion={{
        page: minions,
        loaded: minionBrief,
        check: draftCheck,
        saved: minionSaved,
        onList: (offset) => { minionOffset.current = offset; link.current?.listMinions(offset) },
        onGet: (id) => link.current?.getMinion(id),
        onDraft: (draft) => { draftFor.current = "minion"; link.current?.minionDraft(draft) },
        onPropose: (draft) => { setNotice(""); ownMinionProposal.current.ask(); link.current?.proposeMinion(draft) },
        onRemove: (id) => { setNotice(""); link.current?.removeMinion(id) },
        onDrop: () => { setMinionBrief(null); setDraftCheck(null) },
      }}
    />
  )
}

/** Text to put at the composer caret. The id tells two identical inserts apart. */
export type Inserted = { id: number; text: string }
let insertSeq = 0

export type Roster = { table: LaneInfo[]; events: EventInfo[]; nowMs: number; limits?: AdmissionGauge }
export type Panes = { lanes: string; swim: string; shelf: string; map: string } & Partial<Roster>

/** The room, drawn from plain data. The screen above owns the link; this owns the layout. */
export function RoomView({ theme, syntaxStyle, lines, screen = "combine", onScreen = () => {}, panes, counts, phase, draft, onDraft, onSend, models = { choices: [], lanes: [] }, notice = "", flash = "", inserted = null, onInserted = () => {}, onPaste = () => {}, onPasteImage = () => {}, onInterrupt = () => {}, onStop = () => {}, browse = null, item = null, notes, onBrowse = () => {}, onOpenItem = () => {}, onOpenModels = () => {}, onSetModel = () => {}, hello = null, checklist = [], goal = null, gitInit = null, repos = 0, noRepo = false, onAskTarget = () => {}, onGetChecklist = () => {}, ultra = false, proposal = null, onPropose = () => {}, onDecide = () => {}, onClear, budget = null, budgetCheck = null, spend = null, onOpenBudget = () => {}, onBudgetDraft = () => {}, onProposeBudget = () => {}, onGoalBudget = () => {}, minion = null, swarm, dry = null, onLandDry = () => {}, onLandAnswer = () => {}, landSummary = "", tasks, overlay = null, fallback = null }: {
  theme: Theme
  syntaxStyle?: SyntaxStyle
  lines: Line[]
  /** What the room shows: everything, the user's conversation, the team, or both side by side. */
  screen?: Screen
  onScreen?: (screen: Screen) => void
  panes: Panes
  counts: Counts
  phase: string
  draft: string
  onDraft: (text: string) => void
  onSend: (text?: string) => void
  models?: ModelList
  notice?: string
  /** A short message for the composer row (a refused paste). */
  flash?: string
  /** Text the daemon says to put at the caret (a pasted marker). */
  inserted?: Inserted | null
  /** The paste text is in the box: drop it so a remount does not put it in again. */
  onInserted?: () => void
  onPaste?: (text: string) => void
  onPasteImage?: () => void
  /** Esc: stop what the Chief and the specialists are saying. */
  onInterrupt?: () => void
  /** `/stop red`, `/stop all`. */
  onStop?: (who: string) => void
  /** What the shelf, goal and report screens draw, and how they ask for more. */
  browse?: BrowseData | null
  /** The team notes behind `/shelf` in casual and ultracode. A room without them shows the security shelf browser. */
  notes?: { data: NoteRow[] | null; onRefresh: () => void; onDelete: (key: string) => void }
  item?: OpenItem | null
  onBrowse?: () => void
  onOpenItem?: (key: string) => void
  onOpenModels?: () => void
  onSetModel?: (avatar: string, lane: string, model: string) => void
  /** What the hello said about the preset. None (or an older daemon's) draws the security room. */
  hello?: Partial<HelloInfo> | null
  /** The checklist slots the daemon last sent (casual). */
  checklist?: ChecklistSlot[]
  /** The goal overlay while it is open: the daemon's preview, an edit's new draft, and the answer (yes sets it; no declines). */
  goal?: { preview: GoalPreview; onDraft: (branch: string, scope: string[]) => void; onAnswer: (yes: boolean) => void } | null
  /** The git-init question while it is open. */
  gitInit?: { ask: GitInitAsk; onAnswer: (yes: boolean) => void } | null
  /** How many repos the room has (0 = unknown). Only more than one changes the header and the rows. */
  repos?: number
  /** The room has no git repository (the daemon offered `git init`). */
  noRepo?: boolean
  /** `/target`: ask the daemon for the goal overlay. */
  onAskTarget?: () => void
  onGetChecklist?: () => void
  /** An ultra room: a model choice is proposed, then answered yes or no. */
  ultra?: boolean
  proposal?: Proposal | null
  onPropose?: (avatar: string, lane: string, choice: string) => void
  onDecide?: (yes: boolean) => void
  /** `/clear` (an /ultra room only): ask the daemon what a wipe deletes, then confirm. */
  onClear?: () => void
  /** `/budget` (ultra rooms): the panel's data, the dry run of its edits, and the goal's spend with its limits. */
  budget?: BudgetView | null
  budgetCheck?: { ok: boolean; errors: FieldError[] } | null
  spend?: SpendInfo | null
  onOpenBudget?: () => void
  onBudgetDraft?: (edits: BudgetEdit[]) => void
  onProposeBudget?: (edits: BudgetEdit[]) => void
  onGoalBudget?: (delta: number) => void
  /** The swarm of the last status frame (ultracode), and the land dry run while its confirm is open. */
  swarm?: SwarmStatus
  dry?: LandDryRun | null
  onLandDry?: () => void
  onLandAnswer?: (yes: boolean) => void
  /** The chief's summary above the land report, when the chief offered the land. */
  landSummary?: string
  /** `/tasks` (ultracode): what the daemon answered and the calls the dashboard makes. None: the room has no such dashboard. */
  tasks?: { data: TasksData; io: TasksIo }
  /** A confirm the screen opens (`/clear`): drawn full width just above the composer, and it owns the keys until answered. */
  overlay?: { spec: OverlaySpec; onAnswer: (yes: boolean) => void } | null
  /** Lanes that cannot use their model and wait for the user: keep the free model, pick another (the walk), or ask later (Esc). */
  fallback?: { lanes: FallbackLane[]; asking: boolean; onKeep: () => void; onLater: () => void; onDone: (answered: number, skipped: number) => void } | null
  /** The `/minion` panel's data and calls. None: the room has no such panel. */
  minion?: {
    page: MinionsPage | null
    loaded: MinionBrief | null
    check: DraftResult | null
    /** Counts the saves the daemon closed with `saved`: the form closes when it moves. */
    saved?: number
    onList: (offset: number) => void
    onGet: (id: string) => void
    onDraft: (draft: MinionDraft) => void
    onPropose: (draft: MinionDraft) => void
    onRemove: (id: string) => void
    onDrop: () => void
  } | null
}) {
  const baseVocab = useMemo(() => vocabFor(hello), [hello])
  // `/budget` exists in every ultra preset, whatever its layout. A room without an ultra entry never offers it.
  const budgetOn = ultra && Boolean(hello?.commands?.includes("budget"))
  // `/tips` is the terminal's own and works in every /ultra room, whichever preset.
  const vocab = useMemo(() => {
    let rows = baseVocab.roster.commands
    if (budgetOn && !rows.some((c) => c.label === "/budget")) rows = [...rows, BUDGET_ROW]
    if (ultra && !rows.some((c) => c.label === "/tips")) rows = [...rows, TIPS_ROW]
    return rows === baseVocab.roster.commands ? baseVocab : { ...baseVocab, roster: { ...baseVocab.roster, commands: rows } }
  }, [baseVocab, budgetOn, ultra])
  const chat = vocab.layout === "chat"
  const swarmLayout = vocab.layout === "swarm"
  // Both layouts of the code presets have a target slot and a checklist.
  const coded = chat || swarmLayout
  // `coding 1/1 · live 2/3`, while a lane waits or coding is full: the swarm's goal box and the chat's status line show it.
  const limitsText = gaugeLine(panes.limits, panes.table ?? [])
  const renderer = useRenderer()
  const { width, height } = useTerminalDimensions()
  // The mounted transcript scrollboxes, so paging keys reach them while the composer holds focus.
  const scrollers = useRef(new Set<ScrollBoxRenderable>())
  const ownStyle = useMemo(() => syntaxStyle ?? SyntaxStyle.fromStyles(syntaxStyles(theme), renderer.nativeScene), [syntaxStyle, theme, renderer])
  useEffect(() => () => { if (!syntaxStyle) ownStyle.destroy() }, [syntaxStyle, ownStyle])
  // Same upkeep as the coding chat: a shorter mounted window when RSS runs high, and a sweep
  // once the room is quiet. Every mounted message holds native renderables.
  const pressure = usePressureValve("room", () => {}, (run) => run())
  const working = standing(panes.table ?? []).some((item) => item.spinning)
  // The swarm shows the chief's own conversation; the lanes' work is in the agents box and `/lane`.
  // The boxes of the coded layouts read the files the lanes changed from the transcript itself.
  const changes = useMemo(() => coded ? changeRows(lines, swarm) : [], [coded, lines, swarm])
  // The coded layouts have one spinner timer for the whole room, and only while a lane is busy.
  const activity = useMemo(() => activityParts(swarm), [swarm])
  const tick = useSpinner(coded && (working || activity.length > 0))
  useIdleCollect(() => !working, IDLE_COLLECT_MS)
  const [full, setFull] = useState<FullView | null>(null)
  // The walk through the lanes that wait for a model; its lanes are fixed when it starts.
  const [walk, setWalk] = useState<GuidedLane[] | null>(null)
  // A minion proposal the user chose to edit by hand: the form opens with its draft.
  const [prefill, setPrefill] = useState<MinionDraft | null>(null)
  const editProposal = () => {
    if (!proposal || !minion) return
    const draft = proposal.draft as MinionDraft | undefined
    if (!draft) return
    // The card is closed as discarded; the manual form saves through the normal path.
    onDecide(false)
    setPrefill(draft)
    minion.onList(0)
    setFull("minion")
  }
  // Every yes/no outside a panel is one overlay above the composer (spec section 5). A panel (budget, model, minion, tasks) shows its own.
  const saveOpen = Boolean(proposal) && (proposal!.what === "goal_budget" ? full !== "budget" : ultra && full !== "budget" && full !== "model" && full !== "minion")
  const landOpen = Boolean(dry) && swarmLayout && full !== "tasks"
  const fallbackOpen = Boolean(fallback) && fallback!.asking && fallback!.lanes.length > 0 && full === null && !proposal
  const overlayNode: ReactNode = overlay
    ? <ConfirmOverlay theme={theme} spec={overlay.spec} onAnswer={overlay.onAnswer} />
    : goal && swarmLayout ? <GoalOverlay theme={theme} preview={goal.preview} onDraft={goal.onDraft} onAnswer={goal.onAnswer} />
    : gitInit && swarmLayout ? <ConfirmOverlay theme={theme} spec={gitInitSpec(gitInit.ask)} onAnswer={gitInit.onAnswer} />
    : saveOpen ? <SaveOverlay theme={theme} proposal={proposal!} onAnswer={onDecide} onEdit={minion ? editProposal : undefined} />
    : landOpen ? <LandOverlay dry={dry!} theme={theme} onAnswer={onLandAnswer} summary={landSummary} />
    : fallbackOpen ? <ConfirmOverlay theme={theme} tone="warn" guarded spec={fallbackSpec(fallback!.lanes)} onDismiss={fallback!.onLater} onAnswer={(keep) => {
        if (keep) return fallback!.onKeep()
        setWalk(guidedLanes(fallback!.lanes))
        onOpenModels()
        setFull("model")
      }} />
    : null
  const [popup, setPopup] = useState<PopupState>(CLOSED)
  const options = popupView(draft, popup, vocab.roster)
  // A dismissal lasts only until the draft changes, so typing "/" again later opens the list again.
  useEffect(() => { setPopup((now) => settled(now, draft)) }, [draft])
  const lastKey = useRef({ name: "", at: 0 })
  const lastEsc = useRef(0)
  const cleared = useRef("")
  const [escNotice, setEscNotice] = useState(false)
  useEffect(() => { if (draft) cleared.current = "" }, [draft])
  useEffect(() => {
    if (!escNotice) return
    const timer = setTimeout(() => setEscNotice(false), DOUBLE_ESC_MS)
    return () => clearTimeout(timer)
  }, [escNotice])
  // How much of each side was on screen last, to tell what arrived while the other side was shown.
  const seen = useRef({ team: 0, user: 0 })

  useKeyboard((key) => {
    if (key.eventType === "release") return
    // An overlay owns the keys while it is open (the panels have their own).
    if (overlayNode) return
    if (full) {
      if ((full === "status" || full === "checklist" || full === "lane") && (key.name === "escape" || key.name === "q")) setFull(null)
      return
    }
    // With the suggestion popup open the transcript may be hidden; paging it would move the reading position unseen.
    if (!options.open && scrollTranscript(key, scrollers.current, draft)) return
    if (key.name === "escape" && !options.open) {
      // One Esc interrupts. A second one right after clears the composer.
      const now = Date.now()
      const twice = now - lastEsc.current < DOUBLE_ESC_MS
      lastEsc.current = twice ? 0 : now
      if (twice) {
        if (draft) cleared.current = draft
        setEscNotice(false)
        onDraft("")
      } else {
        onInterrupt()
        setEscNotice(draft !== "")
      }
      return
    }
    // Up on an empty box brings back what a double Esc just cleared, once.
    if (key.name === "up" && draft === "" && cleared.current && !options.open) {
      key.preventDefault?.()
      const back = cleared.current
      cleared.current = ""
      onDraft(back)
      return
    }
    if (!options.open) return
    const name = key.name
    if (name !== "up" && name !== "down" && name !== "tab" && name !== "escape") return
    if (typeof key.preventDefault === "function") key.preventDefault()
    // One physical key can arrive twice. The highlight moves a single row.
    const now = Date.now()
    if (name === lastKey.current.name && now - lastKey.current.at < 40) return
    lastKey.current = { name, at: now }
    if (name === "escape") setPopup(dismissed(draft, options))
    else if (name === "tab") {
      const row = options.rows[options.selected]
      if (row) onDraft(completion(row))
    } else setPopup(moved(popup, draft, options, name === "up" ? -1 : 1))
  })

  const [hint, setHint] = useState("")
  const [laneOpen, setLaneOpen] = useState("")
  useEffect(() => {
    if (!hint) return
    const timer = setTimeout(() => setHint(""), 4000)
    return () => clearTimeout(timer)
  }, [hint])
  const run = (text: string) => {
    // Anything sent or run is a new start: an older Esc Esc must not come back on Up.
    cleared.current = ""
    if (ultra && isTipsCommand(text)) {
      setHint(tipsNotice(toggleTips()))
      onDraft("")
      return
    }
    if (text.trim().toLowerCase() === "/clear" && vocab.commands.includes("clear")) {
      if (!onClear) { setHint("this room cannot be cleared from here"); return }
      onClear()
      onDraft("")
      return
    }
    const first = text.trim().split(/\s+/)[0]!.toLowerCase()
    if (coded && (first === "/target" || first === "/checklist") && !vocab.commands.includes(first.slice(1))) {
      setHint("Casual has no target branch.")
      onDraft("")
      return
    }
    const typed = classify(text, vocab.roster)
    if (typed.kind === "stop") {
      onStop(typed.who)
      onDraft("")
      return
    }
    if (typed.kind === "screen") {
      onScreen(typed.mode)
      onDraft("")
      setHint(`screen: ${typed.mode}`)
      return
    }
    if (typed.kind === "args") {
      setHint(`${typed.word} takes no argument`)
      return
    }
    if (typed.kind === "unknown") {
      // A typo is kept in the box to fix, and is not sent as a message.
      setHint(typed.near ? `no command ${typed.word} - did you mean ${typed.near}?` : `no command ${typed.word}`)
      return
    }
    const word = text.trim().toLowerCase()
    const asked = /^\/budget(?:\s+(.*))?$/i.exec(text.trim())
    if (budgetOn && asked) {
      const arg = (asked[1] ?? "").trim()
      if (!arg) {
        onOpenBudget()
        setFull("budget")
      } else {
        const raise = parseRaise(arg)
        if (raise === null) { setHint("/budget opens the limits; /budget +5 raises this goal's limit by $5"); return }
        onGoalBudget(raise)
      }
      onDraft("")
      return
    }
    if (swarmLayout && word === "/land") {
      onLandDry()
      onDraft("")
      return
    }
    if (swarmLayout && word === "/tasks" && tasks) {
      setFull("tasks")
      onDraft("")
      return
    }
    const laneAsk = swarmLayout ? /^\/lane(?:\s+(\S+))?$/i.exec(text.trim()) : null
    if (laneAsk) {
      const wanted = laneAsk[1]
      if (!wanted) { setHint("/lane <name> opens one lane, for example /lane bob"); return }
      const found = findLane(panes.table ?? [], wanted)
      if (!found) { setHint(`no lane ${wanted}`); return }
      setLaneOpen(found)
      setFull("lane")
      onDraft("")
      return
    }
    // Casual has no target: only a preset that lists the command runs it.
    if (coded && word === "/target" && vocab.commands.includes("target")) {
      onAskTarget()
      onDraft("")
      return
    }
    const command = FULL_COMMANDS[word] ?? (coded && word === "/checklist" && vocab.commands.includes("checklist") ? "checklist" : undefined)
    if (command) {
      if (command === "checklist" || (coded && command === "status")) onGetChecklist()
      if (command === "model") onOpenModels()
      if (command === "minion") {
        if (!minion) { setHint("this room has no /minion panel"); return }
        minion.onList(0)
      }
      setFull(command)
      onDraft("")
      return
    }
    onSend(text)
  }

  const submit = () => {
    const row = options.open ? options.rows[options.selected] : undefined
    if (row) {
      const pick = chosen(row)
      if ("insert" in pick) onDraft(pick.insert)
      else run(pick.run)
      return
    }
    run(draft)
  }

  // Spend is always visible in an ultra room, with or without a limit (§3.11).
  const headSpend = ultra ? spendLabel(spend) : ""
  const banner = ultra ? spend?.banner ?? null : null
  const spendInk = banner?.tone === "hard" ? theme.error : banner?.tone === "soft" ? theme.warn : theme.dim
  const withChatLine = (status: { text: string; color: string }) => ({ text: chatLine(status.text, headSpend, chat ? limitsText : ""), color: banner && headSpend ? spendInk : status.color })
  const chip = fallbackChip(fallback?.lanes ?? [])
  const withChip = (status: { text: string; color: string }) => chip ? { text: [status.text, chip].filter(Boolean).join(" · "), color: theme.warn } : status
  const withSpend = (status: { text: string; color: string }) => headSpend ? { text: [status.text, headSpend].filter(Boolean).join(" · "), color: banner ? spendInk : status.color } : status
  const view = full
  if (view === "budget") {
    return <BudgetPanel theme={theme} view={budget} check={budgetCheck} proposal={proposal} onDraft={onBudgetDraft} onSave={onProposeBudget} onDecide={onDecide} onBack={() => setFull(null)} />
  }
  if (view === "model") {
    return <ModelPicker theme={theme} choices={models.choices} lanes={models.lanes} notice={notice} onSet={onSetModel} onBack={() => { if (walk) fallback?.onLater(); setWalk(null); setFull(null) }} ultra={ultra} proposal={proposal} onPropose={onPropose} onDecide={onDecide} guided={walk ? { lanes: walk, onDone: (answered, skipped) => { setWalk(null); setFull(null); fallback?.onDone(answered, skipped) } } : undefined} />
  }
  if (view === "minion" && minion) {
    return (
      <MinionPanel
        theme={theme} preset={vocab.preset} prefill={prefill} onPrefilled={() => setPrefill(null)} page={minion.page} loaded={minion.loaded} check={minion.check} saved={minion.saved ?? 0} choices={models.choices}
        notice={notice} proposal={proposal} onList={minion.onList} onGet={minion.onGet} onDraft={minion.onDraft}
        onPropose={minion.onPropose} onRemove={minion.onRemove} onDecide={onDecide} onDrop={minion.onDrop}
        onModel={() => { onOpenModels(); setFull("model") }} onBack={() => { minion.onDrop(); setFull(null) }}
      />
    )
  }
  // A confirm while a full page is open: the page stays, and the confirm sits under it at the bottom, where no composer is.
  const over = (page: ReactNode): ReactNode => overlayNode ? (
    <box flexDirection="column" flexGrow={1} backgroundColor={theme.bg}>
      <box flexDirection="column" flexGrow={1} flexShrink={1} overflow="hidden"><InertContext.Provider value={true}>{page}</InertContext.Provider></box>
      <box flexDirection="column" flexShrink={0}>{overlayNode}</box>
    </box>
  ) : page
  if (view === "shelf" || view === "trajectory" || view === "report") {
    // One shelf browser for every preset. An ultra room also reads the team's notes, to search their words and to delete one under kb/.
    const team = ultra && coded && notes
    return over(<BrowseScreen
      view={view} theme={theme} syntaxStyle={ownStyle} data={browse} item={item} onOpenItem={onOpenItem}
      head={ultra ? `ultra · ${vocab.preset}` : undefined}
      notes={team ? notes.data : null}
      onDelete={team ? notes.onDelete : undefined}
      onRefresh={() => { onBrowse(); if (team) notes.onRefresh() }}
      onBack={() => setFull(null)}
    />)
  }
  if (view === "tasks" && swarmLayout && tasks) {
    return over(<TasksView theme={theme} swarm={swarm} spend={spend} lanes={panes.table ?? []} lineup={hello?.lineup} target={goalBranch(checklist)} data={tasks.data} io={tasks.io} onBack={() => setFull(null)} />)
  }
  if (view === "lane" && swarmLayout) {
    const tile = laneCard(panes.table ?? [], hello?.lineup, swarm, laneOpen, true)
    return over(<LaneView tile={tile} theme={theme} onBack={() => setFull(null)} transcript={<Transcript lines={lines.filter((l) => l.author === laneOpen)} theme={theme} syntaxStyle={ownStyle} reduced={pressure.reduced} empty={["Nothing from this lane yet."]} scrollers={scrollers.current} ink={vocab.ink} />} />)
  }
  if (view === "checklist") {
    return over(<ChecklistCard slots={checklist} preset={vocab.preset} theme={theme} repos={repos} noRepo={noRepo} onTarget={() => { setFull(null); onAskTarget() }} onBack={() => setFull(null)} />)
  }
  if (view && view !== "minion" && view !== "lane" && view !== "tasks") {
    const lines = ultra ? spendRows(spend) : []
    const top = coded || lines.length ? (
      <box flexDirection="column" flexShrink={0}>
        {coded && checklist.length > 0 ? <ChecklistRows slots={checklist} theme={theme} repos={repos} noRepo={noRepo} /> : null}
        {lines.map((line, i) => <text key={i} fg={i === 0 ? theme.fg : theme.dim} wrapMode="none">{line}</text>)}
      </box>
    ) : undefined
    return over(<FullScreenView view={view} theme={theme} panes={panes} counts={counts} phase={phase} head={vocab.head} ink={vocab.ink} top={top} onBack={() => setFull(null)} />)
  }

  const ready = phase === "connected"
  // With the suggestion list open the composer takes most of a short screen; a transcript
  // squeezed into one or two rows would paint messages over each other, so it waits.
  // The popup sizes itself to its matches (SuggestPopup): reserve the same rows, not a fixed window.
  const popupHeight = options.open && !overlayNode ? paletteWindowRows(height, options.rows.length) + 2 : 0
  const draftRows = Math.min(Math.max(1, Math.floor(height / 2) - 2), Math.max(1, draft.split("\n").length))
  const composerRows = 1 + 1 + popupHeight + draftRows + 2 + 2
  const roomy = !(options.open && !overlayNode) || height - composerRows >= MIN_TRANSCRIPT_ROWS
  // Hidden, not unmounted: the scroll position and every mounted card survive the popup opening.
  const body = (
    <box flexDirection="column" flexGrow={1} flexBasis={0} minHeight={0} overflow="hidden">
      <box flexDirection="column" flexGrow={1} flexBasis={0} minHeight={0} visible={roomy} overflow="hidden">
        {swarmLayout ? (
          <SwarmBody
            theme={theme}
            table={panes.table ?? []}
            swarm={swarm}
            spend={spend}
            changes={changes}
            lineup={hello?.lineup}
            tick={tick}
            strip={targetStrip(checklist, repos, noRepo)}
            banner={banner}
            limits={limitsText}
            transcript={<RoomBody screen={screen} lines={lines} theme={theme} syntaxStyle={ownStyle} reduced={pressure.reduced} scrollers={scrollers.current} empty={vocab.empty} ink={vocab.ink} columns={(w) => w - swarmWidths(w).agents - swarmWidths(w).goal} />}
          />
        ) : chat ? (
          <ChatBody
            theme={theme}
            table={panes.table ?? []}
            lineup={hello?.lineup}
            spend={spend}
            changes={changes}
            tick={tick}
            strip={targetStrip(checklist, repos, noRepo)}
            banner={banner}
            transcript={<RoomBody screen={screen} lines={lines} theme={theme} syntaxStyle={ownStyle} reduced={pressure.reduced} scrollers={scrollers.current} empty={vocab.empty} ink={vocab.ink} columns={(w) => casualWidths(w).chat} />}
          />
        ) : (
          <RoomBody screen={screen} lines={lines} theme={theme} syntaxStyle={ownStyle} reduced={pressure.reduced} scrollers={scrollers.current} />
        )}
      </box>
    </box>
  )
  // The side the user is not watching: how much new there is, so a quiet-looking room is not mistaken for an idle one.
  const team = teamCount(lines)
  const yours = userCount(lines)
  if (screen !== "user") seen.current.team = team
  if (screen !== "team") seen.current.user = yours
  const hidden = screen === "user" ? Math.max(0, team - seen.current.team) : screen === "team" ? Math.max(0, yours - seen.current.user) : 0
  const mark = hidden > 0 ? ` · ${screen === "user" ? "team" : "you"} +${hidden}` : ""
  return (
    <box flexDirection="column" flexGrow={1} backgroundColor={theme.bg}>
      <RoomLive.Provider value={working}>{body}</RoomLive.Provider>
      {overlayNode}
      <RoomComposer
        theme={theme}
        draft={draft}
        onDraft={onDraft}
        onSubmit={submit}
        focused={!overlayNode}
        ready={ready}
        inserted={inserted}
        onInserted={onInserted}
        onPaste={onPaste}
        onPasteImage={onPasteImage}
        head={vocab.head}
        title={vocab.title}
        tips={vocab.tips}
        forceTips={!ultra}
        footer={
          <box flexDirection="row">
            <box flexGrow={1} flexShrink={1} minWidth={0} overflow="hidden">{coded ? <RunLine on={working || activity.length > 0} label={activity.length ? activity.join(" · ") : "running"} tick={tick} theme={theme} /> : <Standings rows={panes.table ?? []} theme={theme} room={width - 4 - 2 - RAM_COLS - 1} />}</box>
            <box width={1} flexShrink={0} />
            <Ram tone={ramTone(pressure)} theme={theme} />
          </box>
        }
        hint={hint ? { text: hint, color: theme.warn } : flash ? { text: flash, color: theme.warn } : banner && !coded ? { text: banner.text, color: spendInk } : null}
        status={escNotice ? { text: "Esc again clears the draft", color: theme.warn } : ready ? (coded ? withChip(withChatLine(chatStatus(checklist, theme))) : withChip(withSpend({ text: `${tally(counts, width - 4 >= 70)}${mark}`, color: theme.success }))) : { text: phase, color: phase === "the room closed" ? theme.warn : theme.dim }}
        popupOpen={options.open && !overlayNode}
        popup={options.open && !overlayNode ? (
          <SuggestPopup
            rows={options.rows.map((row) => ({ label: row.label, detail: row.detail }))}
            selected={options.selected}
            title={options.title}
            theme={theme}
            onPress={(index) => setPopup({ draft, at: index, dismissed: false })}
          />
        ) : undefined}
        placeholder={vocab.placeholder}
      />
    </box>
  )
}

const SPIN = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"]

/**
 * The coded layouts' activity line under the composer: the room's spinner tick and "running" while any
 * lane runs. It shares the footer row, so the row is there idle or busy and the layout does not move.
 */
function RunLine({ on, label = "running", tick, theme }: { on: boolean; label?: string; tick: number; theme: Theme }) {
  if (!on) return null
  return (
    <text wrapMode="none">
      <span fg={theme.accent}>{`${SPIN[tick % SPIN.length]} `}</span>
      <span fg={theme.fg}>{label}</span>
    </text>
  )
}

/**
 * Who is on the team, under the composer: each minion's short tag and a mark for its state, with no
 * words. A minion that is thinking shows the braille spinner in sky blue, a ready one a quiet circle,
 * and the rest keep their own shapes and colours (■ stopped, ‖ paused, ✕ failed).
 */
function Standings({ rows, theme, room = Infinity }: { rows: LaneInfo[]; theme: Theme; room?: number }) {
  const items = standing(rows)
  const busy = items.some((item) => item.spinning)
  const [tick, setTick] = useState(0)
  useEffect(() => {
    if (!busy) return
    const timer = setInterval(() => setTick((n) => n + 1), 80)
    return () => clearInterval(timer)
  }, [busy])
  if (!items.length) return <text fg={theme.dim} wrapMode="none">starting the room…</text>
  const ink = { success: theme.success, info: theme.info, warn: theme.warn, error: theme.error, dim: theme.dim }
  const shown = items.slice(0, standingsFit(items.map((item) => [...item.alias].length + 2), room))
  const more = items.length - shown.length
  return (
    <text wrapMode="none" fg={theme.dim}>
      {shown.map((item, i) => (
        <span key={item.name}>
          {i ? "   " : ""}
          <span fg={item.state === "ready" ? theme.dim : theme.fg}>{`${item.alias} `}</span>
          <span fg={ink[item.tone]}>{item.spinning ? SPIN[tick % SPIN.length] : item.glyph}</span>
        </span>
      ))}
      {more > 0 ? <span fg={theme.dim}>{`   +${more}`}</span> : null}
    </text>
  )
}

/** Columns the RAM readout reserves: `RAM[1234mb]`. */
const RAM_COLS = 11
/** Rows the transcript needs before it is worth drawing next to an open suggestion list. */
const MIN_TRANSCRIPT_ROWS = 3

/** How many minions fit in `room` columns; when some are left out, `   +N` takes the end. */
export function standingsFit(widths: number[], room: number): number {
  const total = (count: number) => widths.slice(0, count).reduce((sum, w) => sum + w, 0) + Math.max(0, count - 1) * 3
  if (total(widths.length) <= room) return widths.length
  let count = widths.length - 1
  while (count > 0 && total(count) + 3 + 2 + String(widths.length - count).length > room) count--
  return count
}

export type FullView = "status" | "shelf" | "trajectory" | "report" | "model" | "checklist" | "budget" | "minion" | "lane" | "tasks"
/** The `/budget` suggestion for a layout whose manifest vocabulary does not carry it (the security layout in an ultra room). */
const TIPS_ROW = { label: "/tips", detail: "show or hide the tips line (saved for every chat)", insert: "/tips" }
const BUDGET_ROW = { label: "/budget", detail: "spend limits per lane and for all of /ultra; /budget +5 raises this goal's", insert: "/budget" }
const FULL_COMMANDS: Record<string, FullView> = { "/status": "status", "/shelf": "shelf", "/trajectory": "trajectory", "/report": "report", "/model": "model", "/minion": "minion" }

const PANELS = ["Lanes", "Goals and gates", "Activity"] as const
/** Below this many rows the three panels become tabs. */
const TAB_BELOW = 24

function FullScreenView({ view, theme, panes, counts, phase, onBack, head = "secure room", ink, top }: { view: "status"; theme: Theme; panes: Panes; counts: Counts; phase: string; onBack: () => void; head?: string; ink?: Record<string, string>; top?: ReactNode }) {
  const { width, height } = useTerminalDimensions()
  const [focus, setFocus] = useState(0)
  const laneBox = useRef<ScrollBoxRenderable | null>(null)
  const goalBox = useRef<ScrollBoxRenderable | null>(null)
  const eventBox = useRef<ScrollBoxRenderable | null>(null)
  const tabs = height < TAB_BELOW
  usePageKeys((key) => {
    if (key.eventType === "release") return
    if (key.name === "tab") {
      if (typeof key.preventDefault === "function") key.preventDefault()
      setFocus((current) => (current + (key.shift ? PANELS.length - 1 : 1)) % PANELS.length)
      return
    }
    const box = [laneBox, goalBox, eventBox][focus]?.current
    if (!box) return
    const page = Math.max(1, box.viewport.height - 1)
    if (key.name === "pageup") box.scrollBy(-page)
    else if (key.name === "pagedown") box.scrollBy(page)
    else if (key.name === "space") box.scrollBy(key.shift ? -page : page)
    else if (key.name === "home") box.scrollTo(0)
    else if (key.name === "end") box.scrollTo(box.scrollHeight)
    else if (key.name === "up") box.scrollBy(-1)
    else if (key.name === "down") box.scrollBy(1)
  })
  const header = (
    <box flexDirection="row" justifyContent="space-between" flexShrink={0}>
      <text flexShrink={0}>
        <span fg={theme.fg}>Koma</span>
        <span fg={theme.dim}> | </span>
        <span fg={theme.accent}>{`${head} · ${view}`}</span>
      </text>
      <Action label="Back (esc)" theme={theme} plain onPress={onBack} />
    </box>
  )
  const table = panes.table ?? []
  const events = panes.events ?? []
  const nowMs = panes.nowMs ?? 0
  // The app root pads 4 columns; the panel takes its border (2) and one column of padding.
  // Border (2), panel padding (2), the table indent (1) and the scrollbar column, so the age column survives when the rows overflow.
  const inner = Math.max(40, width - 4 - 6)
  // Header, the gap under it, the hint row and the top padding are not the panels'.
  const avail = Math.max(3, height - 4 - (tabs ? 1 : 0))
  const lanesRows = Math.max(2, Math.min(table.length + 1, Math.floor(avail / 2) - 2))
  const lanes = (capped: boolean) => (
    <Panel key="lanes" title="Lanes" hot={focus === 0} theme={theme} maxLines={capped ? lanesRows : undefined} status={table.length ? busySummary(table) : phase === "connected" ? undefined : phase}>
      {table.length === 0 ? <text fg={theme.dim} paddingLeft={1}>No lane has reported yet.</text> : (
        <box flexDirection="column" paddingLeft={1} flexGrow={1} minHeight={0}>
          <text fg={theme.dim} wrapMode="none">{laneHeader(inner)}</text>
          <scrollbox ref={laneBox} flexGrow={1} flexBasis={0} minHeight={0} scrollY focusable={false} scrollbarOptions={scrollbars(theme)}>
            {table.map((row) => <LaneRowView key={`${row.avatar}-${row.lane}`} row={row} nowMs={nowMs} width={inner} theme={theme} ink={ink} />)}
          </scrollbox>
        </box>
      )}
    </Panel>
  )
  const goals = (
    <Panel key="goals" title="Goals and gates" hot={focus === 1} theme={theme} status={tally(counts, width - 4 >= 70)}>
      <scrollbox ref={goalBox} flexGrow={1} flexBasis={0} minHeight={0} scrollY focusable={false} scrollbarOptions={scrollbars(theme)}>
        {panes.map.trim()
          ? panes.map.split("\n").map((row, i) => <text key={i} fg={theme.fg} wrapMode="none" paddingLeft={1}>{row || " "}</text>)
          : <text fg={theme.dim} paddingLeft={1}>No goals yet. The Chief sets them when it hands work out.</text>}
      </scrollbox>
    </Panel>
  )
  const activity = (
    <Panel key="activity" title="Activity" hot={focus === 2} theme={theme}>
      <scrollbox ref={eventBox} flexGrow={1} flexBasis={0} minHeight={0} scrollY focusable={false} scrollbarOptions={scrollbars(theme)}>
        {events.length === 0
          ? <text fg={theme.dim} paddingLeft={1}>Nothing has happened yet.</text>
          : events.map((event, i) => {
              const cells = eventCells(event, nowMs)
              return (
                <text key={i} wrapMode="none" paddingLeft={1}>
                  <span fg={theme.dim}>{`${cells.age}  `}</span>
                  <span fg={inkFor(event.avatar, theme, ink)}>{cells.avatar}</span>
                  <span fg={theme.fg}>{` ${cells.marker} ${cells.label}`}</span>
                </text>
              )
            })}
      </scrollbox>
    </Panel>
  )
  return (
    <box flexDirection="column" flexGrow={1} backgroundColor={theme.bg} paddingTop={1}>
      {header}
      {top ? <box flexDirection="column" flexShrink={0} paddingTop={1} paddingLeft={1}>{top}</box> : null}
      <box flexDirection="column" flexGrow={1} flexBasis={0} minHeight={0} paddingTop={1}>
        {tabs ? (
          <box flexDirection="row" height={1} flexShrink={0} gap={2}>
            {PANELS.map((name, i) => (
              <text key={name} fg={i === focus ? theme.accent : theme.dim} wrapMode="none" onMouseDown={() => setFocus(i)}>{i === focus ? `[${name}]` : ` ${name} `}</text>
            ))}
          </box>
        ) : null}
        {tabs ? [lanes(false), goals, activity][focus] : <>{lanes(true)}{goals}{activity}</>}
      </box>
      <text fg={theme.dim} wrapMode="none" height={1} flexShrink={0}>{clip("tab panel · ↑↓ space pgup/pgdn scroll · esc back", Math.max(1, width - 4))}</text>
    </box>
  )
}

function LaneRowView({ row, nowMs, width, theme, ink }: { row: LaneInfo; nowMs: number; width: number; theme: Theme; ink?: Record<string, string> }) {
  const cells = laneCells(row, nowMs, width)
  const tone = theme[phaseMark(row.phase).tone]
  const idle = row.phase === "idle"
  return (
    <text wrapMode="none">
      <span fg={tone}>{`${cells.glyph} `}</span>
      <span fg={inkFor(row.avatar, theme, ink)}>{cells.name}</span>
      <span fg={theme.dim}>{` ${cells.lane} `}</span>
      <span fg={tone}>{cells.phase}</span>
      <span fg={idle ? theme.dim : theme.fg}>{` ${cells.task} `}</span>
      <span fg={theme.dim}>{cells.steps}</span>
      {cells.tool ? <span fg={theme.dim}>{` ${cells.tool}`}</span> : null}
      <span fg={theme.dim}>{` ${cells.age}`}</span>
    </text>
  )
}

function Ram({ tone, theme }: { tone: "dim" | "warn" | "error"; theme: Theme }) {
  const [rss, setRss] = useState(() => memoryFootprint())
  useEffect(() => {
    const timer = setInterval(() => setRss(memoryFootprint()), 1000)
    return () => clearInterval(timer)
  }, [])
  const ink = tone === "error" ? theme.error : tone === "warn" ? theme.warn : theme.dim
  return <text fg={ink} wrapMode="none">{`RAM[${Math.round(rss / (1024 * 1024))}mb]`}</text>
}

/** True while any lane is running; a tool call without a result only spins then. */
const RoomLive = createContext(false)

// A message is replaced, not edited, so an unchanged one keeps its identity and is not drawn again.
const EMPTY = "Message the Chief to start. The Chief hands work to the specialists."

/** One scrolling transcript. A message is a card; the newest are mounted and the rest wait above. */
function Transcript({ lines, theme, syntaxStyle, reduced, empty, scrollers, ink }: { lines: Line[]; theme: Theme; syntaxStyle: SyntaxStyle; reduced: boolean; empty: string[]; scrollers?: Set<ScrollBoxRenderable>; ink?: Record<string, string> }) {
  const shown = mountedFrom(lines, reduced)
  const box = useRef<ScrollBoxRenderable | null>(null)
  useEffect(() => {
    const mine = box.current
    if (!scrollers || !mine) return
    scrollers.add(mine)
    return () => { scrollers.delete(mine) }
  }, [scrollers])
  return (
    <scrollbox ref={box} flexGrow={1} flexBasis={0} minHeight={0} minWidth={0} scrollY stickyScroll stickyStart="bottom" focusable={false} scrollbarOptions={scrollbars(theme)}>
      {lines.length === 0 ? (
        <box flexDirection="column" paddingTop={1}>
          {empty.map((text) => <text key={text} fg={theme.dim}>{text}</text>)}
        </box>
      ) : (
        <box flexDirection="column" gap={1} paddingTop={1}>
          {shown > 0 ? <text fg={theme.dim}>{`${shown} earlier message${shown === 1 ? "" : "s"} not shown`}</text> : null}
          {lines.slice(shown).map((line) => <Message key={line.id} line={line} theme={theme} syntaxStyle={syntaxStyle} ink={ink} />)}
        </box>
      )}
    </scrollbox>
  )
}

/**
 * What the room shows above the composer. `combine` is everything. `user` is the user's own
 * conversation, `team` is the team at work, and `split` shows both: side by side when the
 * terminal is wider than 80 columns, stacked when it is not, and one view when it is too short.
 */
function RoomBody({ screen, lines, theme, syntaxStyle, reduced, scrollers, empty, columns, ink }: { screen: Screen; lines: Line[]; theme: Theme; syntaxStyle: SyntaxStyle; reduced: boolean; scrollers: Set<ScrollBoxRenderable>; empty?: string[]; columns?: (width: number) => number; ink?: Record<string, string> }) {
  const terminal = useTerminalDimensions()
  const width = columns ? columns(terminal.width) : terminal.width
  const height = terminal.height
  const mine = useMemo(() => forSide(lines, "user"), [lines])
  const theirs = useMemo(() => forSide(lines, "team"), [lines])
  const start = empty ?? [EMPTY, "@red talks to a specialist directly. /status, /shelf, /trajectory and /model open full screen. /screen picks what this view shows."]
  const quiet = lines.length === 0 ? start : ["Nothing from you or the Chief yet."]
  if (screen === "user") return <Transcript lines={mine} theme={theme} syntaxStyle={syntaxStyle} reduced={reduced} scrollers={scrollers} empty={quiet} ink={ink} />
  if (screen === "team") return <Transcript lines={theirs} theme={theme} syntaxStyle={syntaxStyle} reduced={reduced} scrollers={scrollers} empty={["The team has not started yet. Their dispatches, steps and results appear here."]} ink={ink} />
  const layout = screen === "split" ? splitLayout(width, height) : { kind: "single" as const }
  if (layout.kind === "single") return <Transcript lines={lines} theme={theme} syntaxStyle={syntaxStyle} reduced={reduced} scrollers={scrollers} empty={start} ink={ink} />
  const pane = (title: string, own: Line[], text: string[]) => (
    <box flexGrow={1} flexBasis={0} minWidth={0} minHeight={0} border borderStyle="single" borderColor={theme.dim} title={title} titleColor={theme.dim} paddingLeft={1} paddingRight={1}>
      <Transcript lines={own} theme={theme} syntaxStyle={syntaxStyle} reduced={reduced} scrollers={scrollers} empty={text} ink={ink} />
    </box>
  )
  return (
    <box flexDirection={layout.kind === "side" ? "row" : "column"} flexGrow={1} flexBasis={0} minHeight={0} minWidth={0}>
      {pane(" you ", mine, quiet)}
      {pane(" team ", theirs, ["The team has not started yet."])}
    </box>
  )
}

const Message = memo(function Message({ line, theme, syntaxStyle, ink }: { line: Line; theme: Theme; syntaxStyle: SyntaxStyle; ink?: Record<string, string> }) {
  if (line.author === "you") {
    const first = line.items[0]
    return (
      <box flexDirection="row" backgroundColor={theme.panel}>
        <box width={1} backgroundColor={theme.accent} />
        <box flexGrow={1} minWidth={0} paddingLeft={1} paddingRight={1} paddingTop={1} paddingBottom={1} backgroundColor={theme.panel}>
          <text fg={theme.fg} wrapMode="word">{first?.kind === "text" ? first.text : ""}</text>
        </box>
      </box>
    )
  }
  // The room's own progress notes (`Alice started t2`): one dim line, no card.
  if (line.author === "room") {
    const first = line.items[0]
    return <text fg={theme.dim} wrapMode="word">{first?.kind === "text" ? first.text : ""}</text>
  }
  if (!line.items.some(drawn)) return null
  const label = line.lane === "work" ? `${line.author} · working` : line.author
  return (
    <AssistantCard theme={theme}>
      <text fg={inkFor(line.author, theme, ink)}>{label}</text>
      {line.items.map((item, index) => drawn(item) ? <Piece key={index} item={item} theme={theme} syntaxStyle={syntaxStyle} /> : null)}
    </AssistantCard>
  )
})

/** A reasoning or text item with nothing but whitespace draws nothing, so no empty card is left open. */
function drawn(item: Item): boolean {
  return item.kind === "tool" || item.text.trim() !== ""
}

function Piece({ item, theme, syntaxStyle }: { item: Item; theme: Theme; syntaxStyle: SyntaxStyle }) {
  const live = useContext(RoomLive)
  if (item.kind === "reasoning") return <Reasoning text={item.text} theme={theme} syntaxStyle={syntaxStyle} defaultOpen={Boolean(item.streaming)} streaming={item.streaming} />
  if (item.kind === "tool") {
    const call = { id: item.id, type: "function", function: { name: item.name, arguments: item.args } }
    const result = item.result ? { role: "tool", content: item.result.text, tool_call_id: item.id } : undefined
    return <ToolCard call={call} result={result} theme={theme} syntaxStyle={syntaxStyle} digest={toolDigest(item.name, item.args)} failed={item.result?.ok === false} live={live} />
  }
  return <MarkdownBody content={item.streaming ? item.text : prettyText(item.text)} syntaxStyle={syntaxStyle} fg={theme.fg} bg={theme.bg} streaming={item.streaming} />
}

/**
 * Keyboard paging for the transcripts. PgUp/PgDn move a page less one row, Ctrl+Home and Ctrl+End
 * jump to the ends, and End on an empty draft returns to the newest message and follows it again.
 */
function scrollTranscript(key: { name: string; ctrl?: boolean; preventDefault?: () => void }, boxes: Set<ScrollBoxRenderable>, draft: string): boolean {
  const toEnd = (key.name === "end" && (key.ctrl || draft === ""))
  const toStart = key.name === "home" && key.ctrl
  if (key.name !== "pageup" && key.name !== "pagedown" && !toEnd && !toStart) return false
  if (typeof key.preventDefault === "function") key.preventDefault()
  for (const box of boxes) {
    const page = Math.max(1, box.viewport.height - 1)
    if (key.name === "pageup") box.scrollBy(-page)
    else if (key.name === "pagedown") box.scrollBy(page)
    else if (toStart) box.scrollTo(0)
    else { box.scrollTo(box.scrollHeight); box.stickyScroll = true }
  }
  return true
}

/** Counts of the shelf by gate state; the narrow form keeps what decides the next step. */
export function tally(counts: Counts, full: boolean): string {
  const core = `${counts.open} open · ${counts.verified} verified`
  return full ? `${core} · ${counts.returned} returned · ${counts.reports} reports` : core
}

/** The Chief is the accent; specialists take the status colors so lanes read apart at a glance. */
export function authorInk(author: string, theme: Theme): string {
  const name = author.toLowerCase()
  if (name.startsWith("chief")) return theme.accent
  if (name.startsWith("red")) return theme.error
  if (name.startsWith("review")) return theme.info
  if (name.startsWith("report")) return theme.warn
  return theme.success
}

/** An author's color: the roster's ink when the hello named one, else the security room's rule. */
export function inkFor(author: string, theme: Theme, ink?: Record<string, string>): string {
  const named = ink?.[author] ?? ink?.[author.toLowerCase()]
  if (named && named in theme) return theme[named as keyof Theme] as string
  return authorInk(author, theme)
}

/** The right of the Koma row in the chat layout: the goal, dim while there is none. */
function chatStatus(slots: ChecklistSlot[], theme: Theme): { text: string; color: string } {
  const head = headerTarget(slots)
  return head ? { text: head.text, color: head.tone === "dim" ? theme.dim : theme.success } : { text: "", color: theme.dim }
}

/** The line under the picker once a proposal is over. A refusal arrives as its own notice frame. */
export function closedNotice(outcome: string): string {
  return outcome === "saved" ? "Saved for every project." : outcome === "discarded" ? "Not saved." : ""
}

function applyFrame(
  frame: RoomFrame,
  setLines: (update: (current: Line[]) => Line[]) => void,
  setLanes: (text: string) => void,
  setSwim: (text: string) => void,
  setShelf: (text: string) => void,
  setMap: (text: string) => void,
  setPhase: (text: string) => void,
  setCounts: (counts: Counts) => void,
  setModels: (models: ModelList) => void,
  setNotice: (text: string) => void,
  setRoster: (roster: Roster) => void,
  setFlash: (text: string) => void,
  setInserted: (inserted: Inserted) => void,
  setBrowse: (data: BrowseData) => void,
  setItem: (item: OpenItem) => void,
  setNotes: (notes: NoteRow[]) => void,
  setFallback: (lanes: FallbackLane[]) => void,
): void {
  switch (frame.type) {
    case "hello":
      setPhase(frame.kind === "ultra" ? "connected" : `daemon kind is ${frame.kind}`)
      break
    case "chief":
    case "lane":
    case "visible":
    case "part":
      setLines((current) => capLines(reduceLines(current, frame)))
      break
    case "status":
      setLanes(frame.digest)
      setSwim(frame.timeline)
      setShelf(frame.shelf)
      setMap(frame.trajectory)
      setRoster({ table: frame.lanes, events: frame.events, nowMs: frame.now_ms, ...(frame.limits ? { limits: frame.limits } : {}) })
      setCounts({ open: frame.open, verified: frame.verified, returned: frame.returned, reports: frame.reports })
      break
    case "models":
      setModels({ choices: frame.choices, lanes: frame.lanes })
      break
    case "fallback":
      setFallback(frame.lanes)
      break
    case "notice":
      setNotice(frame.text)
      setFlash(frame.text)
      break
    case "browse":
      setBrowse({ shelf: frame.shelf, goals: frame.goals, reports: frame.reports })
      break
    case "notes":
      setNotes(frame.notes)
      break
    case "item":
      setItem({ key: frame.key, revision: frame.revision, updated: frame.updated, content: frame.content })
      break
    case "pasted":
      setInserted({ id: ++insertSeq, text: frame.insert })
      break
    case "closed":
      setPhase("the room closed")
      break
  }
}

/** A splash with its own text: the wipe. */
function Splash({ theme, lines }: { theme: Theme; lines: string[] }) {
  return (
    <box flexDirection="column" flexGrow={1} backgroundColor={theme.bg} paddingTop={1} paddingLeft={2} gap={1}>
      {lines.map((line, at) => <text key={at} fg={at === 0 ? theme.accent : theme.dim} wrapMode="word">{line}</text>)}
    </box>
  )
}
