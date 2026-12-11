// /ultra in the web GUI is read-only: a chip that names the chat's preset, and a reply that
// points to the terminal. The chip shows only while the snapshot carries `ultra`.

export const ULTRA_WEB_REPLY = '/ultra opens in the terminal (koma).'

/** Display name of a preset id; an unknown id is shown as sent, capitalised. */
export function ultraPresetLabel(preset: string): string {
  switch (preset) {
    case 'casual':
      return 'Casual'
    case 'ultracode':
      return 'Ultracode'
    case 'security':
      return 'Security'
    default:
      return preset ? preset.charAt(0).toUpperCase() + preset.slice(1) : preset
  }
}

/** True for a composer line that is the /ultra command (bare or with arguments). */
export function isUltraCommand(text: string): boolean {
  return /^\/ultra(\s|$)/.test(text.trim())
}

/** True when the composer must answer `/ultra` itself: the line is the command and nothing is
 *  staged. Otherwise it is a normal message. */
export function shouldInterceptUltra(text: string, stagedPaste: boolean): boolean {
  return !stagedPaste && isUltraCommand(text)
}
