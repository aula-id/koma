import { tmpdir } from "node:os"
import { join } from "node:path"
import { afterAll, expect, test } from "bun:test"
import { act, useMemo, useState } from "react"
import { useRenderer } from "@opentui/react"
import { CodeRenderable, SyntaxStyle, rgbToHex, type Renderable } from "@opentui/core"
import { testRender } from "@opentui/react/test-utils"
import { MarkdownBody } from "./chat.tsx"
import { releaseSyntaxClient, syntaxClient, syntaxClientStarted, syntaxGeneration, syntaxStyles } from "./syntax.ts"
import { PALETTE_NAMES, themeFor } from "./theme.ts"
import { writeFileSync } from "node:fs"
const frames: string[] = []
function Body({content, palette="dark", streaming=false}: {content:string;palette?:string;streaming?:boolean}) {
  const renderer=useRenderer(), theme=themeFor(palette)
  const style=useMemo(()=>SyntaxStyle.fromStyles(syntaxStyles(theme),renderer.nativeScene),[renderer,palette])
  return <box flexDirection="column" backgroundColor={theme.bg}><MarkdownBody content={content} fg={theme.fg} syntaxStyle={style} streaming={streaming}/></box>
}
const examples = {
  python: 'def hello(name):\n    # Unicode 猫\n    return "`hello`" + name + str(42)',
  rust: 'fn main() {\n    // Unicode 猫\n    let value = "`hello`";\n    println!("{}", 42);\n}',
  javascript: 'function hello(name) {\n    // Unicode 猫\n    return "`hello`" + name + 42;\n}',
  typescript: 'function hello(name: string): string {\n    // Unicode 猫\n    return "`hello`" + name + 42;\n}',
}
test("bundled parsers and aliases highlight offline",async()=>{
  const original=globalThis.fetch
  globalThis.fetch=(()=>{throw Error("network unavailable")}) as unknown as typeof fetch
  try {
    await syntaxClient().initialize()
    for(const [language,content] of Object.entries(examples)) {
      for(const alias of [language, ...({python:["py","python3"],rust:["rs"],javascript:["js"],typescript:["ts"]}[language]??[])]) {
        const result=await syntaxClient().highlightOnce(content,alias)
        expect(result.error).toBeUndefined()
        expect(result.highlights?.some(h=>h[2].startsWith("keyword"))).toBe(true)
      }
    }
  } finally {globalThis.fetch=original}
})
for (const [width,height] of [[50,24],[80,18],[100,40],[160,45]]) {
  for (const palette of PALETTE_NAMES) test(`native syntax spans and square code borders / ${palette} / ${width}×${height}`,async()=>{
    for (const [language, code] of Object.entries(examples)) {
    const content='```'+language+'\n'+code+'\n```'
    const view=await testRender(<Body content={content} palette={palette}/>,{width,height})
    try {
      await act(async()=>{await view.waitForVisualIdle()})
      await act(async()=>{
        const wait = async (node: Renderable): Promise<void> => {
          if (node instanceof CodeRenderable) await node.highlightingDone
          await Promise.all(node.getChildren().map(wait))
        }
        await wait(view.renderer.root)
        await view.waitForVisualIdle()
      })
      const frame=view.captureCharFrame()
      frames.push(`${palette} ${language} ${width}×${height}\n${frame}`)
      expect(frame).toContain("┌"); expect(frame).toContain("└"); expect(frame).toContain("┘")
      expect(frame).toContain(language); expect(frame).toContain("`hello`")
      const word=language === "python" ? "def" : language === "rust" ? "fn" : "function"
      const keyword=view.captureSpans().lines.flatMap(l=>l.spans).find(s=>s.text.includes(word))
      const label=view.captureSpans().lines.flatMap(l=>l.spans).find(s=>s.text.includes(language))!
      expect(rgbToHex(label.fg)).toBe(themeFor(palette).fg)
      expect(keyword).toBeDefined()
      expect(rgbToHex(keyword!.fg)).toBe(themeFor(palette).accent)
    } finally {await act(async()=>{await view.dispose()})}
    }
  })
}
test("code tokens preserve indentation, empty/unknown blocks, long Unicode lines and streaming fences",async()=>{
  const content='    indented `literal`\n      more 猫\n\n```unknown\n'+ '猫'.repeat(120)+'\n```\n\n```\n```\n\n```python\ndef hello():\n    return "``` literal"'
  let complete = () => {}
  function Streaming() {
    const [done,setDone] = useState(false)
    complete=()=>setDone(true)
    return <Body content={content+(done ? "\n```" : "")} streaming={!done}/>
  }
  const view=await testRender(<Streaming/>,{width:50,height:40})
  try {
    // A streamed fence paints once highlighted. Every disposed renderer destroys
    // the shared highlighter, so wait for the highlight instead of racing a cold worker.
    await settle(view)
    const before=view.captureCharFrame()
    expect(before).toContain("indented `literal`")
    expect(before).toContain('return "``` literal"')
    await act(async()=>{complete();view.resize(80,40);await view.waitForVisualIdle()})
    await act(async()=>{await view.waitForVisualIdle()})
    const after=view.captureCharFrame(); frames.push(`edge cases 80×40\n${after}`)
    expect(after).toContain("unknown")
    expect(after).toContain('return "``` literal"'); expect(after).toContain("┘")
    const contents:string[]=[]
    const collect=(node:Renderable)=>{if(node instanceof CodeRenderable) contents.push(node.content);node.getChildren().forEach(collect)}
    collect(view.renderer.root)
    expect(contents).toContain('indented `literal`\n  more 猫')
    expect(contents).toContain('猫'.repeat(120))
    expect(contents).toContain("")
    expect(contents).toContain('def hello():\n    return "``` literal"')
  } finally {await act(async()=>{await view.dispose()})}
})
async function settle(view: Awaited<ReturnType<typeof testRender>>) {
  await act(async()=>{await view.waitForVisualIdle()})
  await act(async()=>{
    const wait = async (node: Renderable): Promise<void> => {
      if (node instanceof CodeRenderable) await node.highlightingDone
      await Promise.all(node.getChildren().map(wait))
    }
    await wait(view.renderer.root)
    await view.waitForVisualIdle()
  })
}
test("a released highlighter leaves settled markdown styled and restarts for new content",async()=>{
  let setContent=(_:string)=>{}, setPalette=(_:string)=>{}
  function Live() {
    const [content,set]=useState('```python\n'+examples.python+'\n```'), [palette,setP]=useState("dark")
    setContent=set; setPalette=setP
    return <Body content={content} palette={palette}/>
  }
  const view=await testRender(<Live/>,{width:80,height:24})
  const spans=()=>view.captureSpans().lines.flatMap(l=>l.spans)
  try {
    await settle(view)
    const accent=themeFor("dark").accent
    expect(rgbToHex(spans().find(s=>s.text.includes("def"))!.fg)).toBe(accent)
    const before=syntaxGeneration()
    expect(syntaxClientStarted()).toBe(true)
    await act(async()=>{expect(await releaseSyntaxClient()).toBe(true)})
    expect(syntaxClientStarted()).toBe(false)
    expect(syntaxGeneration()).toBe(before+1)
    // Resize and repaint without a content change: still styled, no new worker.
    await act(async()=>{view.resize(70,24);await view.waitForVisualIdle()})
    await settle(view)
    expect(rgbToHex(spans().find(s=>s.text.includes("def"))!.fg)).toBe(accent)
    expect(syntaxClientStarted()).toBe(false)
    // New content highlights through a fresh worker.
    await act(async()=>{setContent('```rust\n'+examples.rust+'\n```')})
    await settle(view)
    expect(syntaxClientStarted()).toBe(true)
    expect(rgbToHex(spans().find(s=>s.text.includes("fn"))!.fg)).toBe(accent)
    // A theme switch after another release re-highlights in the new palette.
    await act(async()=>{await releaseSyntaxClient()})
    await act(async()=>{setPalette("light")})
    await settle(view)
    const light=themeFor("light").accent
    expect(rgbToHex(spans().find(s=>s.text.includes("fn"))!.fg)).toBe(light)
  } finally {await act(async()=>{await view.dispose()})}
})
test("a streaming body holds the highlighter",async()=>{
  const view=await testRender(<Body content={"# streaming\n\nhello"} streaming/>,{width:60,height:12})
  try {
    await settle(view)
    syntaxClient()
    expect(await releaseSyntaxClient()).toBe(false)
    expect(syntaxClientStarted()).toBe(true)
  } finally {await act(async()=>{await view.dispose()})}
  // Unmounting lets go of the hold.
  syntaxClient()
  expect(await releaseSyntaxClient()).toBe(true)
})
afterAll(()=>{writeFileSync(process.env.KOMA_CODE_PREVIEW_PATH??join(tmpdir(), "koma-code-frames.txt"),frames.join("\n\n"))})

async function paint(content: string, streaming: boolean, width = 80, height = 30) {
  let flip: (value: boolean) => void = () => {}
  function Toggle() {
    const [live, set] = useState(streaming)
    flip = set
    return <Body content={content} streaming={live} />
  }
  const view = await testRender(<Toggle />, { width, height })
  const idle = async () => {
    for (let i = 0; i < 3; i++) await act(async () => { await new Promise((resolve) => setTimeout(resolve, 30)); await view.waitForVisualIdle() })
    await settle(view)
  }
  await idle()
  return { view, idle, rows: () => view.captureCharFrame().split("\n"), settleStream: async () => { await act(async () => { flip(false) }); await idle() } }
}

for (const [width, height] of [[80, 24], [120, 45]] as const) test(`a fence after a list gets the same blank row as the block after it, and no padding rows / ${width}x${height}`, async () => {
  const content = "Callers:\n\n- src/frame.ts:40 - the idle loop\n- src/render.test.ts:9 - the test helper\n\n```rust\nfn settle() {}\n```\n\nDone."
  const p = await paint(content, false, width, height)
  try {
    const rows = p.rows()
    const item = rows.findIndex((row) => row.includes("the test helper"))
    const top = rows.findIndex((row) => row.includes("┌"))
    const bottom = rows.findIndex((row) => row.includes("└"))
    const done = rows.findIndex((row) => row.includes("Done."))
    expect(top).toBe(item + 2)
    expect(rows[item + 1]!.trim()).toBe("")
    // Border, code, border: no empty padding rows inside the frame.
    expect(rows[top + 1]).toContain("fn settle()")
    expect(bottom).toBe(top + 2)
    expect(done).toBe(bottom + 2)
    // A fence that opens the reply takes no blank row above it.
    const first = await paint("```rust\nfn settle() {}\n```", false, width, height)
    try { expect(first.rows()[0]).toContain("┌") } finally { await act(async () => { await first.view.dispose() }) }
  } finally { await act(async () => { await p.view.dispose() }) }
})

test("settling a list and a fence after it changes glyphs, not columns or rows", async () => {
  const content = "Plan:\n\n- first point\n- second point that is long enough to show where it wraps when the row is narrow\n\n1. one\n2. two\n\n```ts\nconst x = 1\n```\n\nDone."
  const p = await paint(content, true, 50, 30)
  try {
    const streamed = p.rows()
    await p.settleStream()
    const settled = p.rows()
    for (const text of ["first point", "second point", "one", "two", "const x = 1", "Done."]) {
      const before = streamed.findIndex((row) => row.includes(text))
      const after = settled.findIndex((row) => row.includes(text))
      expect(before).toBeGreaterThanOrEqual(0)
      expect(after).toBe(before)
      expect(settled[after]!.indexOf(text)).toBe(streamed[before]!.indexOf(text))
    }
  } finally { await act(async () => { await p.view.dispose() }) }
})
