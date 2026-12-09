import { useKeyboard as useRawKeyboard } from "@opentui/react"
import { createContext, useContext } from "react"

/** True while a page is drawn behind a confirm: the page stays on screen but the keys belong to the confirm. */
export const InertContext = createContext(false)

/** `useKeyboard` for a full page: silent while the page is inert. */
export function useKeyboard(handler: (key: Parameters<Parameters<typeof useRawKeyboard>[0]>[0]) => void): void {
  const inert = useContext(InertContext)
  useRawKeyboard((key) => { if (!inert) handler(key) })
}
