import { setTips, forgetTips } from "./tips-setting.ts"

/** Show or hide the tips line for the test that calls this. The returned function puts the default (off) back. */
export function withTips(on: boolean): () => void {
  setTips(on)
  return () => { setTips(false); forgetTips() }
}
