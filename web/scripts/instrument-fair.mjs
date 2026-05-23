// S13 #2 (Tier A — component mid-turn fairness). Selective instrumentation:
// `wasm-opt --log-execution` adds a `log_execution` call at every function entry
// AND loop header, but for JSPI fairness only the `handle` call (under the
// promising export) may SUSPEND — a yield in the ABI plumbing (init/realloc/
// post-return, called outside promising) errors. So we keep the yield only in the
// `handle` function and neutralize it elsewhere: `call 0` (log_execution: i32 ->
// void) is replaced by `drop` (i32 -> void), an identical stack effect that
// removes the suspension point.
//
// Scope = the `handle` function itself (sufficient for a self-contained turn
// body, the common case). Expanding to handle's full call tree (so helper loops
// also yield) is a documented extension — a call-graph pass.
//
// Usage: node instrument-fair.mjs <in.wat> <out.wat>
import { readFileSync, writeFileSync } from 'node:fs'

const [, , input, output] = process.argv
const wat = readFileSync(input, 'utf8')
const handleIdx = Number(/\(export "handle" \(func (\d+)\)\)/.exec(wat)[1])

let curFunc = -1
let kept = 0
let neutralized = 0
const out = wat
  .split('\n')
  .map((line) => {
    const m = /^\s*\(func \(;(\d+);\)/.exec(line)
    if (m) curFunc = Number(m[1])
    if (/^\s*call 0\s*$/.test(line)) {
      if (curFunc === handleIdx) {
        kept++
        return line
      }
      neutralized++
      return line.replace('call 0', 'drop')
    }
    return line
  })
  .join('\n')

writeFileSync(output, out)
process.stderr.write(`instrument-fair: handle=func${handleIdx}, kept ${kept} suspending yields, neutralized ${neutralized}\n`)
