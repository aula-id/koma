import { useEffect, useRef, useState } from "react"
import { useKeyboard, useTerminalDimensions } from "@opentui/react"
import type { Theme } from "./theme.ts"
import { Panel } from "./modes/bits.tsx"
import { paletteWindow } from "./palette.ts"
import { SaveOverlay } from "./room-save.tsx"
import { ConfirmOverlay, PanelOverlay } from "./room-overlay.tsx"
import { ModelChooser } from "./room-model.tsx"
import { sizeLabel } from "./room-brief.ts"
import type { DraftResult, MinionBrief, MinionDraft, MinionsPage, ModelChoice, Proposal } from "./room-link.ts"
import { ALWAYS_TOOL, LOCKED, TOOL_ROWS, addedLine, blockers, briefError, focusError, discardTitle, draftOf, editForm, errorsFor, formFromDraft, fieldValue, fieldsOf, filterTools, freshCheck, isDirty, kindOf, lockGlyph, modelOptions, moveField, nameError, newForm, pageStart, rebase, rowLine, toggleTool, toolWindow, type Field, type Form, type Mode } from "./room-minion.ts"

const LABELS: Record<Field, string> = { name: "Name", focus: "Focus", brief: "Brief", tools: "Tools", chat: "Chat", work: "Work", save: "Save for every project…" }
const bytesOf = (s: string) => sizeLabel(new TextEncoder().encode(s).length)

/** The key hint of each screen of the form. */
export function formHint(mode: Mode, field: Field, blocked: boolean): string {
  switch (mode) {
    case "kind": return "↑↓ move · enter chooses · esc back"
    case "name": return "type the name · enter done · ↑↓ leave · esc stops typing"
    case "focus": return "type one line · enter done · ↑↓ leave · esc stops typing"
    case "brief": return "enter new line · esc done (the text is kept)"
    case "tools": return "type to filter · ↑↓ move · space turns a tool off or on · enter or esc done"
    case "chat":
    case "work": return "type to search · ↑↓ move · enter chooses · esc back"
    case "discard": return "enter keeps editing · y discards · esc keeps editing"
    default: return field === "save" ? (blocked ? "↑↓ move · fix the lines above to save · esc back" : "↑↓ move · enter asks to save · esc back") : "↑↓ move · enter opens the field · esc back"
  }
}

/**
 * `/minion` in an ultra room: the team (the locked lineup, then the user's own lanes) one page at a
 * time, and the add, edit and delete flows. Rows carry no briefs; an edit fetches its one brief and
 * drops it when it closes. Nothing here saves: a finished form asks the daemon for a proposal, and
 * the shared save prompt (No by default) answers it; No returns to the form with everything intact,
 * and the form closes only when the daemon reports the proposal saved (`saved` moves).
 */
export function MinionPanel({ theme, preset = "", prefill = null, onPrefilled = () => {}, page, loaded, check, saved = 0, choices, notice, proposal, onList, onGet, onDraft, onPropose, onRemove, onDecide, onModel, onBack, onDrop }: {
  theme: Theme
  preset?: string
  /** A chief's minion proposal the user chose to edit: the form opens with it, once the kinds are known. */
  prefill?: MinionDraft | null
  onPrefilled?: () => void
  page: MinionsPage | null
  loaded: MinionBrief | null
  check: DraftResult | null
  /** Counts the saves the daemon closed with `saved`; the open form closes when it moves. */
  saved?: number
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
  const [cursor, setCursorState] = useState(0)
  const [filter, setFilterState] = useState("")
  const [live, setLive] = useState("")
  /** The cursor and the filter live in refs too: fast typing delivers keys faster than renders, and the key handler must read both from the same moment. */
  const cursorRef = useRef(0)
  const filterRef = useRef("")
  const setCursor = (v: number) => { cursorRef.current = v; setCursorState(v) }
  const setFilter = (v: string) => { filterRef.current = v; setFilterState(v) }
  const rows = page?.rows ?? []
  const kinds = page?.kinds ?? []
  const total = page?.total ?? 0
  const start = page?.offset ?? 0
  const lock = lockGlyph()
  const asked = useRef(-1)
  const area = useRef<{ plainText: string } | null>(null)
  const brief = useRef("")
  const formRef = useRef<Form | null>(null)
  formRef.current = form
  const lastSaved = useRef(saved)

  // Page in whatever page holds the selection. A request is made once per page.
  useEffect(() => {
    const want = pageStart(at)
    if (want !== start && asked.current !== want) {
      asked.current = want
      onList(want)
    }
  }, [at, start])
  useEffect(() => { if (page) asked.current = -1 }, [page?.offset])

  /** An edit has nothing to show or pick until the saved minion has arrived. */
  const arrived = (f: Form) => !f.editing || (!!loaded && loaded.id === `${kindOf(f, kinds)?.prefix ?? ""}${f.suffix}`)

  // An edit starts from what is saved: its brief and narrowing arrive after `e`.
  useEffect(() => {
    if (!form?.editing || !loaded || loaded.id !== `${kindOf(form, kinds)?.prefix ?? ""}${form.suffix}` || brief.current) return
    brief.current = loaded.brief
    const all = kindOf(form, kinds)?.tools ?? []
    const narrowed = loaded.tools && loaded.tools.length < all.length ? all.filter((t) => loaded.tools!.includes(t)) : null
    setForm(rebase({ ...form, brief: loaded.brief, focus: loaded.focus ?? "", tools: narrowed }))
  }, [loaded, form?.editing])

  // A draft to edit opens the form as soon as the page, and with it the kinds, has arrived.
  useEffect(() => {
    if (!prefill || !page || !kinds.some((k) => k.kind === prefill.kind)) return
    brief.current = prefill.brief ?? ""
    setForm(formFromDraft(prefill, kinds, choices))
    onPrefilled()
  }, [prefill, page])

  // The daemon saved the proposal: only now does the form go away.
  useEffect(() => {
    if (saved === lastSaved.current) return
    lastSaved.current = saved
    if (formRef.current) close()
  }, [saved])

  const selected = rows[at - start]
  const visible = Math.max(3, height - 12)
  const local = Math.max(0, Math.min(at - start, rows.length - 1))
  const first = paletteWindow(0, local, rows.length, visible)

  const close = () => {
    brief.current = ""
    setForm(null)
    onDrop()
  }
  /** The brief as typed so far: the editor owns it until it is closed. */
  const syncBrief = (f: Form): Form => (f.mode === "brief" && area.current ? { ...f, brief: (brief.current = area.current.plainText) } : f)
  const show = (f: Form, mode: Mode) => { setForm({ ...f, mode }); setCursor(0); setFilter("") }
  const finish = (f: Form) => onPropose(draftOf(f, kinds, true))
  const openField = (f: Form) => {
    if (f.field === "name") return show(f, "name")
    if (f.field === "focus") return show(f, "focus")
    if (f.field === "brief") {
      // An edit has nothing to show until its saved brief has arrived.
      if (!arrived(f)) return
      setLive(f.brief)
      return show(f, "brief")
    }
    if (!arrived(f)) return
    if (f.field === "tools" || f.field === "chat" || f.field === "work") return show(f, f.field)
    if (blockers(f, kinds, check, arrived(f)).length === 0) finish(f)
  }
  const pickModel = (f: Form, lane: "chat" | "work", id: string | null) => {
    const updated = { ...f, [lane]: id, mode: "list" as Mode }
    setForm(updated)
    onDraft(draftOf(updated, kinds, false))
  }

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
    const kind = kindOf(f, kinds)
    switch (f.mode) {
      case "kind": {
        if (key.name === "escape") return close()
        if (key.name === "up") return setCursor(Math.max(0, cursorRef.current - 1))
        if (key.name === "down") return setCursor(Math.min(kinds.length - 1, cursorRef.current + 1))
        if (key.name === "return" || key.name === "enter") {
          const chosen = kinds[cursorRef.current]
          if (chosen) { setForm({ ...f, kind: chosen.kind, mode: "name", field: "name" }); setCursor(0) }
        }
        return
      }
      case "name": {
        // The input owns the typing and Enter (onSubmit); the arrows and Esc always leave it.
        if (key.name === "escape") return setForm({ ...f, mode: "list" })
        if (key.name === "up") return setForm({ ...f, mode: "list", field: "name" })
        if (key.name === "down") return setForm({ ...f, mode: "list", field: moveField(false, "name", 1) })
        return
      }
      case "focus": {
        // Like the name: the input owns the typing and Enter; the arrows and Esc leave it.
        if (key.name === "escape") return setForm({ ...f, mode: "list" })
        if (key.name === "up") return setForm({ ...f, mode: "list", field: moveField(f.editing, "focus", -1) })
        if (key.name === "down") return setForm({ ...f, mode: "list", field: moveField(f.editing, "focus", 1) })
        return
      }
      case "brief": {
        if (key.name === "escape") {
          const synced = syncBrief(f)
          onDraft(draftOf(synced, kinds, true))
          setForm({ ...synced, mode: "list" })
        }
        return
      }
      case "tools": {
        const names = filterTools(kind?.tools ?? [], filterRef.current)
        if (key.name === "escape" || key.name === "return" || key.name === "enter") return setForm({ ...f, mode: "list" })
        if (key.name === "up") return setCursor(Math.max(0, cursorRef.current - 1))
        if (key.name === "down") return setCursor(Math.min(Math.max(0, names.length - 1), cursorRef.current + 1))
        if (key.name === "space" || key.name === " ") {
          const name = names[cursorRef.current]
          if (name) { const tools = toggleTool(kind?.tools ?? [], f.tools, name); setForm({ ...f, tools }); onDraft(draftOf({ ...f, tools }, kinds, false)) }
          return
        }
        if (key.name === "backspace") { setFilter([...filterRef.current].slice(0, -1).join("")); return setCursor(0) }
        // Any other printable key edits the filter.
        if (!key.ctrl && !key.meta && key.sequence && [...key.sequence].length === 1 && key.sequence >= " ") { setFilter(filterRef.current + key.sequence); setCursor(0) }
        return
      }
      case "chat":
      case "work":
        return // the chooser owns its keys
      case "discard":
        return // the overlay owns its keys
      default: {
        if (key.name === "escape") return isDirty(f) ? setForm({ ...f, mode: "discard" }) : close()
        if (key.name === "up" || key.name === "down") return setForm({ ...f, field: moveField(f.editing, f.field, key.name === "up" ? -1 : 1) })
        if (key.name === "return" || key.name === "enter") openField(f)
      }
    }
  })

  if (proposal) return <PanelOverlay theme={theme}><SaveOverlay theme={theme} proposal={proposal} onAnswer={onDecide} /></PanelOverlay>

  const head = (
    <box flexDirection="row" justifyContent="space-between" flexShrink={0}>
      <text flexShrink={0}>
        <span fg={theme.fg}>Koma</span>
        <span fg={theme.dim}> | </span>
        <span fg={theme.accent}>{`ultra${preset ? ` · ${preset}` : ""} · minions`}</span>
      </text>
      <text fg={theme.dim} onMouseDown={() => {
        if (!form) return onBack()
        // The editor owns the brief while it is open: take it into the form before asking whether anything changed.
        const synced = syncBrief(form)
        if (isDirty(synced)) setForm({ ...synced, mode: "discard" })
        else close()
      }}>Back (esc)</text>
    </box>
  )

  if (form) {
    const kind = kindOf(form, kinds)
    const prefix = kind?.prefix ?? ""
    const id = `${prefix}${form.suffix}`
    const result = freshCheck(check, id)
    const errors = result?.errors ?? []
    const stop = blockers(form, kinds, check, arrived(form))
    const title = form.editing ? `Edit ${id}` : `Add a ${form.kind || "minion"}`
    const shell = (body: unknown, hint: string) => (
      <box flexDirection="column" flexGrow={1} backgroundColor={theme.bg} paddingTop={1}>
        {head}
        <box flexDirection="column" flexGrow={1} flexBasis={0} minHeight={0} paddingTop={1} paddingLeft={2} gap={1}>
          <text fg={theme.accent} wrapMode="none">{title}</text>
          {body as never}
          <text fg={theme.dim} wrapMode="none">{hint}</text>
        </box>
      </box>
    )

    if (form.mode === "kind") {
      return shell(
        <box flexDirection="column" flexShrink={0}>
          <text fg={theme.dim} wrapMode="none">Which kind of minion?</text>
          {kinds.map((k, i) => <text key={k.kind} fg={i === cursor ? theme.selFg : theme.fg} bg={i === cursor ? theme.selBg : undefined} wrapMode="none">{`  ${i === cursor ? "▸" : " "} ${k.kind}  (${k.used} added)`}</text>)}
        </box>,
        formHint("kind", form.field, false),
      )
    }

    if (form.mode === "discard") {
      return (
        <PanelOverlay theme={theme}>
          <ConfirmOverlay
            theme={theme}
            spec={{ title: title, lines: [{ text: discardTitle(form, kinds), tone: "warn" }], no: "No, keep editing", yes: "Yes, discard" }}
            onAnswer={(yes) => { if (yes) close(); else setForm({ ...form, mode: "list" }) }}
          />
        </PanelOverlay>
      )
    }

    if (form.mode === "brief") {
      const err = briefError(live)
      return (
        <box flexDirection="column" flexGrow={1} backgroundColor={theme.bg} paddingTop={1}>
          {head}
          <box flexDirection="column" flexGrow={1} flexBasis={0} minHeight={0} paddingTop={1} paddingLeft={2}>
            <text fg={theme.accent} wrapMode="none">{`${title} · Brief`}</text>
            <box flexGrow={1} flexBasis={0} minHeight={3} border borderStyle="rounded" borderColor={theme.accent} width={Math.max(20, width - 6)}>
              <textarea
                ref={(r: unknown) => { area.current = r as { plainText: string } | null }}
                focused
                flexGrow={1}
                wrapMode="word"
                initialValue={form.brief}
                textColor={theme.fg}
                focusedTextColor={theme.fg}
                backgroundColor={theme.bg}
                focusedBackgroundColor={theme.bg}
                cursorColor={theme.accent}
                keyBindings={BRIEF_KEYS}
                onContentChange={() => { if (area.current) setLive(area.current.plainText) }}
              />
            </box>
            <text fg={theme.dim} wrapMode="none">{`${bytesOf(live)} · added after the lane's own instructions · no limit, but it is sent on every turn`}</text>
            {err ? <text fg={theme.warn} wrapMode="none">{err}</text> : null}
            <text fg={theme.dim} wrapMode="none">{formHint("brief", form.field, false)}</text>
          </box>
        </box>
      )
    }

    if (form.mode === "tools") {
      const all = kind?.tools ?? []
      const names = filterTools(all, filter)
      const w = toolWindow(names.length, cursor)
      return shell(
        <box flexDirection="column" flexShrink={0}>
          <text fg={theme.dim} wrapMode="none">{`filter: ${filter}▏ · ${names.length} of ${all.length}`}</text>
          <text fg={theme.dim} wrapMode="none">{w.above ? `    ↑ ${w.above} more` : " "}</text>
          {names.length === 0 ? <text fg={theme.dim} wrapMode="none">{"    no tool matches"}</text> : names.slice(w.first, w.first + TOOL_ROWS).map((t, j) => {
            const i = w.first + j
            const on = t === ALWAYS_TOOL || !form.tools || form.tools.includes(t)
            return <text key={t} fg={i === cursor ? theme.selFg : theme.fg} bg={i === cursor ? theme.selBg : undefined} wrapMode="none">{`  ${i === cursor ? "▸" : " "} [${on ? "x" : " "}] ${t}${t === ALWAYS_TOOL ? "  (always)" : ""}`}</text>
          })}
          <text fg={theme.dim} wrapMode="none">{w.below ? `    ↓ ${w.below} more` : " "}</text>
          {errorsFor("tools", errors).map((e, i) => <text key={i} fg={theme.warn} wrapMode="none">{e.text}</text>)}
        </box>,
        formHint("tools", form.field, false),
      )
    }

    if (form.mode === "chat" || form.mode === "work") {
      const lane = form.mode
      const options = modelOptions(choices, form.editing)
      const detail = (o: { id: string | null }) => o.id === null ? "leave it as it is now" : "inherit the model of this session"
      return shell(
        <ModelChooser
          theme={theme}
          title={`${lane} model`}
          choices={choices}
          lead={options.filter((o) => o.id === null || o.id === "").map((o) => ({ id: o.id, label: o.label, detail: detail(o) }))}
          current={form[lane]}
          onPick={(picked) => pickModel(form, lane, picked)}
          onBack={() => setForm({ ...form, mode: "list" })}
        />,
        formHint(lane, form.field, false),
      )
    }

    // The field list.
    const typing = form.mode === "name"
    const nameErr = nameError(prefix, form.suffix)
    const mark = (field: Field) => (form.field === field ? "▸" : " ")
    const onRow = (field: Field) => form.field === field
    const rowFg = (field: Field) => (onRow(field) ? theme.selFg : theme.fg)
    const rowBg = (field: Field) => (onRow(field) ? theme.selBg : undefined)
    const rowText = (field: "focus" | "brief" | "tools" | "chat" | "work") => `${mark(field)} ${LABELS[field].padEnd(7)}${fieldValue(form, kinds, choices, field, bytesOf)}`
    const lines = (field: Field): string[] => {
      const out: string[] = []
      if (field === "name") {
        if (nameErr) out.push(nameErr)
        else if (form.suffix && result && !errors.some((e) => e.field === "name" || e.field === "kind")) out.push(`✓ ${id}${result.alias ? ` · alias ${result.alias}` : ""}`)
        else if (form.suffix && !result) out.push(`✓ ${id}`)
      }
      if (field === "focus" && focusError(form.focus)) out.push(focusError(form.focus))
      if (field === "brief" && briefError(form.brief)) out.push(briefError(form.brief))
      for (const e of errorsFor(field, errors)) if (!(field === "name" && nameErr) && !out.includes(e.text)) out.push(e.text)
      return out
    }
    const note = (field: Field) => lines(field).map((t, i) => {
      const good = field === "name" && t.startsWith("✓")
      return <text key={`${field}${i}`} fg={good ? theme.dim : theme.warn} wrapMode="none">{`          ${t}`}</text>
    })
    return (
      <box flexDirection="column" flexGrow={1} backgroundColor={theme.bg} paddingTop={1}>
        {head}
        <box flexDirection="column" flexGrow={1} flexBasis={0} minHeight={0} paddingTop={1} paddingLeft={2} gap={1}>
          <text fg={theme.accent} wrapMode="none">{title}</text>
          <box flexDirection="column" flexShrink={0}>
            {fieldsOf(false).map((fl) => {
              if (fl === "name") {
                if (form.editing) return <text key={fl} fg={theme.dim} wrapMode="none">{`  ${LABELS.name.padEnd(7)}${id}`}</text>
                return (
                  <box key={fl} flexDirection="column" flexShrink={0}>
                    <box flexDirection="row" height={1} flexShrink={0}>
                      <text fg={typing ? theme.accent : rowFg("name")} bg={typing ? undefined : rowBg("name")} wrapMode="none">{`${mark("name")} ${LABELS.name.padEnd(7)}`}</text>
                      {typing ? (
                        <>
                          <text fg={theme.dim} wrapMode="none">{prefix}</text>
                          <input
                            value={form.suffix}
                            focused
                            width={40}
                            placeholder="name"
                            placeholderColor={theme.dim}
                            textColor={theme.fg}
                            focusedTextColor={theme.fg}
                            backgroundColor={theme.bg}
                            focusedBackgroundColor={theme.bg}
                            cursorColor={theme.accent}
                            onInput={(value: string) => {
                              const next = { ...form, suffix: value }
                              setForm(next)
                              // The name is checked here on every key; only a name that fits goes to the daemon.
                              if (next.suffix && !nameError(prefix, next.suffix)) onDraft(draftOf(next, kinds, false))
                            }}
                            onSubmit={() => {
                              const clean = form.suffix && !nameError(prefix, form.suffix) && !errors.some((e) => e.field === "name" || e.field === "kind")
                              if (clean) setForm({ ...form, mode: "list", field: "brief" })
                            }}
                          />
                          <text fg={theme.accent} wrapMode="none">{"  editing"}</text>
                        </>
                      ) : (
                        <text fg={rowFg("name")} bg={rowBg("name")} wrapMode="none">{form.suffix ? id : "(not named yet)"}</text>
                      )}
                    </box>
                    {note("name")}
                  </box>
                )
              }
              if (fl === "focus" && form.mode === "focus") {
                return (
                  <box key={fl} flexDirection="column" flexShrink={0}>
                    <box flexDirection="row" height={1} flexShrink={0}>
                      <text fg={theme.accent} wrapMode="none">{`${mark("focus")} ${LABELS.focus.padEnd(7)}`}</text>
                      <input
                        value={form.focus}
                        focused
                        width={Math.max(10, Math.min(64, width - 2 - 9 - 9 - 4))}
                        placeholder="e.g. frontend: React/TS, UI"
                        placeholderColor={theme.dim}
                        textColor={theme.fg}
                        focusedTextColor={theme.fg}
                        backgroundColor={theme.bg}
                        focusedBackgroundColor={theme.bg}
                        cursorColor={theme.accent}
                        onInput={(value: string) => setForm({ ...form, focus: value })}
                        onSubmit={() => { onDraft(draftOf(form, kinds, false)); setForm({ ...form, mode: "list", field: "brief" }) }}
                      />
                      <text fg={theme.accent} wrapMode="none">{"  editing"}</text>
                    </box>
                    {note("focus")}
                  </box>
                )
              }
              if (fl === "save") {
                return (
                  <box key={fl} flexDirection="column" flexShrink={0}>
                    <text fg={stop.length ? theme.dim : rowFg("save")} bg={stop.length ? undefined : rowBg("save")} wrapMode="none">{`${mark("save")} ${LABELS.save}${stop.length ? `  (${stop[0]})` : ""}`}</text>
                  </box>
                )
              }
              return (
                <box key={fl} flexDirection="column" flexShrink={0}>
                  <text fg={rowFg(fl)} bg={rowBg(fl)} wrapMode="none">{rowText(fl)}</text>
                  {note(fl)}
                </box>
              )
            })}
          </box>
          <text fg={theme.dim} wrapMode="none">{formHint(form.mode, form.field, stop.length > 0)}</text>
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

/** Enter makes a new line in the brief; Esc (the panel's key handler) closes the editor and keeps the text. */
const BRIEF_KEYS = [
  { name: "return", action: "newline" as const },
  { name: "enter", action: "newline" as const },
  { name: "j", ctrl: true, action: "newline" as const },
  { name: "home", action: "line-home" as const },
  { name: "end", action: "line-end" as const },
  { name: "z", ctrl: true, action: "undo" as const },
]

