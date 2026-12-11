import { useEffect, useRef, useState } from "react"
import { useKeyboard, useTerminalDimensions } from "@opentui/react"
import type { Theme } from "./theme.ts"
import { Choice } from "./chat.tsx"
import { Panel } from "./modes/bits.tsx"
import { paletteWindow } from "./palette.ts"
import { disabledNote, filterModels, minions, usable } from "./room-model.ts"
import { SaveOverlay } from "./room-save.tsx"
import { PanelOverlay } from "./room-overlay.tsx"
import type { LaneRow, ModelChoice, Proposal } from "./room-link.ts"
import { guidedTitle, type GuidedLane } from "./room-fallback.ts"

const SKIP = "__skip__"

type Step = "minion" | "lane" | "model"
type Row = { key: string; label: string; detail: string; off?: boolean }

/** Pick a minion, then one of its lanes, then a model registered in the coding agent. */
export function ModelPicker({ theme, choices, lanes, notice, onSet, onBack, ultra = false, proposal = null, onPropose = () => {}, onDecide = () => {}, guided }: {
  theme: Theme
  choices: ModelChoice[]
  lanes: LaneRow[]
  notice: string
  onSet: (avatar: string, lane: string, model: string) => void
  onBack: () => void
  /** An ultra room: a choice becomes a proposal the user answers yes or no, instead of applying at once. */
  ultra?: boolean
  proposal?: Proposal | null
  onPropose?: (avatar: string, lane: string, choice: string) => void
  onDecide?: (yes: boolean) => void
  /**
   * Walk lane by lane through the lanes that cannot use their model: only models that can be used are
   * listed (never Plan or Credit), plus "skip for now", which leaves the lane held. Esc leaves the walk
   * with the rest untouched. `onDone` gets how many lanes were answered and how many skipped.
   */
  guided?: { lanes: GuidedLane[]; onDone: (answered: number, skipped: number) => void }
}) {
  const { height, width } = useTerminalDimensions()
  const team = minions(lanes)
  const [step, setStep] = useState<Step>(guided ? "model" : "minion")
  const [at, setAt] = useState(0)
  const [walk, setWalk] = useState(0)
  const [answered, setAnswered] = useState(0)
  const [skipped, setSkipped] = useState(0)
  const [waiting, setWaiting] = useState(false)
  const seen = useRef<Proposal | null>(null)
  // Whether the save was agreed to; a declined card ends the lane's turn but leaves the lane held.
  const agreed = useRef(false)
  const [pickedWho, setWho] = useState("")
  const [pickedLane, setLane] = useState("")
  const walking = guided?.lanes[walk]
  const who = walking?.avatar ?? pickedWho
  const lane = walking?.lane ?? pickedLane
  const [query, setQuery] = useState("")
  const [done, setDone] = useState("")
  // A refusal from the daemon outranks the success line of the choice it answers.
  useEffect(() => { if (notice) setDone("") }, [notice])

  const minion = team.find((m) => m.avatar === who)
  const current = minion?.lanes.find((l) => l.lane === lane)?.model ?? ""
  const matches = filterModels(choices, query)

  const modelRows: Row[] = guided
    ? [
        { key: SKIP, label: "skip for now", detail: "the lane stays held until you choose" },
        ...matches.filter(usable).map((c) => ({ key: c.id, label: c.name, detail: [c.provider, c.model_id].filter(Boolean).join(" · ") })),
      ]
    : [
        ...(query ? [] : [{ key: "", label: "session default", detail: "inherit the model of this session" }]),
        ...matches.map((c) => ({
          key: c.id,
          label: c.name,
          detail: usable(c) ? [c.provider, c.model_id].filter(Boolean).join(" · ") : "not available",
          off: !usable(c),
        })),
      ]
  const rows: Row[] =
    step === "minion"
      ? team.map((m) => ({ key: m.avatar, label: m.display || m.avatar, detail: m.lanes.map((l) => `${l.lane}: ${l.model}`).join("  ·  ") }))
      : step === "lane"
        ? (minion?.lanes ?? []).map((l) => ({ key: l.lane, label: l.lane, detail: l.model }))
        : modelRows
  const selected = Math.min(at, Math.max(0, rows.length - 1))
  const visible = Math.max(3, height - (step === "model" ? 11 : 8))
  const start = paletteWindow(0, selected, rows.length, visible)
  const shown = rows.slice(start, start + visible)

  // The next lane of the walk, or the end of it.
  const advance = (picked: boolean) => {
    const a = answered + (picked ? 1 : 0)
    const k = skipped + (picked ? 0 : 1)
    setAnswered(a)
    setSkipped(k)
    setWaiting(false)
    setQuery("")
    setAt(0)
    if (guided && walk + 1 < guided.lanes.length) setWalk(walk + 1)
    else guided?.onDone(a, k)
  }
  // A proposal that closes ends the lane's turn in the walk; it counts as answered only when it was saved.
  useEffect(() => {
    if (proposal) seen.current = proposal
    else if (waiting && seen.current) {
      seen.current = null
      const saved = agreed.current
      agreed.current = false
      advance(saved)
    }
  }, [proposal])

  const back = () => {
    if (guided) return onBack()
    if (step === "model") { setStep(minion && minion.lanes.length > 1 ? "lane" : "minion"); setQuery(""); setAt(0) }
    else if (step === "lane") { setStep("minion"); setAt(0) }
    else onBack()
  }
  const choose = (index: number) => {
    const row = rows[index]
    if (!row) return
    if (step === "minion") {
      const m = team.find((t) => t.avatar === row.key)
      if (!m) return
      setWho(m.avatar)
      if (m.lanes.length === 1) { setLane(m.lanes[0]!.lane); setStep("model") }
      else setStep("lane")
      setAt(0)
    } else if (step === "lane") {
      setLane(row.key)
      setStep("model")
      setQuery("")
      setAt(0)
    } else if (guided && row.key === SKIP) {
      advance(false)
    } else if (guided && ultra) {
      onPropose(who, lane, row.key)
      setWaiting(true)
    } else if (guided) {
      onSet(who, lane, row.key)
      advance(true)
    } else if (row.off) {
      // A disabled row is shown, not picked; the line under the list says why.
      setDone(disabledNote(choices))
    } else if (ultra) {
      // Nothing is saved yet: the daemon answers with a proposal, and the prompt below asks.
      onPropose(who, lane, row.key)
      setDone("")
      setStep("minion")
      setQuery("")
      setAt(Math.max(0, team.findIndex((m) => m.avatar === who)))
    } else {
      onSet(who, lane, row.key)
      setDone(`${minion?.display || who} · ${lane} → ${row.label}`)
      setStep("minion")
      setQuery("")
      setAt(Math.max(0, team.findIndex((m) => m.avatar === who)))
    }
  }

  useKeyboard((key) => {
    if (key.eventType === "release") return
    // The save prompt owns every key while it is up; the picker behind it must not move.
    if (ultra && proposal) return
    if (key.name === "escape") return back()
    if (key.name === "q" && step !== "model" && !key.ctrl && !key.meta) return back()
    if (key.name === "up") return setAt(Math.max(0, selected - 1))
    if (key.name === "down") return setAt(Math.min(Math.max(0, rows.length - 1), selected + 1))
    if (key.name === "pageup") return setAt(Math.max(0, selected - visible + 1))
    if (key.name === "pagedown") return setAt(Math.min(Math.max(0, rows.length - 1), selected + visible - 1))
    // In the model step the search input owns Enter.
    if (step !== "model" && (key.name === "return" || key.name === "enter")) choose(selected)
  })

  const title = guided ? guidedTitle(guided.lanes, walk) : step === "minion" ? "Which minion" : step === "lane" ? `${minion?.display || who} · which lane` : `${minion?.display || who} · ${lane} model`
  const place = rows.length > visible ? ` · ${start + 1}-${start + shown.length} of ${rows.length}` : ""
  const status = step === "model" ? `now: ${current}${place}` : (notice || done || place.slice(3)) || undefined

  if (ultra && proposal) return <PanelOverlay theme={theme}><SaveOverlay theme={theme} proposal={proposal} onAnswer={(yes) => { agreed.current = yes; onDecide(yes) }} /></PanelOverlay>
  const note = step === "model" ? disabledNote(choices) : ""

  return (
    <box
      flexDirection="column" flexGrow={1} backgroundColor={theme.bg} paddingTop={1}
      onMouseScroll={(event: { scroll?: { direction?: string } }) => {
        const d = event.scroll?.direction
        if (d === "up") setAt(Math.max(0, selected - 3))
        else if (d === "down") setAt(Math.min(Math.max(0, rows.length - 1), selected + 3))
      }}
    >
      <box flexDirection="row" justifyContent="space-between" flexShrink={0}>
        <text flexShrink={0}>
          <span fg={theme.fg}>Koma</span>
          <span fg={theme.dim}> | </span>
          <span fg={theme.accent}>{ultra ? "ultra · model" : "secure room · model"}</span>
        </text>
        <text fg={theme.dim} onMouseDown={back}>Back (esc)</text>
      </box>
      <box flexDirection="column" flexGrow={1} flexBasis={0} minHeight={0} paddingTop={1}>
        {step === "model" ? (
          <box height={3} flexShrink={0} border borderStyle="rounded" borderColor={theme.accent} title=" Search " titleColor={theme.accent}>
            <input
              value={query}
              focused
              placeholder="Name, model id or provider"
              placeholderColor={theme.dim}
              textColor={theme.fg}
              focusedTextColor={theme.fg}
              backgroundColor={theme.bg}
              focusedBackgroundColor={theme.bg}
              cursorColor={theme.accent}
              onInput={(value: string) => { setQuery(value); setAt(0) }}
              onSubmit={() => choose(selected)}
            />
          </box>
        ) : null}
        <Panel title={title} hot={step !== "model"} theme={theme} status={status}>
          {rows.length === 0 ? (
            <text fg={theme.dim} paddingLeft={1}>{step === "model" ? (choices.length === 0 ? "No model is registered in the coding agent. Add one with /settings." : "Nothing matches.") : "The room has not listed its minions yet."}</text>
          ) : shown.map((row, index) => (
            <Choice key={`${row.key}-${start + index}`} label={row.label} detail={row.detail} theme={theme} neutral={row.off} selected={start + index === selected} onPress={() => choose(start + index)} />
          ))}
        </Panel>
        {note ? <box flexShrink={0} paddingLeft={1}><text fg={theme.dim} wrapMode="word">{note}</text></box> : null}
        <box height={1} flexShrink={0} paddingLeft={1}>
          <text fg={theme.dim} wrapMode="none">{pickerHint(step === "model", Math.max(1, width - 5))}</text>
        </box>
      </box>
    </box>
  )
}

/** The key hint, dropping segments by priority so it is never cut mid-word: search first, Esc last. */
export function pickerHint(search: boolean, room: number): string {
  const full = search
    ? ["↑↓ move", "enter chooses", "type to search", "esc back"]
    : ["↑↓ move", "enter chooses", "esc back"]
  const order = search ? [2, 1, 0] : [1, 0]
  const keep = [...full.keys()]
  let text = full.join(" · ")
  for (const drop of order) {
    if ([...text].length <= room) return text
    keep.splice(keep.indexOf(drop), 1)
    text = keep.map((i) => full[i]).join(" · ")
  }
  return [...text].length <= room ? text : "esc back"
}

/** One row of the single-lane chooser: `id` is what the caller gets back (`null` keeps, `""` is the session default). */
export type ChooserRow = { id: string | null; label: string; detail: string; off?: boolean }

/** The rows of the chooser: the leading rows (keep, session default) while no search is typed, then the matching registered models, Plan rows dimmed. */
export function chooserRows(choices: ModelChoice[], query: string, lead: { id: string | null; label: string; detail: string }[]): ChooserRow[] {
  return [
    ...(query.trim() ? [] : lead),
    ...filterModels(choices, query).map((c) => ({ id: c.id, label: c.name, detail: usable(c) ? [c.provider, c.model_id].filter(Boolean).join(" · ") : "not available", off: !usable(c) })),
  ]
}

/**
 * The searchable model list for one lane, as the picker's model step draws it, without the
 * minion and lane steps: type to search, ↑↓ move, Enter chooses, Esc goes back with nothing
 * changed. A dimmed (Plan) row is shown and never chosen; the line under the list says why.
 */
export function ModelChooser({ theme, title, choices, lead, current, onPick, onBack }: {
  theme: Theme
  title: string
  choices: ModelChoice[]
  lead: { id: string | null; label: string; detail: string }[]
  /** The value held now, to start the cursor on it. */
  current: string | null
  onPick: (id: string | null) => void
  onBack: () => void
}) {
  const { height } = useTerminalDimensions()
  const [query, setQuery] = useState("")
  const rows = chooserRows(choices, query, lead)
  const [at, setAt] = useState(() => Math.max(0, chooserRows(choices, "", lead).findIndex((r) => r.id === current)))
  const [flash, setFlash] = useState("")
  const selected = Math.min(at, Math.max(0, rows.length - 1))
  const visible = Math.max(3, height - 12)
  const start = paletteWindow(0, selected, rows.length, visible)
  const choose = (index: number) => {
    const row = rows[index]
    if (!row) return
    if (row.off) return setFlash(disabledNote(choices))
    onPick(row.id)
  }
  useKeyboard((key) => {
    if (key.eventType === "release") return
    if (key.name === "escape") return onBack()
    if (key.name === "up") return setAt(Math.max(0, selected - 1))
    if (key.name === "down") return setAt(Math.min(Math.max(0, rows.length - 1), selected + 1))
    if (key.name === "pageup") return setAt(Math.max(0, selected - visible + 1))
    if (key.name === "pagedown") return setAt(Math.min(Math.max(0, rows.length - 1), selected + visible - 1))
  })
  const note = flash || disabledNote(choices)
  return (
    <box flexDirection="column" flexShrink={0}>
      <box height={3} flexShrink={0} border borderStyle="rounded" borderColor={theme.accent} title=" Search " titleColor={theme.accent}>
        <input
          value={query}
          focused
          placeholder="Name, model id or provider"
          placeholderColor={theme.dim}
          textColor={theme.fg}
          focusedTextColor={theme.fg}
          backgroundColor={theme.bg}
          focusedBackgroundColor={theme.bg}
          cursorColor={theme.accent}
          onInput={(value: string) => { setQuery(value); setAt(0); setFlash("") }}
          onSubmit={() => choose(selected)}
        />
      </box>
      <Panel title={title} hot={false} theme={theme} status={rows.length > visible ? `${start + 1}-${start + Math.min(visible, rows.length - start)} of ${rows.length}` : undefined}>
        {rows.length === 0 ? <text fg={theme.dim} paddingLeft={1}>{choices.length === 0 ? "No model is registered in the coding agent. Add one with /settings." : "Nothing matches."}</text> : rows.slice(start, start + visible).map((row, index) => (
          <Choice key={`${row.id ?? "keep"}-${start + index}`} label={row.label} detail={row.detail} theme={theme} neutral={row.off} selected={start + index === selected} onPress={() => choose(start + index)} />
        ))}
      </Panel>
      {note ? <box flexShrink={0} paddingLeft={1}><text fg={theme.dim} wrapMode="word">{note}</text></box> : null}
    </box>
  )
}
