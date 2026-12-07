/**
 * Environment for processes the client spawns. The launcher starts the client with
 * NODE_ENV=production (React's production build) and records the user's own value in
 * KOMA_PARENT_NODE_ENV (empty when unset). Children must see the user's value, never ours.
 * The launcher also sets client-only runtime options (BUN_JSC_*) and lists the names it
 * added in KOMA_CLIENT_ONLY_ENV (comma-separated). Those names and the marker are removed,
 * so the user's own commands run with the runtime's defaults; a BUN_JSC_* the user set
 * themselves is not listed and passes through. `extra` wins over all of this.
 * Bun.spawn ignores deletes on process.env, so every spawn passes this explicitly.
 */
export function childEnv(
  extra?: Record<string, string>,
  env: Record<string, string | undefined> = process.env,
): Record<string, string> {
  const out: Record<string, string> = {}
  for (const [key, value] of Object.entries(env)) if (value !== undefined) out[key] = value
  if ("KOMA_PARENT_NODE_ENV" in out) {
    const parent = out.KOMA_PARENT_NODE_ENV
    delete out.KOMA_PARENT_NODE_ENV
    if (parent) out.NODE_ENV = parent
    else delete out.NODE_ENV
  }
  if ("KOMA_CLIENT_ONLY_ENV" in out) {
    for (const name of out.KOMA_CLIENT_ONLY_ENV.split(",")) if (name) delete out[name]
    delete out.KOMA_CLIENT_ONLY_ENV
  }
  if (extra) Object.assign(out, extra)
  return out
}
