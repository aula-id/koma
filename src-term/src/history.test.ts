import { describe, expect, test } from "bun:test"
import {
  CHAT_MOUNT_ROWS,
  CHAT_PAGE_ROWS,
  CHAT_TAIL_ROWS,
  CHAT_WINDOW_BYTES,
  CODE_ROW_COST,
  assignSlots,
  countTurns,
  historyRows,
  isTurnStart,
  keepRange,
  loadedBytes,
  messageSize,
  trimLoaded,
  nextRenderFrom,
  shiftWindow,
  tailFrom,
  turnOwners,
  windowBudget,
  windowEnd,
  type HistoryRow,
} from "./history.ts"

const prompt = (sourceIndex: number, weight = 2): HistoryRow => ({ role: "user", content: "hi", sourceIndex, weight })
const reply = (sourceIndex: number, weight = 2): HistoryRow => ({ role: "assistant", content: "ok", sourceIndex, weight })
const shell = (sourceIndex: number): HistoryRow => ({ role: "user", content: "\u2064$ ls", sourceIndex, weight: 5 })

/** `turns` turns of one prompt, `replies` assistant rows each. */
function transcript(turns: number, replies = 1, weight = 2): HistoryRow[] {
  const rows: HistoryRow[] = []
  let at = 0
  for (let t = 0; t < turns; t++) {
    rows.push(prompt(at++, weight))
    for (let r = 0; r < replies; r++) rows.push(reply(at++, weight))
  }
  return rows
}

describe("row budgets", () => {
  test("mount and page rows follow the tail rows", () => {
    expect(CHAT_MOUNT_ROWS).toBe(Math.ceil(CHAT_TAIL_ROWS * 1.5))
    expect(CHAT_PAGE_ROWS).toBe(Math.ceil(CHAT_TAIL_ROWS / 2))
    expect(CHAT_WINDOW_BYTES).toBe(384 * 1024)
  })

  test("reduced mode halves rows and bytes, and each mode is one stable object", () => {
    const full = windowBudget(false)
    const reduced = windowBudget(true)
    expect(windowBudget(false)).toBe(full)
    expect(windowBudget(true)).toBe(reduced)
    expect(reduced.tailRows).toBe(Math.floor(full.tailRows / 2))
    expect(reduced.mountRows).toBe(Math.floor(full.mountRows / 2))
    expect(reduced.tailBytes).toBe(Math.floor(full.tailBytes / 2))
    expect(full.mountBytes).toBe(Math.floor(full.tailBytes * 1.5))
  })

  test("every budget mounts the tail plus a page, and a page holds a code row", () => {
    for (const b of [windowBudget(false), windowBudget(true)]) {
      expect(b.mountRows).toBeGreaterThanOrEqual(b.tailRows + b.pageRows)
      expect(b.pageRows).toBeGreaterThanOrEqual(CODE_ROW_COST)
      expect(b.tailRows).toBeGreaterThanOrEqual(CODE_ROW_COST)
    }
  })
})

describe("row cost", () => {
  test("a row with a fenced code block counts as CODE_ROW_COST units", () => {
    const rows = historyRows([
      { role: "user", content: "q" },
      { role: "assistant", content: "text\n```rust\nfn main() {}\n```\n" },
      { role: "user", content: "q" },
      { role: "assistant", content: "plain" },
    ])
    expect(rows.map((row) => row.cost)).toEqual([1, CODE_ROW_COST, 1, 1])
  })

  test("code rows fill the tail, mount and page budgets faster", () => {
    const code = (sourceIndex: number): HistoryRow => ({ role: "assistant", content: "```", sourceIndex, weight: 2, cost: CODE_ROW_COST })
    const rows: HistoryRow[] = []
    for (let i = 0; i < 100; i++) rows.push(i % 2 === 0 ? prompt(i) : code(i))
    // 12 units = 3 pairs of (1 + 3)
    expect(rows.length - tailFrom(rows, 12)).toBe(6)
    expect(windowEnd(rows, 0, 12)).toBe(6)
    // A page of 4 units crosses one pair; the first row always moves even past the step.
    expect(shiftWindow(rows, 50, -1, 4)).toBe(48)
    expect(shiftWindow(rows, 50, -1, 1)).toBe(49)
    // Paging back from the tail never unmounts the anchor row (the old start).
    const tail = tailFrom(rows, 12)
    const back = shiftWindow(rows, tail, -1, 6)
    expect(windowEnd(rows, back, 18)).toBeGreaterThan(tail)
  })
})

describe("tail window", () => {
  test("mounts at most the tail rows, starting inside a turn when needed", () => {
    const rows = transcript(1, 400)
    const from = tailFrom(rows, 48)
    expect(rows.length - from).toBe(48)
    expect(rows[from]?.role).toBe("assistant")
    expect(tailFrom(transcript(3), 48)).toBe(0)
  })

  test("stops at the byte budget", () => {
    const rows = transcript(10, 1, 100)
    expect(rows.length - tailFrom(rows, 48, 450)).toBe(4)
    expect(rows.length - tailFrom(rows, 48, 400)).toBe(4)
    expect(rows.length - tailFrom(rows, 48, 399)).toBe(3)
  })

  test("the newest row always mounts, however heavy", () => {
    const rows = [...transcript(3), reply(100, 5_000_000)]
    expect(tailFrom(rows, 48, 1000)).toBe(rows.length - 1)
    expect(windowEnd(rows, rows.length - 1, 72, 1000)).toBe(rows.length)
  })

  test("tool results do not count toward the rendered weight", () => {
    const tool = { role: "tool", content: "x".repeat(500) }
    const messages = [
      { role: "user", content: "hi" },
      { role: "assistant", content: "ok", tool_calls: [{ function: { name: "run", arguments: "{}" } }] },
      tool,
      { role: "assistant", content: "done" },
    ]
    const rows = historyRows(messages)
    expect(rows[1]?.size).toBe(2 + 3 + 2 + 500)
    expect(rows[1]?.weight).toBe(2 + 3 + 2)
    expect(tailFrom(rows, 48, 2 + 7 + 4)).toBe(0)
    expect(tailFrom(rows, 48, 2 + 7 + 4 - 1)).toBe(1)
    expect(messageSize(tool)).toBe(500)
    tool.content = "changed"
    expect(messageSize(tool)).toBe(500)
  })

  test("drops system and tool rows; shell lines are not turn starts", () => {
    const rows = historyRows([
      { role: "system", content: "hidden" },
      { role: "user", content: "one" },
      { role: "assistant", content: "two" },
      { role: "tool", content: "result" },
      { role: "user", content: "\u2061bash done" },
    ])
    expect(rows.map((row) => row.role)).toEqual(["user", "assistant", "user"])
    expect(countTurns(rows)).toBe(1)
    expect(isTurnStart(shell(1))).toBe(false)
  })
})

describe("forward window and paging", () => {
  test("windowEnd stops at the row cap and at the byte budget; the first row always fits", () => {
    const rows = transcript(100)
    expect(windowEnd(rows, 10, 72)).toBe(82)
    const heavy = transcript(10, 1, 100)
    expect(windowEnd(heavy, 0, 72, 350)).toBe(3)
    expect(windowEnd([reply(0, 5_000_000)], 0, 72, 1000)).toBe(1)
    // One row counts at most a third of the budget, however heavy.
    expect(windowEnd([reply(0, 5_000_000), reply(1, 300), reply(2, 300), reply(3, 100)], 0, 72, 1000)).toBe(3)
    expect(windowEnd(rows, rows.length - 5, 72)).toBe(rows.length)
  })

  test("shifts by rows in both directions and stops at the ends", () => {
    const rows = transcript(100)
    expect(shiftWindow(rows, 100, -1, 24)).toBe(76)
    expect(shiftWindow(rows, 100, 1, 24)).toBe(124)
    expect(shiftWindow(rows, 10, -1, 24)).toBe(0)
    expect(shiftWindow(rows, rows.length - 3, 1, 24)).toBe(rows.length - 1)
    expect(shiftWindow([], 0, -1, 24)).toBe(0)
  })

  test("a page crosses at most half the byte budget but always moves one row", () => {
    const rows = transcript(50, 1, 100)
    expect(shiftWindow(rows, 60, -1, 24, 1000)).toBe(55)
    expect(shiftWindow(rows, 60, 1, 24, 1000)).toBe(65)
    const huge = [reply(0, 5_000_000), reply(1, 5_000_000), reply(2, 5_000_000)]
    expect(shiftWindow(huge, 2, -1, 24, 1000)).toBe(1)
    expect(shiftWindow(huge, 0, 1, 24, 1000)).toBe(1)
  })

  test("a page back over a row heavier than the whole budget keeps the anchor row mounted", () => {
    for (const b of [windowBudget(false), windowBudget(true)]) {
      // A tail of heavy rows that fills the byte budget, under one giant write_file argument.
      const per = Math.floor(b.tailBytes / 4)
      const rows = [prompt(0), reply(1, b.mountBytes * 4), ...Array.from({ length: 12 }, (_, i) => reply(2 + i, per))]
      const from = tailFrom(rows, b.tailRows, b.tailBytes)
      expect(from).toBeGreaterThan(1)
      expect(windowEnd(rows, from, b.mountRows, b.mountBytes)).toBe(rows.length)
      let at = from
      while (at > 0) {
        const next = shiftWindow(rows, at, -1, b.pageRows, b.tailBytes)
        expect(next).toBeLessThan(at)
        // The page anchors on the first row of the old window; it must still mount.
        expect(windowEnd(rows, next, b.mountRows, b.mountBytes)).toBeGreaterThan(at)
        at = next
      }
    }
  })

  test("paging inside one long turn moves by rows", () => {
    const rows = transcript(1, 400)
    const tail = tailFrom(rows, 48)
    const back = shiftWindow(rows, tail, -1, 24)
    expect(tail - back).toBe(24)
    expect(windowEnd(rows, back, 72)).toBe(rows.length)
    const again = shiftWindow(rows, back, -1, 24)
    expect(windowEnd(rows, again, 72)).toBe(rows.length - 24)
  })
})

describe("anchor across snapshots", () => {
  test("a new reply while reading keeps the anchor row; following snaps to the tail", () => {
    const rows = transcript(80)
    const reading = 40
    const anchor = rows[reading]!
    const appended = [...rows, prompt(10_000), reply(10_001)]
    expect(nextRenderFrom(rows, appended, reading, false, false, 48)).toBe(
      appended.findIndex((row) => row.sourceIndex === anchor.sourceIndex),
    )
    expect(nextRenderFrom(rows, appended, reading, true, false, 48)).toBe(tailFrom(appended, 48))
    expect(nextRenderFrom(rows, appended, reading, false, true, 48)).toBe(tailFrom(appended, 48))
  })

  test("rows added in front keep the anchor row by source index", () => {
    const rows = transcript(80).map((row) => ({ ...row, sourceIndex: row.sourceIndex + 10 }))
    const reading = 30
    const prepended = [prompt(0), reply(1), ...rows]
    const next = nextRenderFrom(rows, prepended, reading, false, false, 48)
    expect(prepended[next]?.sourceIndex).toBe(rows[reading]!.sourceIndex)
    expect(next).toBe(reading + 2)
  })

  test("a lost anchor falls back to the tail", () => {
    const rows = transcript(80)
    const rewound = rows.slice(0, 20)
    expect(nextRenderFrom(rows, rewound, 100, false, false, 48)).toBe(tailFrom(rewound, 48))
    expect(nextRenderFrom(rows, rewound, 500, false, false, 48)).toBe(rewound.length - 1)
    const replaced = transcript(5).map((row) => ({ ...row, sourceIndex: row.sourceIndex + 5000 }))
    expect(nextRenderFrom(rows, replaced, 40, false, false, 48)).toBe(tailFrom(replaced, 48))
  })
})

describe("turn identity", () => {
  test("every row knows the prompt that opens its turn", () => {
    const rows = [reply(0), prompt(1), reply(2), reply(3), shell(4), reply(5)]
    expect(turnOwners(rows)).toEqual([0, 1, 1, 1, 4, 4])
    expect(turnOwners([])).toEqual([])
  })

  test("a turn that stays on screen keeps its slot", () => {
    const first = assignSlots(new Map(), [10, 11, 12])
    expect([...first.values()]).toEqual([0, 1, 2])
    const paged = assignSlots(first, [11, 12, 13])
    expect(paged.get(11)).toBe(1)
    expect(paged.get(12)).toBe(2)
    expect(paged.get(13)).toBe(0)
    expect(new Set(paged.values()).size).toBe(3)
  })
})

describe("loaded range", () => {
  // Turn i: user (100), assistant with a call (100 + args), tool result (800).
  const turn = (i: number) => [
    { role: "user", content: "u".repeat(100) },
    { role: "assistant", content: "a".repeat(100), tool_calls: [{ id: `c${i}`, function: { name: "read", arguments: "{}" } }] },
    { role: "tool", content: "t".repeat(800), tool_call_id: `c${i}` },
  ]
  const history = (turns: number) => Array.from({ length: turns }, (_, i) => turn(i)).flat()
  const turnBytes = loadedBytes({ messages: turn(0) })

  test("within budget nothing moves", () => {
    const range = { base: 0, total: 30, messages: history(10) }
    expect(trimLoaded(range, 27, 30, 100 * turnBytes)).toBe(range)
  })

  test("following the tail drops whole turns from the head and never leads with a tool result", () => {
    const messages = history(20)
    const range = { base: 100, total: 160, messages }
    const trimmed = trimLoaded(range, 157, Infinity, 5 * turnBytes)
    expect(loadedBytes(trimmed)).toBeLessThanOrEqual(5 * turnBytes)
    expect(trimmed.base + trimmed.messages.length).toBe(160)
    expect(trimmed.messages[0]!.role).not.toBe("tool")
    expect(trimmed.messages[0]).toBe(messages[trimmed.base - 100])
    expect(trimmed.total).toBe(160)
  })

  test("reading far back drops the newest part, which detaches the range", () => {
    const range = { base: 0, total: 60, messages: history(20) }
    const trimmed = trimLoaded(range, 0, 6, 5 * turnBytes)
    expect(trimmed.base).toBe(0)
    expect(loadedBytes(trimmed)).toBeLessThanOrEqual(5 * turnBytes)
    expect(trimmed.base + trimmed.messages.length).toBeLessThan(60)
    // A call goes with its results: the range never ends between an assistant call and its result.
    const last = trimmed.messages.at(-1)! as { role: string; tool_calls?: unknown[] }
    expect(last.role === "assistant" && Boolean(last.tool_calls)).toBe(false)
  })

  test("the window and its margin are always kept, even over budget", () => {
    const range = { base: 0, total: 60, messages: history(20) }
    const trimmed = trimLoaded(range, 15, 45, turnBytes)
    expect(trimmed.base).toBeLessThanOrEqual(15)
    expect(trimmed.base + trimmed.messages.length).toBeGreaterThanOrEqual(45)
  })

  test("the far side goes first", () => {
    const range = { base: 0, total: 60, messages: history(20) }
    // The window sits near the end: the head is farther, so it goes.
    const near = trimLoaded(range, 48, 54, 8 * turnBytes)
    expect(near.base).toBeGreaterThan(0)
    expect(near.base + near.messages.length).toBe(60)
  })

  test("a single message larger than the budget is kept", () => {
    const one = { base: 5, total: 6, messages: [{ role: "assistant", content: "x".repeat(10_000) }] }
    expect(trimLoaded(one, 6, 6, 100)).toBe(one)
    const two = { base: 4, total: 6, messages: [{ role: "user", content: "u" }, { role: "assistant", content: "x".repeat(10_000) }] }
    const trimmed = trimLoaded(two, 6, Infinity, 100)
    expect(trimmed.messages.length).toBe(1)
    expect(trimmed.base).toBe(5)
  })

  test("keepRange covers the window and one page on each side, in absolute indexes", () => {
    const rows = historyRows(history(40), 300)
    expect(rows[0]!.sourceIndex).toBe(300)
    const keep = keepRange(rows, 30, 40, 420, 6, Infinity)
    expect(keep.keepFrom).toBe(rows[24]!.sourceIndex)
    expect(keep.keepTo).toBe(rows[46]!.sourceIndex)
    const edge = keepRange(rows, 2, rows.length, 420, 6, Infinity)
    expect(edge.keepFrom).toBe(300)
    expect(edge.keepTo).toBe(420)
    // The margin counts tool results: two rows (a prompt and a call with its result) fill 2 KB.
    const heavy = keepRange(rows, 30, 40, 420, 6, 2 * turnBytes)
    expect(heavy.keepFrom).toBe(rows[28]!.sourceIndex)
    expect(heavy.keepTo).toBe(rows[42]!.sourceIndex)
  })

  test("keepRange keeps one row on each side even when that row alone is heavier than the cap", () => {
    // Rows of 300,000 units around a window of rows 10-14: each margin row is over the 192 KiB cap.
    const rows = Array.from({ length: 30 }, (_, i): HistoryRow => ({ role: i % 2 === 0 ? "user" : "assistant", content: "", sourceIndex: 500 + i, weight: 300_000, size: 300_000 }))
    const keep = keepRange(rows, 10, 15, 530)
    expect(keep.keepFrom).toBe(rows[9]!.sourceIndex)
    expect(keep.keepTo).toBe(rows[16]!.sourceIndex)
    // Nothing loaded beyond the window: the margins stay empty.
    const edge = keepRange(rows, 0, rows.length, 530)
    expect([edge.keepFrom, edge.keepTo]).toEqual([500, 530])
    // Only the first margin row is forced: a heavy row past a light one stays out.
    const light = rows.map((row, i) => i === 9 ? { ...row, weight: 10, size: 10 } : row)
    const grown = keepRange(light, 10, 15, 530)
    expect(grown.keepFrom).toBe(light[9]!.sourceIndex)
  })
})
