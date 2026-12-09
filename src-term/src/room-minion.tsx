import { useEffect, useRef, useState } from "react"
import { useKeyboard, useTerminalDimensions } from "@opentui/react"
import type { Theme } from "./theme.ts"
import { Panel } from "./modes/bits.tsx"
import { paletteWindow } from "./palette.ts"
import { SavePrompt } from "./room-save.tsx"
import { sizeLabel } from "./room-brief.ts"
import type { DraftError, MinionBrief, MinionDraft, MinionsPage, ModelChoice, Proposal } from "./room-link.ts"
import { ALWAYS_TOOL, LOCKED, TOOL_ROWS, filterTools, toolWindow, addedLine, draftOf, editForm, errorsFor, kindOf, lockGlyph, modelIndex, modelOptions, newForm, nextStep, pageStart, prevStep, rowLine, toggleTool, type Form, type Step } from "./room-minion.ts"

/** How long typing in the brief pauses before the draft is checked once. */
export const BRIEF_PAUSE_MS = 300

const STEP_NAMES: Record<Step, string> = { kind: "Kind", name: "Name", brief: "Brief", tools: "Tools", models: "Models" }

/**
 * `/minion` in an ultra room: the team (the locked lineup, then the user's own lanes) one page at a
 * time, and the add, edit and delete flows. Rows carry no briefs; an edit fetches its one brief and
 * drops it when it closes. Nothing here saves: a finished form asks the daemon for a proposal, and
 * the shared save prompt (No by default) answers it.
 */
export function MinionPanel({ theme, preset = "", page, loaded, check, choices, notice, proposal, onList, onGet, onDraft, onPropose, onRemove, onDecide, onModel, onBack, onDrop }: {
  theme: Theme
  preset?: string
  page: MinionsPage | null
  loaded: MinionBrief | null
  check: { ok: boolean; errors: DraftError[] } | null
  choices: ModelChoice[]
  notice: string
  proposal: Proposal | null
  onList: (offset: number) => void
  onGet: (id: string) => void
  onDraft: (draft: MinionDraft) => void
  onPropose: (draft: MinionDraft) => void
  onRemove: (id: string) => void
  onDecide: (yes: boolean) => void
  onModel: () => void
  onBack: () => void
  /** The edit card closed: drop the brief that was fetched for it. */
  onDrop: () => void
}) {
  const { height, width } = useTerminalDimensions()
  const [at, setAt] = useState(0)
  const [flash, setFlash] = useState("")
  const [form, setForm] = useState<Form | null>(null)
  const [cursor, setCursor] = useState(0)
  const [filter, setFilterState] = useState("")
  const filterRef = useRef("")
  /** The filter lives in a ref too: fast typing delivers keys faster than renders. */
  const setFilter = (v: string) => { filterRef.current = v; setFilterState(v) }
  const rows = page?.rows ?? []
  const kinds = page?.kinds ?? []
  const total = page?.total ?? 0
  const start = page?.offset ?? 0
  const lock = lockGlyph()
  const asked = useRef(-1)
  const area = useRef<{ plainText: string } | null>(null)
  const pause = useRef<ReturnType<typeof setTimeout> | null>(null)
  const brief = useRef("")
  const formRef = useRef<Form | null>(null)
  formRef.current = form

  // Page in whatever page holds the selection. A request is made once per page.
  useEffect(() => {
    const want = pageStart(at)
    if (want !== start && asked.current !== want) {
      asked.current = want
      onList(want)
    }
  }, [at, start])
  useEffect(() => { if (page) asked.current = -1 }, [page?.offset])
  useEffect(() => () => { if (pause.current) clearTimeout(pause.current) }, [])

  // An edit starts from what is saved: its brief and narrowing arrive after `e`.
  useEffect(() => {
    if (!form?.editing || !loaded || loaded.id !== `${kindOf(form, kinds)?.prefix ?? ""}${form.suffix}` || brief.current) return
    brief.current = loaded.brief
    const all = kindOf(form, kinds)?.tools ?? []
    const narrowed = loaded.tools && loaded.tools.length < all.length ? all.filter((t) => loaded.tools!.includes(t)) : null
    setForm({ ...form, brief: loaded.brief, tools: narrowed })
  }, [loaded, form?.editing])

  const selected = rows[at - start]
  const visible = Math.max(3, height - 12)
  const local = Math.max(0, Math.min(at - start, rows.length - 1))
  const first = paletteWindow(0, local, rows.length, visible)

  const close = () => {
    if (pause.current) clearTimeout(pause.current)
    brief.current = ""
    setForm(null)
    onDrop()
  }
  /** The brief as typed so far: the editor owns it until the step is left. */
  const syncBrief = (f: Form): Form => (f.step === "brief" && area.current ? { ...f, brief: (brief.current = area.current.plainText) } : f)
  const go = (f: Form, step: Step) => {
    const synced = syncBrief(f)
    // Leaving the brief step sends the whole draft once; name and kind drafts never carry it.
    if (f.step === "brief") onDraft(draftOf(synced, kinds, true))
    setForm({ ...synced, step })
    setCursor(0)
    setFilter("")
  }
  const finish = (f: Form) => onPropose(draftOf(syncBrief(f), kinds, true))

  useKeyboard((key) => {
    if (key.eventType === "release" || proposal) return
    const f = formRef.current
    if (!f) {
      if (key.name === "escape" || (key.name === "q" && !key.ctrl && !key.meta)) return onBack()
      if (key.name === "up") return setAt(Math.max(0, at - 1))
      if (key.name === "down") return setAt(Math.min(Math.max(0, total - 1), at + 1))
      if (key.name === "pageup") return setAt(Math.max(0, at - visible))
      if (key.name === "pagedown") return setAt(Math.min(Math.max(0, total - 1), at + visible))
      if (key.ctrl || key.meta) return
      if (key.name === "m") return onModel()
      if (key.name === "a") {
        if (kinds.length === 0) return setFlash("This preset has no lanes you can add.")
        setFlash("")
        setForm(newForm(kinds))
        setCursor(0)
        return
      }
      if ((key.name === "e" || key.name === "d") && selected) {
        if (selected.origin !== "user") return setFlash(LOCKED)
        setFlash("")
        if (key.name === "d") return onRemove(selected.id)
        brief.current = ""
        onGet(selected.id)
        setForm(editForm(selected, kinds))
        setCursor(0)
      }
      return
    }
    // A form is open. Esc steps back; at the first step it closes the form.
    if (key.name === "escape" || (key.name === "tab" && key.shift)) {
      const prev = prevStep(f, kinds)
      return prev ? go(f, prev) : close()
    }
    const kind = kindOf(f, kinds)
    if (f.step === "kind") {
      if (key.name === "up") return setCursor(Math.max(0, cursor - 1))
      if (key.name === "down") return setCursor(Math.min(kinds.length - 1, cursor + 1))
      if (key.name === "return" || key.name === "enter") {
        const chosen = kinds[cursor]
        if (chosen) { setForm({ ...f, kind: chosen.kind, step: "name" }); setCursor(0) }
      }
      return
    }
    if (f.step === "name") return // the input owns its keys; Enter arrives as onSubmit
    if (f.step === "brief") {
      if (key.name === "tab") { const next = nextStep(f, kinds); if (next) go(f, next) }
      return
    }
    if (f.step === "tools") {
      const names = filterTools(kind?.tools ?? [], filterRef.current)
      if (key.name === "up") return setCursor(Math.max(0, cursor - 1))
      if (key.name === "down") return setCursor(Math.min(Math.max(0, names.length - 1), cursor + 1))
      if (key.name === "space" || key.name === " ") {
        const name = names[cursor]
        if (name) { const tools = toggleTool(kind?.tools ?? [], f.tools, name); setForm({ ...f, tools }); onDraft(draftOf({ ...f, tools }, kinds, false)) }
        return
      }
      if (key.name === "return" || key.name === "enter" || key.name === "tab") { const next = nextStep(f, kinds); if (next) go(f, next); return }
      if (key.name === "backspace") { setFilter([...filterRef.current].slice(0, -1).join("")); return setCursor(0) }
      // Any other printable key edits the filter.
      if (!key.ctrl && !key.meta && key.sequence && [...key.sequence].length === 1 && key.sequence >= " ") { setFilter(filterRef.current + key.sequence); setCursor(0) }
      return
    }
    // models
    if (key.name === "up" || key.name === "down") return setCursor(cursor === 0 ? 1 : 0)
    if (key.name === "left" || key.name === "right") {
      const options = modelOptions(choices, f.editing)
      const lane = cursor === 0 ? "chat" : "work"
      const now = modelIndex(options, f[lane])
      const next = options[(now + (key.name === "right" ? 1 : options.length - 1)) % options.length]!
      const updated = { ...f, [lane]: next.id }
      setForm(updated)
      onDraft(draftOf(updated, kinds, false))
      return
    }
    if (key.name === "return" || key.name === "enter") finish(f)
  })

  if (proposal) return <SavePrompt theme={theme} proposal={proposal} onAnswer={(yes) => { if (formRef.current) close(); onDecide(yes) }} />

  const head = (
    <box flexDirection="row" justifyContent="space-between" flexShrink={0}>
      <text flexShrink={0}>
        <span fg={theme.fg}>Koma</span>
        <span fg={theme.dim}> | </span>
        <span fg={theme.accent}>{`ultra${preset ? ` · ${preset}` : ""} · minions`}</span>
      </text>
      <text fg={theme.dim} onMouseDown={() => (form ? close() : onBack())}>Back (esc)</text>
    </box>
  )

  if (form) {
    const kind = kindOf(form, kinds)
    const id = `${kind?.prefix ?? ""}${form.suffix}`
    const errors = check?.errors ?? []
    const mine = errorsFor(form.step, errors)
    const options = modelOptions(choices, form.editing)
    const label = (lane: "chat" | "work") => options[modelIndex(options, form[lane])]?.label ?? "session default"
    const editorWidth = Math.max(20, width - 10)
    return (
      <box flexDirection="column" flexGrow={1} backgroundColor={theme.bg} paddingTop={1}>
        {head}
        <box flexDirection="column" flexGrow={1} flexBasis={0} minHeight={0} paddingTop={1} paddingLeft={2} gap={1}>
          <text fg={theme.accent} wrapMode="none">{form.editing ? `Edit ${id}` : `Add a minion${form.kind ? ` · ${form.kind}` : ""}`}</text>
          {(["kind", "name", "brief", "tools", "models"] as Step[]).filter((s) => !(s === "kind" && kinds.length <= 1) && !(s === "name" && form.editing)).map((s) => (
            <box key={s} flexDirection="column" flexShrink={0}>
              <text fg={s === form.step ? theme.accent : theme.dim} wrapMode="none">{`${s === form.step ? "▸" : " "} ${STEP_NAMES[s]}`}</text>
              {s === "kind" && form.step === "kind" ? kinds.map((k, i) => <text key={k.kind} fg={i === cursor ? theme.selFg : theme.fg} bg={i === cursor ? theme.selBg : undefined} wrapMode="none">{`    ${i === cursor ? "▸" : " "} ${k.kind}  (${k.used} added)`}</text>) : null}
              {s === "kind" && form.step !== "kind" ? <text fg={theme.dim} wrapMode="none">{`    ${form.kind}`}</text> : null}
              {s === "name" && form.step === "name" ? (
                <box flexDirection="row" height={1} flexShrink={0} paddingLeft={4}>
                  <text fg={theme.dim} wrapMode="none">{kind?.prefix ?? ""}</text>
                  <input
                    value={form.suffix}
                    focused
                    width={Math.max(8, 40)}
                    placeholder="name"
                    placeholderColor={theme.dim}
                    textColor={theme.fg}
                    focusedTextColor={theme.fg}
                    backgroundColor={theme.bg}
                    focusedBackgroundColor={theme.bg}
                    cursorColor={theme.accent}
                    onInput={(value: string) => {
                      const next = { ...form, suffix: value.trim() }
                      setForm(next)
                      onDraft(draftOf(next, kinds, false))
                    }}
                    onSubmit={() => { if (form.suffix && errorsFor("name", errors).length === 0) { const n = nextStep(form, kinds); if (n) go(form, n) } }}
                  />
                </box>
              ) : null}
              {s === "name" && form.step !== "name" ? <text fg={theme.dim} wrapMode="none">{`    ${id}`}</text> : null}
              {s === "brief" && form.step === "brief" ? (
                form.editing && !brief.current && !(loaded && loaded.id === id) ? <text fg={theme.dim} wrapMode="none">{"    loading the brief…"}</text> : (
                  <box flexDirection="column" flexShrink={0} paddingLeft={4}>
                    <box height={Math.max(3, Math.min(8, height - 22))} border borderStyle="rounded" borderColor={theme.accent} width={editorWidth}>
                      <textarea
                        ref={(r: unknown) => { area.current = r as { plainText: string } | null }}
                        focused
                        flexGrow={1}
                        wrapMode="word"
                        initialValue={form.brief || loaded?.brief || ""}
                        textColor={theme.fg}
                        focusedTextColor={theme.fg}
                        backgroundColor={theme.bg}
                        focusedBackgroundColor={theme.bg}
                        cursorColor={theme.accent}
                        keyBindings={BRIEF_KEYS}
                        onContentChange={() => {
                          // The draft is checked once typing pauses, never on every key.
                          if (pause.current) clearTimeout(pause.current)
                          pause.current = setTimeout(() => { const f = formRef.current; if (f && area.current) onDraft(draftOf(syncBrief(f), kinds, true)) }, BRIEF_PAUSE_MS)
                        }}
                      />
                    </box>
                    <text fg={theme.dim} wrapMode="none">{`${sizeLabel(new TextEncoder().encode(form.brief).length)} · added after the lane's own instructions (no limit; it is sent on every turn, so long notes cost tokens)`}</text>
                  </box>
                )
              ) : null}
              {s === "brief" && form.step !== "brief" ? <text fg={theme.dim} wrapMode="none">{`    ${form.brief.trim() ? sizeLabel(new TextEncoder().encode(form.brief).length) : "none"}`}</text> : null}
              {s === "tools" && form.step === "tools" ? (() => {
                const all = kind?.tools ?? []
                const names = filterTools(all, filter)
                const w = toolWindow(names.length, cursor)
                return (
                  <>
                    <text fg={theme.dim} wrapMode="none">{`    filter: ${filter}▏ · ${names.length} of ${all.length}`}</text>
                    <text fg={theme.dim} wrapMode="none">{w.above ? `      ↑ ${w.above} more` : " "}</text>
                    {names.length === 0 ? <text fg={theme.dim} wrapMode="none">{"      no tool matches"}</text> : names.slice(w.first, w.first + TOOL_ROWS).map((t, j) => {
                      const i = w.first + j
                      const on = t === ALWAYS_TOOL || !form.tools || form.tools.includes(t)
                      return <text key={t} fg={i === cursor ? theme.selFg : theme.fg} bg={i === cursor ? theme.selBg : undefined} wrapMode="none">{`    ${i === cursor ? "▸" : " "} [${on ? "x" : " "}] ${t}${t === ALWAYS_TOOL ? "  (always)" : ""}`}</text>
                    })}
                    <text fg={theme.dim} wrapMode="none">{w.below ? `      ↓ ${w.below} more` : " "}</text>
                  </>
                )
              })() : null}
              {s === "tools" && form.step !== "tools" ? <text fg={theme.dim} wrapMode="none">{`    ${form.tools ? `${form.tools.length} of ${kind?.tools.length ?? 0}` : "all"}`}</text> : null}
              {s === "models" && form.step === "models" ? ["chat", "work"].map((lane, i) => <text key={lane} fg={i === cursor ? theme.selFg : theme.fg} bg={i === cursor ? theme.selBg : undefined} wrapMode="none">{`    ${i === cursor ? "▸" : " "} ${lane}: ‹ ${label(lane as "chat" | "work")} ›`}</text>) : null}
              {s === form.step && mine.length ? mine.map((e, i) => <text key={i} fg={theme.warn} wrapMode="none">{`    ${e.text}`}</text>) : null}
              {s === "name" && form.step === "name" && form.suffix && mine.length === 0 && check?.ok ? <text fg={theme.dim} wrapMode="none">{`    ✓ id ok · ${id}`}</text> : null}
            </box>
          ))}
          <text fg={theme.dim} wrapMode="none">{form.step === "brief" ? "enter new line · tab next · esc back" : form.step === "tools" ? "type to filter · ↑↓ move · space turns a tool off or on · enter next · esc back" : form.step === "models" ? "↑↓ lane · ←→ model · enter asks to save · esc back" : "enter next · esc back"}</text>
        </box>
      </box>
    )
  }

  return (
    <box flexDirection="column" flexGrow={1} backgroundColor={theme.bg} paddingTop={1}>
      {head}
      <box flexDirection="column" flexGrow={1} flexBasis={0} minHeight={0} paddingTop={1}>
        <Panel title="Team" hot theme={theme} status={total > rows.length ? `${at + 1} of ${total}` : undefined}>
          {rows.length === 0 ? <text fg={theme.dim} paddingLeft={1}>The room has not listed its minions yet.</text> : (
            <>
              <text fg={theme.dim} paddingLeft={1} wrapMode="none">{"   name               tag columns: kind · chat model · work model"}</text>
              {rows.slice(first, first + visible).map((row, i) => {
                const on = first + i === local
                return (
                  <box key={row.id} height={1} flexShrink={0} paddingLeft={1} backgroundColor={on ? theme.selBg : undefined} onMouseDown={() => setAt(start + first + i)}>
                    <text fg={on ? theme.selFg : row.origin === "user" ? theme.fg : theme.dim} wrapMode="none">{`${on ? "▸" : " "}${rowLine(row, lock, Math.max(20, width - 8))}`}</text>
                  </box>
                )
              })}
            </>
          )}
        </Panel>
        <box flexShrink={0} paddingLeft={1} flexDirection="column">
          <text fg={theme.fg} wrapMode="none">{addedLine(kinds)}</text>
          <text fg={theme.dim} wrapMode="none">a add · e edit · d delete · m model · Esc back</text>
          <text fg={theme.dim} wrapMode="none">{`${lock} preset members: only their model can change.`}</text>
          {flash || notice ? <text fg={theme.warn} wrapMode="word">{flash || notice}</text> : null}
        </box>
      </box>
    </box>
  )
}

/** Enter makes a new line in the brief; Tab moves on (the panel's key handler takes it). */
const BRIEF_KEYS = [
  { name: "return", action: "newline" as const },
  { name: "enter", action: "newline" as const },
  { name: "j", ctrl: true, action: "newline" as const },
  { name: "home", action: "line-home" as const },
  { name: "end", action: "line-end" as const },
  { name: "z", ctrl: true, action: "undo" as const },
]
