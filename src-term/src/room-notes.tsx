import { useEffect, useState } from "react"
import { useKeyboard, useTerminalDimensions } from "@opentui/react"
import type { Theme } from "./theme.ts"
import { Choice } from "./chat.tsx"
import { Action, Panel } from "./modes/bits.tsx"
import { paletteWindow } from "./palette.ts"
import { Confirm } from "./ultra-pick.tsx"
import type { NoteRow } from "./room-link.ts"
import { deleteCopy, filterNotes, nextKind, noteLine, type KindFilter } from "./room-notes.ts"

type Stage = { at: "list" } | { at: "detail"; key: string } | { at: "delete"; key: string; back: "list" | "detail" }

/**
 * `/shelf` in casual and ultracode: the team's notes. Type to search, Tab picks a kind, Enter opens
 * a note, Ctrl+X (or `d` inside a note) asks before it deletes. Esc steps back, then closes.
 */
export function NotesPanel({ theme, notes, onRefresh, onDelete, onBack, preset }: {
  theme: Theme
  /** Null until the daemon answers. */
  notes: NoteRow[] | null
  onRefresh: () => void
  onDelete: (key: string) => void
  onBack: () => void
  preset: string
}) {
  const { height, width } = useTerminalDimensions()
  const [query, setQuery] = useState("")
  const [kind, setKind] = useState<KindFilter>("")
  const [at, setAt] = useState(0)
  const [stage, setStage] = useState<Stage>({ at: "list" })
  useEffect(() => { onRefresh() }, [])
  const all = notes ?? []
  const rows = filterNotes(all, query, kind)
  const selected = Math.min(at, Math.max(0, rows.length - 1))
  const visible = Math.max(3, height - 13)
  const start = paletteWindow(0, selected, rows.length, visible)
  const open = stage.at === "detail" || stage.at === "delete" ? all.find((n) => n.key === stage.key) : undefined
  // A note that was deleted (or never arrived) leaves the detail and the confirm.
  useEffect(() => {
    if (stage.at !== "list" && !open) setStage({ at: "list" })
  }, [stage, open])
  useKeyboard((key) => {
    if (key.eventType === "release") return
    if (stage.at === "delete") return
    if (stage.at === "detail") {
      if (key.name === "escape" || key.name === "left" || key.name === "backspace" || key.name === "q") return setStage({ at: "list" })
      if (key.name === "d" || key.name === "delete") return setStage({ at: "delete", key: stage.key, back: "detail" })
      return
    }
    if (key.name === "escape") return query || kind ? (setQuery(""), setKind(""), setAt(0)) : onBack()
    if (key.name === "tab") return (setKind(nextKind(kind)), setAt(0))
    if (key.name === "up") return setAt(Math.max(0, selected - 1))
    if (key.name === "down") return setAt(Math.min(Math.max(0, rows.length - 1), selected + 1))
    if (key.name === "pageup") return setAt(Math.max(0, selected - visible + 1))
    if (key.name === "pagedown") return setAt(Math.min(Math.max(0, rows.length - 1), selected + visible - 1))
    // The search box has focus: Delete and Ctrl+D edit its text, so a note is deleted with Ctrl+X.
    if (key.ctrl && key.name === "x") {
      const row = rows[selected]
      if (row) setStage({ at: "delete", key: row.key, back: "list" })
    }
  })

  if (stage.at === "delete" && open) {
    const copy = deleteCopy(open)
    return (
      <Confirm
        theme={theme} title={copy.title} lines={copy.lines} no={copy.no} yes={copy.yes} hint="Enter = No · y = Yes · Esc = No"
        onAnswer={(yes) => {
          if (yes) onDelete(open.key)
          setStage(yes ? { at: "list" } : stage.back === "detail" ? { at: "detail", key: open.key } : { at: "list" })
        }}
      />
    )
  }

  const lead = `Koma | ultra · ${preset} · shelf`
  const header = (
    <box flexDirection="row" justifyContent="space-between" flexShrink={0}>
      <text wrapMode="none"><span fg={theme.fg}>Koma</span><span fg={theme.dim}> | </span><span fg={theme.accent}>{lead.slice("Koma | ".length)}</span></text>
      <Action label={stage.at === "detail" ? "Back (esc)" : "Close (esc)"} theme={theme} plain onPress={() => (stage.at === "detail" ? setStage({ at: "list" }) : onBack())} />
    </box>
  )

  if (stage.at === "detail" && open) {
    return (
      <box flexDirection="column" flexGrow={1} backgroundColor={theme.bg} paddingTop={1} paddingBottom={1}>
        {header}
        <box flexDirection="column" flexGrow={1} flexBasis={0} minHeight={0} paddingTop={1}>
          <Panel title={`${open.kind} · ${open.key}`} hot={false} theme={theme} status={`${open.author ? `by ${open.author} · ` : ""}rev ${open.revision}`}>
            <box flexDirection="column" paddingLeft={1} paddingRight={1}>
              <text fg={theme.accent} wrapMode="word">{open.title}</text>
              <text fg={theme.fg} wrapMode="word">{`\n${open.body}`}</text>
              {open.files.length ? <text fg={theme.dim} wrapMode="word">{`\nfiles: ${open.files.join(", ")}`}</text> : null}
            </box>
          </Panel>
        </box>
        <text fg={theme.dim} wrapMode="none">{" esc back · d delete this note"}</text>
      </box>
    )
  }

  return (
    <box flexDirection="column" flexGrow={1} backgroundColor={theme.bg} paddingTop={1} paddingBottom={1}>
      {header}
      <box flexDirection="column" flexShrink={0} paddingTop={1}>
        <box height={3} flexShrink={0} border borderStyle="rounded" borderColor={theme.accent} title=" Search " titleColor={theme.accent}>
          <input
            value={query}
            focused
            placeholder="Words from a title, note or file"
            placeholderColor={theme.dim}
            textColor={theme.fg}
            focusedTextColor={theme.fg}
            backgroundColor={theme.bg}
            focusedBackgroundColor={theme.bg}
            cursorColor={theme.accent}
            onInput={(value: string) => { setQuery(value); setAt(0) }}
            onSubmit={() => { const row = rows[selected]; if (row) setStage({ at: "detail", key: row.key }) }}
          />
        </box>
      </box>
      <box flexDirection="column" flexGrow={1} flexBasis={0} minHeight={0}>
        <Panel title={`shelf${kind ? ` · ${kind}` : ""}`} hot={false} theme={theme} status={notes ? `${rows.length} of ${all.length} note${all.length === 1 ? "" : "s"}${rows.length > visible ? ` · ${start + 1}-${start + Math.min(visible, rows.length - start)}` : ""}` : "loading…"}>
          {rows.length === 0
            ? <text fg={theme.dim} paddingLeft={1}>{!notes ? "Loading…" : all.length === 0 ? "No notes yet. The coders post patterns, contracts, decisions and gotchas here as they work." : "Nothing matches."}</text>
            : rows.slice(start, start + visible).map((row, index) => (
                <Choice key={row.key} label={noteLine(row, Math.max(20, width - 8))} detail="" theme={theme} selected={start + index === selected} onPress={() => { setAt(start + index); setStage({ at: "detail", key: row.key }) }} />
              ))}
        </Panel>
      </box>
      <text fg={theme.dim} wrapMode="none">{" type to search · tab kind · up/down move · enter opens · ctrl+x delete · esc back"}</text>
    </box>
  )
}
