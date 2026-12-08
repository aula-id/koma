import { expect, test } from "bun:test"
import { act, useState } from "react"
import { rgbToHex, type RGBA } from "@opentui/core"
import { testRender } from "@opentui/react/test-utils"
import { ModeSurface } from "./modes/surface.tsx"
import { nativeMenuInput } from "./modes/bits.tsx"
import { themeFor } from "./theme.ts"
import { shortcutHintText, shortcutsFitCorner } from "./modes/panels.tsx"

function spanAt(spans: { text: string; fg: RGBA }[], index: number) {
  let offset = 0
  for (const span of spans) {
    const end = offset + span.text.length
    if (offset <= index && end > index) return span
    offset = end
  }
  throw new Error(`no span at ${index}`)
}

for(const [width,height] of [[50,24],[80,18],[100,40],[160,45]])test(`role picker and searchable models retain overlay controls / ${width}×${height}`,async()=>{
 const requests:any[]=[];let search=()=>{}
 function Harness(){
  const [model,setModel]=useState(false);search=()=>setModel(true)
  const body=model?{sub:"role_pick",role:"planner",query:"",options:[[null,"(inherit global)"],["a","Alpha — a @ local"],["b","Beta — b @ remote"]],filtered_indices:[2],cursor:0}:{sub:"roles",options:["main","awareness","planner","compactor","safeguard"].map(r=>[r,r]),cursor:2}
  return <ModeSurface mode={{Model:body}} theme={themeFor("dark")} columns={width!} onMove={()=>{}} send={r=>requests.push(r)}/>
 }
 const view=await testRender(<Harness/>,{width,height})
 try{
  await act(async()=>{await view.waitForVisualIdle()})
  const frame=view.captureCharFrame();for(const role of ["main","awareness","planner","compactor","safeguard"])expect(frame).toContain(role)
  expect(nativeMenuInput.current).toBeNull()
  const rows=frame.split("\n"),y=rows.findIndex(l=>l.includes("planner"))
  await act(async()=>{await view.mockMouse.click(rows[y]!.indexOf("planner")+1,y)})
  expect(requests).toContainEqual({MenuSelect:{group:"models",index:2,id:"planner"}})
  expect(requests).toContainEqual({SendKey:{code:"Enter",mods:0}})
  await act(async()=>{search()});await act(async()=>{await view.waitForVisualIdle()})
  expect(view.captureCharFrame()).toContain("Search models");expect(view.captureCharFrame()).toContain("Beta")
  expect(view.captureCharFrame()).not.toContain("Alpha")
  await act(async()=>{await view.mockInput.pasteBracketedText("猫😀")})
  expect(requests.filter(r=>r.MenuReplace?.value==="猫😀")).toHaveLength(1)
  const resultRows=view.captureCharFrame().split("\n"),resultY=resultRows.findIndex(l=>l.includes("Beta"))
  await act(async()=>{await view.mockMouse.click(resultRows[resultY]!.indexOf("Beta")+1,resultY)})
  expect(requests).toContainEqual({MenuSelect:{group:"models",index:2,id:"b"}})
 }finally{await act(async()=>{await view.dispose()})}
 expect(nativeMenuInput.current).toBeNull()
})

test("model role list shows Providers, OAuth, and Models as actions in the top right", async () => {
  const theme = themeFor("dark")
  const requests: unknown[] = []
  const width = 80
  const roles = { Model: { sub: "roles", options: ["main", "awareness", "planner", "compactor", "safeguard"].map((role) => [role, role]), cursor: 0 } }
  const view = await testRender(<ModeSurface mode={roles} theme={theme} columns={width} onMove={() => {}} send={(request) => requests.push(request)} />, { width, height: 18 })
  try {
    await act(async () => { await view.waitForVisualIdle() })
    await act(async () => { await view.waitForVisualIdle() })
    const lines = view.captureCharFrame().split("\n")
    const y = lines.findIndex((line) => line.includes("╭") && line.includes("Providers"))
    const line = lines[y]!
    expect(line).toContain("model · roles")
    expect(line).toContain("Providers (p) · OAuth (o) · Models (m)")
    expect(line.indexOf("Providers")).toBeGreaterThan(line.indexOf("roles"))
    expect(lines[y + 9]).toContain("╰")
    // Shown once: the hint does not repeat what the corner already offers.
    expect(lines.filter((row) => row.includes("Providers (p)"))).toHaveLength(1)
    const spans = view.captureSpans().lines.find((row) => row.spans.map((span) => span.text).join("").includes("Providers (p)"))!.spans
    const text = spans.map((span) => span.text).join("")
    for (const [label, key] of [["Providers", "p"], ["OAuth", "o"], ["Models", "m"]]) {
      const at = text.lastIndexOf(`${label} (${key})`)
      // Label reads as an action, not a first-letter accent; the bracketed key is dim.
      for (let i = 0; i < label.length; i++) expect(rgbToHex(spanAt(spans, at + i).fg).toLowerCase()).toBe(theme.fg)
      expect(rgbToHex(spanAt(spans, at + label.length + 2).fg).toLowerCase()).toBe(theme.dim)
    }
    const dot = text.indexOf("·", text.indexOf("Providers"))
    expect(rgbToHex(spanAt(spans, dot).fg).toLowerCase()).toBe(theme.dim)
    await act(async () => { await view.mockMouse.click(line.indexOf("OAuth"), y) })
    expect(requests).toContainEqual({ SendKey: { code: { Char: "o" }, mods: 0 } })
  } finally { await act(async () => { await view.dispose() }) }
})

test("with no room in the corner the shortcuts join the role hint, drop first, and never cut Close", async () => {
  const width = 50
  const roles = { Model: { sub: "roles", options: ["main", "awareness"].map((role) => [role, role]), cursor: 0 } }
  const view = await testRender(<ModeSurface mode={roles} theme={themeFor("dark")} columns={width} onMove={() => {}} send={() => {}} />, { width, height: 18 })
  try {
    await act(async () => { await view.waitForVisualIdle() })
    await act(async () => { await view.waitForVisualIdle() })
    const lines = view.captureCharFrame().split("\n")
    const top = lines.find((line) => line.includes("model · roles"))!
    expect(top).not.toContain("Providers")
    expect(top).toMatch(/─╮/)
    expect(lines.find((line) => line.includes("Select role"))).toContain("Close (esc)")
  } finally { await act(async () => { await view.dispose() }) }
  expect(shortcutHintText("Select role (↑↓) · Open (enter) · Close (esc)", false, 200)).toBe("Select role (↑↓) · Open (enter) · Providers (p) · OAuth (o) · Models (m) · Close (esc)")
  expect(shortcutHintText("Select role (↑↓) · Open (enter) · Close (esc)", false, 62)).toBe("Select role (↑↓) · Open (enter) · Providers (p) · Close (esc)")
  expect(shortcutHintText("Select role (↑↓) · Open (enter) · Close (esc)", false, 30)).toBe("Select role (↑↓) · Close (esc)")
  expect(shortcutHintText("Select role (↑↓) · Open (enter) · Close (esc)", true, 200)).toBe("Select role (↑↓) · Open (enter) · Close (esc)")
  expect(shortcutsFitCorner(80, "model · roles")).toBe(true)
  expect(shortcutsFitCorner(50, "model · roles")).toBe(false)
})

test("the model search box lines up with the row markers, not the overlay border", async () => {
  const view = await testRender(<ModeSurface mode={{ Model: { sub: "role_pick", role: "main", query: "", options: [[null, "(inherit global)"], ["a", "Alpha"]], cursor: 0 } }} theme={themeFor("dark")} columns={80} onMove={() => {}} send={() => {}} />, { width: 80, height: 18 })
  try {
    await act(async () => { await view.waitForVisualIdle() })
    const lines = view.captureCharFrame().split("\n")
    const search = lines.find((line) => line.includes("Search models"))!
    const row = lines.find((line) => line.includes("(inherit global)"))!
    expect(search).not.toContain("│╭")
    expect(search.indexOf("╭")).toBe(row.indexOf("›"))
  } finally { await act(async () => { await view.dispose() }) }
})

test("model search hides the settings shortcuts", async () => {
  const view = await testRender(<ModeSurface mode={{ Model: { sub: "role_pick", role: "planner", query: "", options: [[null, "(inherit global)"]], cursor: 0 } }} theme={themeFor("dark")} columns={80} onMove={() => {}} send={() => {}} />, { width: 80, height: 18 })
  try {
    await act(async () => { await view.waitForVisualIdle() })
    const frame = view.captureCharFrame()
    expect(frame).toContain("Search models")
    expect(frame).not.toContain("Providers (p)")
  } finally { await act(async () => { await view.dispose() }) }
})
