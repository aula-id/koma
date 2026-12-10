import { useKoma } from '../store/koma'
import { ultraPresetLabel } from '../lib/ultra'

// Read-only `Ultra · <preset>` chip for a chat whose snapshot carries `ultra`. Renders nothing
// otherwise, which is every chat in a release without the /ultra dev gate.
export function UltraChip() {
  const preset = useKoma((s) => s.session.ultra)
  if (!preset) return null
  return (
    <span
      className="flex-none whitespace-nowrap rounded-md border border-koma-border px-1.5 py-0.5 text-[11px] text-koma-dim"
      title="This chat has an /ultra room. Open it in the terminal (koma)."
      data-testid="ultra-chip"
    >
      Ultra · {ultraPresetLabel(preset)}
    </span>
  )
}
