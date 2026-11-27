// SL-3c-1a expected values: CC 2.1.88 `utils/Cursor.ts` `render` with and
// without a mask (`:203-299`), on the cursor built by `Cursor.fromText`.
// The cursor cell is shown as `[x]` (the `invert` argument), and lines are
// joined with `\n` as CC returns them.
//
// Usage, with CC_REBUILD_ROOT a 2.1.88 tree (`git archive
// baseline/2.1.88-official src package.json` plus a `node_modules` link):
//   timeout 60 node --import ./harness/register.mjs --experimental-transform-types sl3_cursor_mask_oracle.mjs
//   timeout 60 bun sl3_cursor_mask_oracle.mjs
// Node 24 and Bun 1.4 print the same lines, which are
// `../sl3-cursor-mask-2.1.88/cases.jsonl`. Each line is one JSON object: the
// input (the offset in UTF-16 units) and the rendered text.
import { pathToFileURL } from 'node:url'
import { rebuildRoot } from './harness/patches.mjs'

const { Cursor } = await import(
  pathToFileURL(rebuildRoot() + '/src/utils/Cursor.ts').href
)

const invert = (s) => `[${s}]`
const cases = [
  { text: 'abcdefghij', columns: 80, offset: 10 },
  { text: 'abcdefghij', columns: 80, offset: 0 },
  { text: 'abcdefghij', columns: 80, offset: 7 },
  { text: 'abc', columns: 80, offset: 3 },
  { text: 'abcdef', columns: 80, offset: 2 },
  { text: 'abcdefg', columns: 80, offset: 0 },
  { text: '', columns: 80, offset: 0 },
  { text: 'abcdefghijklmnop', columns: 6, offset: 16 },
  { text: 'abcdefghijklmnop', columns: 6, offset: 7 },
  { text: 'abcdefghijklmnop', columns: 6, offset: 0 },
  { text: 'abcdefghijklmnopqrstu', columns: 6, offset: 0, maxVisibleLines: 2 },
  { text: 'abcdefghijklmnopqrstu', columns: 6, offset: 21, maxVisibleLines: 2 },
  { text: '日本語テキストabc', columns: 80, offset: 6 },
  { text: '日本語テキストabc', columns: 80, offset: 24 },
  { text: '👨‍👩‍👧abcdefgh', columns: 80, offset: 18 },
  { text: '👨‍👩‍👧abc', columns: 80, offset: 0 },
  { text: 'secret\nline2', columns: 80, offset: 0 },
  { text: 'secret\nline2', columns: 80, offset: 12 },
  { text: 'secret\nab  ', columns: 80, offset: 0 },
  { text: 'abcdefgh  ', columns: 80, offset: 0 },
  { text: 'abcdefgh  ', columns: 80, offset: 10 },
  { text: 'abcd efgh ijkl', columns: 6, offset: 14 },
  { text: 'abcdefghij', columns: 80, offset: 3, mask: '••' },
  // JS trimEnd: U+FEFF is trimmed, U+0085 is not.
  { text: 'abcdefgh﻿', columns: 80, offset: 0 },
  { text: 'abcdefgh\u0085', columns: 80, offset: 0 },
  { text: 'secret﻿\nxyz', columns: 80, offset: 11 },
  { text: 'secret\nabcdefgh﻿', columns: 80, offset: 0 },
  { text: 'secret\nabcdefgh\u0085', columns: 80, offset: 0 },
  // A cursor at a soft-wrap boundary, wide characters on a wrapped last
  // line, a zero-width space.
  { text: 'abcdefghijklmnop', columns: 6, offset: 5 },
  { text: 'abcd日本', columns: 6, offset: 6 },
  { text: 'abcd日本x', columns: 6, offset: 5 },
  { text: 'a​bcdefghij', columns: 80, offset: 2 },
]
for (const c of cases) {
  const cursor = Cursor.fromText(c.text, c.columns, c.offset)
  const masked = cursor.render(' ', c.mask ?? '*', invert, undefined, c.maxVisibleLines)
  const plain = cursor.render(' ', '', invert, undefined, c.maxVisibleLines)
  console.log(JSON.stringify({ ...c, masked, plain }))
}
