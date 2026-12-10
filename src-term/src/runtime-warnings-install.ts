import { installRuntimeWarnings } from "./runtime-warnings.ts"
// Imported before anything that can warn, so no warning is ever written over the screen.
installRuntimeWarnings()
