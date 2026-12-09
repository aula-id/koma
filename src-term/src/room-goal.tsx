import { useEffect, useMemo, useRef, useState } from "react"
import { useKeyboard } from "@opentui/react"
import type { Theme } from "./theme.ts"
import type { GoalPreview } from "./room-link.ts"
import { ConfirmOverlay } from "./room-overlay.tsx"
import { draftOf, editRows, EDIT_KEYS, goalSpec, toggleScope, type GoalDraft } from "./room-goal.ts"
import type { OverlaySpec } from "./room-overlay.ts"

/**
 * The goal overlay (spec section 2): a full-width confirm above the composer, prefilled by the chief or by `/target`.
 * `y` is the only way to set a goal; Enter, Esc and No send a decline. `e` edits the branch and the repos, and
 * leaving the editor asks the daemon for a fresh preview.
 */
export function GoalOverlay({ theme, preview, onDraft, onAnswer }: {
  theme: Theme
  preview: GoalPreview
  /** Leaving the editor: ask for a fresh preview of this branch and these repos. */
  onDraft: (branch: string, scope: string[]) => void
  onAnswer: (yes: boolean) => void
}) {
  const [editing, setEditing] = useState(false)
  const [draft, setDraft] = useState<GoalDraft>(() => draftOf(preview))
  const [at, setAt] = useState(0)
  const draftRef = useRef(draft)
  draftRef.current = draft
  // A fresh preview (from the daemon) is the new starting point of the next edit.
  useEffect(() => { if (!editing) setDraft(draftOf(preview)) }, [preview, editing])
  const spec: OverlaySpec = useMemo(() => {
    const base = goalSpec(preview)
    return editing ? { ...base, keys: EDIT_KEYS } : base
  }, [preview, editing])
  const done = () => {
    setEditing(false)
    setAt(0)
    onDraft(draftRef.current.branch, draftRef.current.scope)
  }
  useKeyboard((key) => {
    if (key.eventType === "release" || key.ctrl || key.meta) return
    if (!editing) {
      if (key.name === "e") { setEditing(true); setAt(0) }
      return
    }
    if (key.name === "escape") return done()
    if (key.name === "up") return setAt((v) => Math.max(0, v - 1))
    if (key.name === "down") return setAt((v) => Math.min(preview.available.length, v + 1))
    if (at === 0) return
    if (key.name === "return" || key.name === "enter") return done()
    if (key.name === "space" || key.sequence === " ") {
      const repo = preview.available[at - 1]?.repo
      if (repo) setDraft((d) => ({ ...d, scope: toggleScope(d.scope, repo, preview.available) }))
    }
  })
  const rows = editing ? editRows(preview, draft, at) : []
  return (
    <ConfirmOverlay theme={theme} spec={spec} onAnswer={onAnswer} active={!editing} extra={editing ? rows.length : 0}>
      {editing ? (
        <box flexDirection="column" flexShrink={0}>
          <text> </text>
          {rows.map((row, i) => i === 0 ? (
            <box key="branch" flexDirection="row" height={1}>
              <text fg={row.on ? theme.accent : theme.fg} wrapMode="none">{`${row.on ? "▸" : " "} Branch  `}</text>
              <input
                value={draft.branch}
                focused={at === 0}
                width={32}
                placeholder="feat/my-work"
                placeholderColor={theme.dim}
                textColor={theme.fg}
                focusedTextColor={theme.fg}
                backgroundColor={theme.bg}
                focusedBackgroundColor={theme.bg}
                cursorColor={theme.accent}
                onInput={(value: string) => setDraft((d) => ({ ...d, branch: value }))}
                onSubmit={done}
              />
            </box>
          ) : <text key={i} fg={row.on ? theme.accent : theme.fg} wrapMode="none">{row.text}</text>)}
        </box>
      ) : null}
    </ConfirmOverlay>
  )
}
