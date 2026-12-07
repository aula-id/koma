/**
 * Environment for processes the client spawns. The launcher starts the client with
 * NODE_ENV=production (React's production build) and records the user's own value in
 * KOMA_PARENT_NODE_ENV (empty when unset). Children must see the user's value, never ours.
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
  if (extra) Object.assign(out, extra)
  return out
}
