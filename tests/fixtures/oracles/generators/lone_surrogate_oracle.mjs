// Lone-surrogate batch expected values (docs/LONE_SURROGATE_CENSUS.md §6).
// JS strings are UTF-16: `JSON.parse` keeps a lone surrogate escape, which CC
// writes when it cuts text by UTF-16 units (`"ab😀".slice(0, 3)`).
//
// Usage:
//   timeout 60 node lone_surrogate_oracle.mjs
//   timeout 60 bun  lone_surrogate_oracle.mjs
// Node 24 and Bun 1.4 print the same lines. Each line is one JSON array:
// a label, then the observed values. Lone surrogates are reported by length
// and code unit, since a Rust String holds U+FFFD in their place.

const units = (s) => [...s].map((c) => c.codePointAt(0).toString(16));

// utils/json.ts#parseJSONL / safeParseJSON / slowOperations.ts#jsonParse.
const s = JSON.parse('{"t":"ab\\ud83d","p":"\\ud83d\\ude00","l":"\\ude00x"}');
console.log(JSON.stringify(["lengths", s.t.length, s.p.length, s.l.length]));
console.log(JSON.stringify(["units", units(s.t), units(s.p), units(s.l)]));
console.log(JSON.stringify(["nonfinite", JSON.stringify(JSON.parse('{"n":1e999}'))]));

// sessionStoragePortable.ts:39-46 unescapeJsonString.
function unescapeJsonString(raw) {
  if (!raw.includes('\\')) return raw;
  try {
    return JSON.parse(`"${raw}"`);
  } catch {
    return raw;
  }
}
const title = unescapeJsonString('t\\ud83d');
console.log(JSON.stringify(["unescape-lone", title.length, units(title)]));
console.log(JSON.stringify(["unescape-bad", unescapeJsonString('a\\x')]));

// Nesting: JS reads far deeper than serde's 127 levels.
const nested = (depth, leaf) => '['.repeat(depth) + leaf + ']'.repeat(depth);
for (const depth of [127, 128, 200000]) {
  try {
    JSON.parse(nested(depth, '"\\ud83d"'));
    console.log(JSON.stringify(["depth", depth, "ok"]));
  } catch (e) {
    console.log(JSON.stringify(["depth", depth, String(e)]));
  }
}
