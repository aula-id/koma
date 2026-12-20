import { useEffect, useState } from 'react'
import { Circle, CircleDot } from 'lucide-react'
import { Field, TextInput, Chips, Select, Combobox } from '../form'
import { FormActions } from '../helpers'
import { useKoma } from '../../../store/koma'
import type { Role, Model, RouteEntry } from '../../../types/config'
import { BrailleSpinner } from '../../BrailleSpinner'
import { contextChoices, contextLabel } from '../../../lib/contextWindow'

const ROLE_OPTIONS: { value: Role; label: string }[] = [
  { value: 'main', label: 'main' },
  { value: 'awareness', label: 'awareness' },
  { value: 'safeguard', label: 'safeguard' },
  { value: 'compactor', label: 'compactor' },
  { value: 'planner', label: 'planner' },
]

// The stored route id for an endpoint — the pinned upstream PROVIDER NAME the
// daemon persists on the model (SetModel.route), e.g. "Xiaomi". OpenRouter's
// endpoint `name` is a display LABEL formatted "Provider | model-variant"
// (e.g. "Xiaomi | xiaomi/mimo-v2.5-20260422") — persisting that whole label as
// the pin makes OpenRouter 404 ("No allowed providers are available for the
// selected model"). Prefer `providerName`; fall back to `name` only as a last
// resort when the host omits it.
const routeId = (r: RouteEntry) => r.providerName ?? r.name

// OpenRouter pricing is USD-PER-TOKEN (e.g. "0.0000006"); render it as the more
// familiar USD-per-MILLION-tokens. Returns undefined for missing/non-numeric.
function perMillion(price?: string): string | undefined {
  if (price == null || price === '') return undefined
  const n = Number(price)
  if (!Number.isFinite(n)) return undefined
  const perM = n * 1_000_000
  if (perM === 0) return '0'
  return perM.toFixed(perM < 1 ? 3 : 2).replace(/\.?0+$/, '')
}

function RouteRow({
  label,
  priceIn,
  priceOut,
  uptime,
  selected,
  onClick,
}: {
  label: string
  priceIn?: string
  priceOut?: string
  uptime?: number
  selected: boolean
  onClick: () => void
}) {
  return (
    <button
      type="button"
      onClick={onClick}
      aria-checked={selected}
      role="radio"
      className={`flex w-full items-center gap-2 overflow-hidden rounded px-2 py-1 text-left text-[12px] transition-colors ${
        selected
          ? 'bg-koma-accent/15 text-koma-fg opacity-100'
          : 'text-koma-fg opacity-75 hover:bg-koma-hover hover:opacity-100'
      }`}
    >
      {/* Radio indicator: filled accent dot when selected, hollow ring otherwise. */}
      {selected ? (
        <CircleDot size={13} className="flex-none text-koma-accent" />
      ) : (
        <Circle size={13} className="flex-none opacity-40" />
      )}
      {/* Provider NAME takes priority: full, no truncation. The price/uptime is a
          compact dim suffix that gives up space (ellipsis) when the row is cramped. */}
      <span className="flex-none whitespace-nowrap">{label}</span>
      {(priceIn || uptime !== undefined) && (
        <span className="min-w-0 flex-1 truncate pl-2 text-right text-[10px] text-koma-fg opacity-50">
          {priceIn && priceOut ? `$${priceIn}/$${priceOut}` : ''}
          {uptime !== undefined ? `  ${Math.round(uptime)}%` : ''}
        </span>
      )}
    </button>
  )
}

export function ModelForm({
  draft,
  providerOptions,
  onSave,
  onCancel,
  requireContext = true,
}: {
  draft: Model
  providerOptions: { value: string; label: string }[]
  onSave: (d: Model) => void
  onCancel: () => void
  // Off for onboarding, which may save a model with no context window.
  requireContext?: boolean
}) {
  const [d, setD] = useState(draft)
  const patch = (p: Partial<Model>) => setD((x) => ({ ...x, ...p }))
  const toggleRole = (r: Role) =>
    setD((x) => ({ ...x, roles: x.roles.includes(r) ? x.roles.filter((y) => y !== r) : [...x.roles, r] }))

  const modelList = useKoma((s) => s.modelList)
  const routeList = useKoma((s) => s.routeList)
  const req = useKoma((s) => s.req)
  const modelContexts = useKoma((s) => s.modelContexts)
  // The catalogue's window for a model id, only from THIS provider's reply.
  const reportedFor = (modelId: string): number | undefined =>
    modelContexts.provider === d.provider && Object.hasOwn(modelContexts.lengths, modelId)
      ? modelContexts.lengths[modelId]
      : undefined
  const reported = reportedFor(d.modelId)
  // A different model takes its reported window, or clears the field.
  const pickModel = (modelId: string) =>
    setD((x) => (x.modelId === modelId ? x : { ...x, modelId, contextWindow: reportedFor(modelId) }))
  // The catalogue can answer after the id was typed or the form was opened. An
  // unchanged model keeps what was stored for it.
  useEffect(() => {
    if (reported !== undefined && (d.modelId !== draft.modelId || !d.contextWindow))
      patch({ contextWindow: reported })
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [reported])
  const contextMissing = requireContext && !d.contextWindow
  // Live per-provider model-id catalogue fetch, triggered whenever the
  // provider field changes (replaces DEMO_MODEL_IDS).
  useEffect(() => {
    if (d.provider.trim()) req({ r: 'ListModels', provider: d.provider })
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [d.provider])

  // Route (OpenRouter-style upstream provider picker) only makes sense once a
  // model id + provider are both chosen. `provider` here is a uuid — either a
  // real config provider or an OAuth connection (see ConnectorPanel's
  // providerOptions) — so this no longer special-cases OAuth: a non-OpenRouter
  // provider (API-key or OAuth alike, e.g. xAI's api.x.ai) just gets an empty
  // ListRoutes reply and the section correctly renders "No upstream routes —
  // using Auto" below.
  const showRoute = d.modelId.trim() !== '' && d.provider.trim() !== ''

  // On-demand ROUTE fetch (replaces DEMO_ROUTES): whenever a provider+model_id
  // pair is set, ask the host for the model's live OpenRouter endpoints
  // (debounced; refires on either change). The reply lands in store.routeList
  // echoing the provider+modelId it was fetched for.
  useEffect(() => {
    if (!showRoute) return
    const t = window.setTimeout(() => {
      req({ r: 'ListRoutes', provider: d.provider, modelId: d.modelId })
    }, 250)
    return () => window.clearTimeout(t)
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [d.provider, d.modelId, showRoute])

  // Only trust a reply that matches the CURRENT provider+model_id (a stale reply
  // from a prior selection is ignored). `null` = still loading.
  const routes =
    routeList && routeList.provider === d.provider && routeList.modelId === d.modelId
      ? routeList.routes
      : null
  const routesLoading = showRoute && routes === null
  const selectedRoute = d.route || 'auto'

  return (
    <>
      <div className="flex-1 overflow-auto py-1" data-tour="model-form">
        <Field label="Name">
          <TextInput data-tour="model-name" value={d.name} autoFocus placeholder="e.g. Opus main" onChange={(e) => patch({ name: e.target.value })} />
        </Field>
        <Field label="Provider">
          <div data-tour="model-provider">
          <Select
            value={d.provider}
            options={providerOptions}
            onChange={(v) => patch({ provider: v })}
            placeholder={providerOptions.length ? 'Choose a provider' : 'Add a provider first'}
          />
          </div>
        </Field>
        <Field label="Model id">
          <div data-tour="model-id">
          <Combobox
            value={d.modelId}
            onChange={pickModel}
            options={modelList}
            placeholder="Search or type a model id…"
          />
          </div>
        </Field>
        {showRoute && (
          <Field label="Route">
            <div className="flex flex-col gap-0.5 rounded border border-koma-border p-1">
              {/* "Auto" is always the default row — let OpenRouter route. */}
              <RouteRow
                label="Auto"
                selected={selectedRoute === 'auto'}
                onClick={() => patch({ route: '' })}
              />
              {(() => {
                // Routes pin by provider name only, so same-name variants are one pick — collapse them.
                const seen = new Set<string>()
                const uniqueRoutes = routes?.filter((r) => {
                  const id = routeId(r)
                  if (seen.has(id)) return false
                  seen.add(id)
                  return true
                }) || []

                return routesLoading ? (
                  <div className="flex items-center gap-2 px-2 py-1 text-[11px] text-koma-fg opacity-50">
                    <BrailleSpinner size={12} />
                    Loading routes…
                  </div>
                ) : uniqueRoutes.length > 0 ? (
                  uniqueRoutes.map((r, i) => {
                    const id = routeId(r)
                    return (
                      <RouteRow
                        key={`${id}-${i}`}
                        label={r.providerName}
                        priceIn={perMillion(r.pricePrompt)}
                        priceOut={perMillion(r.priceCompletion)}
                        uptime={r.uptimeLast30m}
                        selected={selectedRoute === id}
                        onClick={() => patch({ route: id })}
                      />
                    )
                  })
                ) : (
                  <div className="px-2 py-1 text-[11px] text-koma-fg opacity-40">
                    No upstream routes — using Auto.
                  </div>
                )
              })()}
            </div>
          </Field>
        )}
        <Field label="Context">
          <div data-tour="model-context">
            <Select
              value={d.contextWindow ? String(d.contextWindow) : ''}
              options={contextChoices(draft.contextWindow, reported, d.contextWindow).map((n) => ({
                value: String(n),
                label: contextLabel(n),
              }))}
              onChange={(v) => patch({ contextWindow: Number(v) })}
              placeholder="Choose a context window"
            />
          </div>
          {contextMissing && <span className="text-[11px] text-koma-fg opacity-55">Choose a context window to save.</span>}
        </Field>
        <Field label="Roles">
          <Chips value={d.roles} options={ROLE_OPTIONS} onToggle={toggleRole} />
        </Field>
        <Field label="Scope">
          <Select
            value={d.scope}
            options={[
              { value: 'global', label: 'Global' },
              { value: 'local', label: 'Local' },
            ]}
            onChange={(v) => patch({ scope: v })}
          />
        </Field>
      </div>
      <FormActions onCancel={onCancel} onSave={() => onSave(d)} saveDisabled={!d.name.trim() || contextMissing} />
    </>
  )
}
