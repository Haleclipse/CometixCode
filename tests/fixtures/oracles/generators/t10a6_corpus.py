"""Rebuild the T10a-6 corpora from docs/BASH_PARSER_DIVERGENCE.md (Appendix B/C, 10.4).

Usage: python3 -I t10a6_corpus.py <out-dir> [--with-b]

Writes JSONL (one JSON string per line) into <out-dir>:
  a.jsonl    491 hand-written inputs
  c.jsonl    957 abort shapes
  k40.jsonl  40,000 inputs of the 844-class generator, seed 0x844
  b.jsonl    1,000,000 random inputs, seed 0xB4516A (only with --with-b)
The generator code is the three python blocks of the document (`gen_c40k`,
`gen_b`, `SHAPES`), executed as written there; (a) is the first 485 rows of
tests/fixtures/oracles/bash-parser-2.1.88/trees.jsonl with the six D1
inputs inserted.
"""
import json
import os
import random
import re
import sys

REPO = os.path.normpath(os.path.join(os.path.dirname(os.path.abspath(__file__)), "../../../.."))
DOC = REPO + "/docs/BASH_PARSER_DIVERGENCE.md"
if len(sys.argv) < 2 or sys.argv[1].startswith("-"):
    sys.exit("usage: python3 -I t10a6_corpus.py <out-dir> [--with-b]")
OUT = sys.argv[1]


def u16len(s):
    return len(s.encode("utf-16-le")) // 2


text = open(DOC, encoding="utf-8").read()
blocks = re.findall(r"```python\n(.*?)```", text, re.S)


def block(marker):
    found = [b for b in blocks if marker in b]
    assert len(found) == 1, (marker, len(found))
    return found[0]


gen_c40k_src = block("def gen_c40k")
gen_b_src = block("def gen_b")
shapes_src = block("SHAPES = [")

# (a): the first 485 rows of trees.jsonl plus the six D1 inputs at their indices.
trees = open(REPO + "/tests/fixtures/oracles/bash-parser-2.1.88/trees.jsonl", encoding="utf-8")
first = []
for line in trees:
    first.append(json.loads(line)["s"])
    if len(first) == 485:
        break
D1 = [
    "cat <<'\U0001F600'\nx\n\U0001F600\nrm -rf /tmp/x",
    "cat <<'E\U0001F600'\nhi\nE\U0001F600\nrm -rf ~",
    "cat <<\U0001F600\nx\n\U0001F600\necho after",
    "cat <<\\\U0001F600\nx\n\U0001F600\necho after",
    "cat <<\"\U0001F600\"\nx\n\U0001F600\nls",
    "cat <<-'\U0001F600'\n\tx\n\t\U0001F600\nls",
]
HAND = list(first)
for idx, d in zip([454, 455, 456, 458, 459, 460], D1):
    HAND.insert(idx, d)
assert len(HAND) == 491

env = {"random": random, "u16len": u16len, "HAND": HAND}
exec(gen_b_src, env)
exec(gen_c40k_src, env)
exec(shapes_src, env)


def gen_c():
    out = []
    for n in range(1, 21):
        out.append("$( " * n + "x" + " )" * n)
        out.append("echo " + "$( " * n + "x" + " )" * n)
        out.append("$(" * n + "x" + ")" * n)
    for n in list(range(1, 60)) + list(range(230, 260)) + [300, 400, 1000]:
        out.append("[ " * n + "x")
    for n in list(range(9990, 10010)) + [5000, 8000, 12000, 20000]:
        out.append("a;" * n)
    for n in [16660, 16666, 16667, 16670, 20000, 25000, 32000]:
        out.append("a " * n)
    for n in [12490, 12500, 12510, 20000]:
        out.append("a|" * n + "a")
    for n in [10, 100, 500, 1000, 1400]:
        out.append("cat " + "<<E " * n + "\nx\nE\n" * n)
        out.append("cat " + "<<E" * n)
    for head, prefix, middle, suffix, tail in env["SHAPES"]:
        for n in [1, 2, 5, 10, 20, 50, 100, 150, 200, 300, 400, 500, 700, 1000, 1500, 2000, 3000, 5000]:
            s = head + prefix * n + middle + suffix * n + tail
            if u16len(s) <= 20_000:
                out.append(s)
    for n in [10, 100, 1000, 2800]:
        out.append("(( a" + "[0]" * n + " ))")
    for n in [10_000, 30_000, 60_000]:
        out.append("echo " + "x" * n)
        out.append("#" + "c" * n)
        out.append("'" + "q" * n)
    return out


def write(name, items):
    with open(f"{OUT}/{name}", "w", encoding="utf-8") as f:
        for s in items:
            f.write(json.dumps(s, ensure_ascii=False) + "\n")
    print(name, len(items), file=sys.stderr)


if __name__ == "__main__":
    os.makedirs(OUT, exist_ok=True)
    write("a.jsonl", HAND)
    c = gen_c()
    write("c.jsonl", c)
    write("k40.jsonl", env["gen_c40k"]())
    if "--with-b" in sys.argv:
        write("b.jsonl", env["gen_b"]())
