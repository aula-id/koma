import type { StoreGet, StoreSet } from '../api'
import { useComputerPreview } from '../computerPreview'
import type { PushEnvelope } from '../types/envelope'

export function pushComputer(set: StoreSet, get: StoreGet, env: PushEnvelope): boolean {
  switch (env.k) {
      case 'Computer':
        if (env.status.session === get().session.id) {
          useComputerPreview.getState().syncController(env.status)
          set({ computer: env.status, computerError: null })
        }
        break
      case 'ComputerPreview':
        if (env.frame.request.session === get().session.id) window.dispatchEvent(new CustomEvent('koma-computer-preview', { detail: env.frame }))
        break
      case 'ComputerError':
        if (!get().computer?.enabled) useComputerPreview.getState().hide()
        set({ computerError: env.message }); break
      case 'ScreenBrowser':
        // Accept status for this session, or a blank session "stopped" wipe.
        if (!env.status.session || env.status.session === get().session.id) {
          const stated = env.status.session
          const next = stated
            ? { ...env.status, session: stated }
            : { ...env.status, session: get().session.id ?? '' }
          set({
            screenBrowser: next.enabled ? next : { ...next, enabled: false },
            screenBrowserError: null,
          })
          // Hard-clear when disabled so the globe never sticks green on a stale object.
          if (!next.enabled) {
            set({ screenBrowser: { ...next, enabled: false, busy: false, paused: false, window_open: false, tabs: [] } })
          }
        }
        break
      case 'ScreenBrowserError':
        set({ screenBrowserError: env.message }); break
    default:
      return false
  }
  return true
}
