import { useRenderer } from "@opentui/react"
import { useLayoutEffect, useRef } from "react"
import type { Theme } from "./theme.ts"

export const MIN_COLUMNS = 50

export function isCtrlC(key: { name?: string; ctrl?: boolean; sequence?: string }): boolean {
  return (key.ctrl && key.name === "c") || key.sequence === "\u0003" || key.name === "ctrl+c"
}

/** Only `q` and Ctrl+C leave from the cover; Enter, Esc and everything else are swallowed. */
export function coverLeaves(key: { name?: string; ctrl?: boolean; sequence?: string }): boolean {
  return key.name === "q" || isCtrlC(key)
}

/**
 * While the terminal is too narrow the screen underneath stays mounted but must not see keys.
 * The listener registers in a layout effect so it runs before every child listener.
 */
export function useTooSmallGuard(tooSmall: boolean, leave: () => void) {
  const renderer = useRenderer()
  const state = useRef({ tooSmall, leave })
  state.current = { tooSmall, leave }
  useLayoutEffect(() => {
    const handler = (key: { eventType?: string; name?: string; ctrl?: boolean; sequence?: string; preventDefault(): void; stopPropagation(): void }) => {
      if (!state.current.tooSmall) return
      key.preventDefault()
      key.stopPropagation()
      if (key.eventType === "release") return
      if (coverLeaves(key)) state.current.leave()
    }
    renderer.keyInput.on("keypress", handler as never)
    return () => { renderer.keyInput.off("keypress", handler as never) }
  }, [renderer])
}

export function TooNarrow({ theme, width }: { theme: Theme; width: number }) {
  return (
    <box position="absolute" top={0} left={0} width="100%" height="100%" zIndex={1000} flexDirection="column" justifyContent="center" alignItems="center" backgroundColor={theme.bg} gap={1}>
      <text fg={theme.error}>Terminal too small</text>
      <text fg={theme.fg}>{`${width} columns`}</text>
      <text fg={theme.dim}>need 50</text>
      <text fg={theme.fg}>Resize if you can</text>
      <text fg={theme.dim}>q  ctrl+c</text>
    </box>
  )
}
