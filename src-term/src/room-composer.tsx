import { useEffect, useRef, useState, type ReactNode } from "react"
import type { TextareaAction, TextareaRenderable } from "@opentui/core"
import { useKeyboard, useRenderer, useTerminalDimensions } from "@opentui/react"
import { AttachmentPile, COMPOSER_KEYS, PALETTE_KEYS, Tips, promptMark } from "./chat.tsx"
import type { Attachment } from "./protocol.ts"
import type { Theme } from "./theme.ts"
import { clip } from "./room-status.ts"
import { setCaretChar } from "./caret.ts"
import { useTips } from "./tips-setting.ts"

/** Width of `Koma | ` before the room's label. The whole label is this plus the label's own width (18 for `secure room`). */
const HEAD_PREFIX = 7

export const ROOM_TIPS = [
  "Message the Chief. It does quick work itself and hands long jobs to the specialists",
  "@red talks to a specialist directly",
  "!pwd runs a shell command right away, without the model",
  "Shift+Enter or Ctrl+J starts a new line",
  "Ctrl+V pastes an image from the clipboard; a long paste or an image path becomes a chip",
  "Every specialist you tag, and every lane the Chief starts, sees the images you send",
  "Tab completes a command or a name",
  "/status shows every lane, /shelf the findings, /trajectory the goals",
  "/model picks the model of each minion's lane",
  "Ctrl+C or Esc stops what is being said; /leave goes back to the chat",
  "/stop red or /stop all cuts off the work",
  "Esc twice clears the draft; Up on the empty box brings it back",
]

type Keys = { name: string; action: TextareaAction; ctrl?: boolean; shift?: boolean; meta?: boolean }[]

const PLAIN_KEYS = COMPOSER_KEYS as Keys
const POPUP_KEYS = [...COMPOSER_KEYS, ...PALETTE_KEYS] as Keys

/**
 * The secure room's composer. It matches the coding chat's: a box that grows with the
 * draft, the Koma row above it with a status on the right, the tips line, and the
 * suggestion popup in the slot flush above the box. The draft lives in the screen.
 */
export function RoomComposer({
  theme,
  draft,
  onDraft,
  onSubmit,
  focused,
  ready,
  status,
  popup,
  popupOpen,
  placeholder,
  inserted = null,
  onInserted = () => {},
  onPaste = () => {},
  onPasteImage = () => {},
  footer = null,
  hint = null,
  head = "secure room",
  title = " secure ",
  tips = ROOM_TIPS,
  forceTips = false,
}: {
  theme: Theme
  draft: string
  onDraft: (text: string) => void
  onSubmit: () => void
  focused: boolean
  ready: boolean
  status: { text: string; color: string }
  popup?: ReactNode
  popupOpen: boolean
  placeholder: string
  /** Text the daemon says to put at the caret: a marker for a pasted image or a long paste. */
  inserted?: { id: number; text: string } | null
  /** Called once the text is in the box, so the owner can drop it and a remount never inserts it again. */
  onInserted?: (id: number) => void
  onPaste?: (text: string) => void
  onPasteImage?: () => void
  /** One row under the box, such as who is thinking. */
  footer?: ReactNode
  /** A message that needs the whole row (an unknown command, a refused paste). */
  hint?: { text: string; color: string } | null
  /** The words after `Koma | `, and the box title. The security room's are the defaults. */
  head?: string
  title?: string
  tips?: string[]
  /** Show the tips line whatever `/tips` says: the shipping security room has no `/tips`. */
  forceTips?: boolean
}) {
  const { height, width } = useTerminalDimensions()
  const renderer = useRenderer()
  // Off by default: with no tips and no message, the row is not there at all.
  const tipsSetting = useTips()
  const showTips = forceTips || tipsSetting
  const area = useRef<TextareaRenderable | null>(null)
  const [lines, setLines] = useState(Math.max(1, draft.split("\n").length))
  const [wrapped, setWrapped] = useState(1)
  const innerCap = Math.max(1, Math.floor(height / 2) - 2)
  const boxHeight = Math.min(innerCap, Math.max(1, lines, wrapped)) + 2

  // The screen owns the draft. When it differs from the box (a completion, a send, Esc Esc),
  // show it: an empty draft after a send always clears the box. While typing the box is the
  // source (onContentChange -> onDraft), so the effect sees the same text and does nothing.
  // The textarea keeps the handlers it was first given, so they reach the latest props by ref.
  const submitRef = useRef(onSubmit)
  submitRef.current = onSubmit
  const draftRef = useRef(onDraft)
  draftRef.current = onDraft
  const pasteRef = useRef(onPaste)
  pasteRef.current = onPaste
  // The daemon decides what a paste becomes; the marker or text lands where the caret is.
  const lastInserted = useRef(0)
  const insertedRef = useRef(onInserted)
  insertedRef.current = onInserted
  useEffect(() => {
    if (!inserted || inserted.id === lastInserted.current) return
    lastInserted.current = inserted.id
    area.current?.insertText(inserted.text)
    insertedRef.current(inserted.id)
  }, [inserted])
  useKeyboard((key) => {
    if (key.eventType === "release" || !focused) return
    if (key.ctrl && key.name === "v") {
      key.preventDefault()
      onPasteImage()
    }
  })
  const chips = attachmentsIn(draft)
  // What the box reported and the screen has not handed back yet, oldest first. A draft found
  // in it with newer reports behind it is the screen catching up with typing: not a change to show.
  const pending = useRef<string[]>([])
  useEffect(() => {
    const current = area.current
    if (!current) return
    const queue = pending.current
    const seen = queue.lastIndexOf(draft)
    if (seen >= 0) {
      queue.splice(0, seen + 1)
      if (queue.length > 0) return
    } else {
      queue.length = 0
    }
    if (current.plainText === draft) return
    current.setText(draft)
    queue.length = 0
    setCaretChar(current, Infinity)
    setLines(Math.max(1, draft.split("\n").length))
  }, [draft])

  useEffect(() => {
    const read = () => {
      const count = Math.max(1, area.current?.editorView.getTotalVirtualLineCount() ?? 1)
      setLines((previous) => previous === count ? previous : count)
    }
    renderer.on("frame", read)
    return () => { renderer.off("frame", read) }
  }, [renderer])
  useEffect(() => {
    const count = Math.max(1, area.current?.virtualLineCount ?? 1)
    setWrapped((current) => current === count ? current : count)
  }, [draft, width])

  // The terminal width less the app's own padding, the row's padding, the label and the gap.
  const headRoom = width - 4 - 2 - (HEAD_PREFIX + [...head].length) - 1
  const keys = popupOpen ? POPUP_KEYS : PLAIN_KEYS
  return (
    <box flexDirection="column" flexShrink={0}>
      <box flexDirection="row" paddingLeft={1} paddingRight={1}>
        <text flexShrink={0}>
          <span fg={theme.fg}>Koma</span>
          <span fg={theme.dim}> | </span>
          <span fg={theme.accent}>{head}</span>
        </text>
        <box width={1} flexShrink={0} />
        <box flexGrow={1} flexShrink={1} minWidth={0} overflow="hidden" flexDirection="row" justifyContent="flex-end">
          <text fg={status.color} wrapMode="none">{headRoom > 0 ? clip(status.text, headRoom) : ""}</text>
        </box>
      </box>
      {hint ? <box height={1} flexShrink={0} paddingLeft={1} paddingRight={1}><text fg={hint.color} wrapMode="none">{clip(hint.text, Math.max(1, width - 6))}</text></box> : showTips ? <Tips theme={theme} width={width} tips={tips} /> : null}
      {chips.length ? <box flexShrink={0} paddingLeft={1} paddingRight={1}><AttachmentPile attachments={chips} theme={theme} /></box> : null}
      <box flexDirection="column" flexShrink={0}>{popup}</box>
      <box height={boxHeight} flexShrink={0}>
        <box
          border
          borderStyle="rounded"
          borderColor={focused && ready ? theme.accent : theme.dim}
          title={title}
          titleAlignment="right"
          titleColor={theme.accent}
          flexGrow={1}
          flexDirection="row"
          paddingLeft={0}
          paddingRight={2}
        >
          <text fg={theme.accent}>{`${promptMark(draft)} `}</text>
          <textarea
            ref={area}
            flexGrow={1}
            flexBasis={0}
            minWidth={0}
            focused={focused}
            wrapMode="word"
            {...{ focusable: true }}
            initialValue={draft}
            placeholder={placeholder}
            placeholderColor={theme.dim}
            textColor={theme.fg}
            focusedTextColor={theme.fg}
            backgroundColor={theme.bg}
            focusedBackgroundColor={theme.bg}
            cursorColor={theme.accent}
            keyBindings={keys}
            onContentChange={() => {
              const text = area.current?.plainText ?? ""
              pending.current.push(text)
              if (pending.current.length > 64) pending.current.shift()
              draftRef.current(text)
            }}
            onPaste={(event) => {
              event.preventDefault()
              if (!focused) return
              pasteRef.current(new TextDecoder().decode(event.bytes))
            }}
            onSubmit={() => {
              submitRef.current()
            }}
          />
        </box>
      </box>
      <box height={1} flexShrink={0} paddingLeft={2}>{footer}</box>
      <box height={1} flexShrink={0} />
    </box>
  )
}

/** The chips for the markers in a draft, the way the chat shows its staged attachments. */
export function attachmentsIn(draft: string): Attachment[] {
  const found: Attachment[] = []
  for (const match of draft.matchAll(/\[(Image|Pasted Text) #(\d+)\]/g)) {
    const kind = match[1] === "Image" ? "image" : "pasted_text"
    const marker_n = Number(match[2])
    if (!found.some((a) => a.kind === kind && a.marker_n === marker_n)) found.push({ kind, marker_n, label: "", rel_path: "" } as Attachment)
  }
  return found
}
