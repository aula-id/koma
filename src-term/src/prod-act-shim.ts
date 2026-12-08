/**
 * Test-only preload for runs under NODE_ENV=production. React's production build has no `act`, and
 * `@opentui/react/test-utils` imports it by name. The room footprint test needs the production
 * build (the app's real footprint), so this gives it a plain pass-through before test-utils loads.
 */
import { createRequire } from "node:module"

const target = createRequire(import.meta.url)("react") as { act?: (callback: () => unknown) => Promise<void> }
if (typeof target.act !== "function") {
  target.act = async (callback) => { await callback() }
}
