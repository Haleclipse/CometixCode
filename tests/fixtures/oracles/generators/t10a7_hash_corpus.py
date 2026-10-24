"""Rebuild the T10a-7 many-`#` corpus (docs/BASH_LEGACY_GATE_T10.md, "已在 T10a-7 修复", the linear comment chain).

Usage: python3 -I t10a7_hash_corpus.py <out.jsonl>

Writes 201,000 distinct commands, one JSON string per line, in class order:

  class     count   stream seed
  alpha     95,600  0x7a7c1  random tokens from an alphabet heavy in `#`, quotes,
                             `$`, parentheses, operators, newlines, backslashes,
                             backticks and heredoc pieces
  words     31,000  0x7a7c2  commands (`rm`, `git push`, `echo`, `[a]`, ...) joined by
                             operators, with `#` mid-word, at a word start, quoted,
                             escaped and after `$`
  heredoc   20,000  0x7a7c3  heredocs whose bodies hold `#` comment lines, quoted and
                             `<<-` delimiters, unclosed bodies, `#` before and after
  quoted    15,000  0x7a7c4  `#` inside single and double quotes, with escapes
  ansi_c    12,000  0x7a7c5  `$'...'` and `$"..."` around `#`
  newline   15,000  0x7a7c6  lines mixing bash comments, mid-word `#`, CR and
                             backslash-newlines
  bracket   12,000  0x7a7c7  the `[a] a#b ||` class
  long         400  0x7a7c8  over MAX_COMMAND_LENGTH (10,000 UTF-16 code units), so
                             without a tree: the classes above concatenated, and
                             `a#` / `[a] a#b || ` / heredoc-comment runs

Each class draws from its own mulberry32 stream (the JS generator's PRNG,
32-bit arithmetic) and keeps drawing until it has its count of commands not
seen before in the file.
"""
import json
import sys

if len(sys.argv) != 2 or sys.argv[1].startswith("-"):
    sys.exit("usage: python3 -I t10a7_hash_corpus.py <out.jsonl>")
OUT = sys.argv[1]
MAX_COMMAND_LENGTH = 10_000


def u16len(s):
    return len(s.encode("utf-16-le")) // 2


def mulberry32(seed):
    state = seed & 0xFFFFFFFF

    def imul(a, b):
        return (a * b) & 0xFFFFFFFF

    def rand():
        nonlocal state
        state = (state + 0x6D2B79F5) & 0xFFFFFFFF
        t = state
        t = imul(t ^ (t >> 15), t | 1)
        t ^= (t + imul(t ^ (t >> 7), t | 61)) & 0xFFFFFFFF
        return ((t ^ (t >> 14)) & 0xFFFFFFFF) / 4294967296

    return rand


class Draw:
    def __init__(self, seed):
        self.rand = mulberry32(seed)

    def below(self, n):
        return int(self.rand() * n)

    def between(self, lo, hi):
        return lo + self.below(hi - lo + 1)

    def pick(self, items):
        return items[self.below(len(items))]

    def chance(self, p):
        return self.rand() < p


ALPHABET = [
    "#", "#", "#", "#", "a", "b", "x", "rm", " ", " ", " ", "'", '"', "$", "(", ")",
    ";", "|", "&", "\n", "\\", "`", "{", "}", "[", "]", "<", ">", "=", "-", "*", "?",
    "!", "$(", "${", "$'", '$"', "$#", "<<", "<<E\n", "\nE\n", "<<-", "<<<", "||",
    "&&", "|&", " rm -rf x", " git push origin", "echo ", "rm ", "\t", "\r",
    "\U0001F600", chr(0xA0), "\u0085", chr(0xFEFF), "\\\n", "a#b", " # c", "''#",
]
NAMES = [
    "echo", "rm", "rm -rf", "git push", "git status", "ls", "cat", "sed", "cd", "grep",
    "npm test", "find", "xargs rm", "timeout 5 rm", "FOO=1 rm", "[a]", "[[ a ]]",
    "coproc rm", "eval", "then rm", "{ rm", "! rm", "command rm", "\\rm", "'rm'",
    '"git" push', "nice git push", "env git push",
]
ARGS = [
    "a", "x", "-rf", "-n", "origin", "/tmp/x", ".claude/settings.json", '"a b"', "'a b'",
    "$x", "${x}", "$(echo a)", "`echo a`", "*.txt", "{a,b}", "2>&1", "> out", "< in",
    "<<< a", "-i ''", "\\(", "~", "--", "$HOME",
]
HASHED = [
    "a#b", "#b", "# c", "'a#b'", '"a#b"', '"#"', "'#'", "$#", "${#x}", "\\#", "a\\ #b",
    "''#b", '""#b', "a##b", "#", "x#y#z", "$'#'", '"$#"', "a=#b", "{#a}", "(#a)",
]
OPERATORS = ["; ", " && ", " || ", " | ", " & ", "\n", " |& ", ";;", " ", ";", "|", "&&"]
TAILS = ["rm -rf x", "git push origin", "rm x", "git push", "echo done", "ls"]


def gen_alpha(d):
    return "".join(d.pick(ALPHABET) for _ in range(d.between(1, 60)))


def word_command(d):
    words = [d.pick(NAMES)]
    for _ in range(d.between(0, 5)):
        words.append(d.pick(HASHED) if d.chance(0.45) else d.pick(ARGS))
    return " ".join(words)


def gen_words(d):
    parts = [word_command(d)]
    for _ in range(d.between(0, 6)):
        parts.append(d.pick(OPERATORS))
        parts.append(word_command(d))
    if d.chance(0.5):
        parts.append(d.pick(OPERATORS) + d.pick(TAILS))
    return "".join(parts)


def gen_heredoc(d):
    delimiter = d.pick(["E", "EOF", "x"])
    operator = d.pick(["<<", "<<-", "<< ", "<<'", '<<"', "<<\\"])
    quoted = {"<<'": "'", '<<"': '"'}.get(operator, "")
    head = d.pick(["cat ", "rm ", "git push ", "a#b ", "echo x#y; cat ", "", "bash "])
    line = head + operator + delimiter + quoted
    if d.chance(0.4):
        line += d.pick([" # c", " a#b", " | rm -rf x", "; git push origin", " && rm x", " #"])
    body = []
    for _ in range(d.between(0, 12)):
        body.append(
            d.pick(["# comment", "#", " # c", "a#b", "rm -rf x", "git push origin", "x", "\t# tab",
                    "'#'", "$#", "#!/bin/sh", "echo a # b", delimiter + "x", "\t" + delimiter])
        )
    text = line + "\n" + "\n".join(body)
    if d.chance(0.85):
        text += "\n" + ("\t" if operator == "<<-" and d.chance(0.5) else "") + delimiter
    if d.chance(0.6):
        text += "\n" + gen_words(d)
    if d.chance(0.2):
        text = gen_words(d) + d.pick(["; ", "\n", " # c\n", "#"]) + text
    return text


def gen_quoted(d):
    pieces = []
    for _ in range(d.between(1, 6)):
        pieces.append(
            d.pick(["echo ", "rm ", "git push ", "a", " ", "; ", " | ", "\n"])
            + d.pick(["'a#b'", '"a#b"', "'#'", '"#"', "'a\\'#b'", '"a\\"#b"', "'", '"', "a'#'b",
                      'a"#"b', "'a b'#c", '"a b"#c', "\"$(x)\"#c", "'#c", '"#c', "\\'#a", '\\"#a'])
            + d.pick(["", " ", "#", " #", "x#y", " rm -rf x", "; git push origin"])
        )
    return "".join(pieces)


def gen_ansi_c(d):
    pieces = []
    for _ in range(d.between(1, 5)):
        pieces.append(
            d.pick(["echo ", "rm ", "", "a", "$$", "\\", "git push "])
            + d.pick(["$'a#b'", "$'#'", "$'\\''#a", "$'a\\' #b'", "$'\\\\' #b", "$\"a#b\"", "$\"#\"",
                      "$'", "$'a #b", "$'\\x27' #c", "$'' #d"])
            + d.pick(["", " ; rm -rf x", " # c", "#e", " && git push origin", "\n"])
        )
    return "".join(pieces)


def gen_newline(d):
    lines = []
    for _ in range(d.between(1, 8)):
        lines.append(
            d.pick(["echo a", "rm -rf x", "git push origin", "", "a#b", "x"])
            + d.pick([" # c", "#c", " #", "", " a#b", " \\", "\r", " # c\r", "; # c", " #\\"])
        )
    return d.pick(["\n", "\r\n", "\n\n"]).join(lines)


def gen_bracket(d):
    units = []
    for _ in range(d.between(1, 8)):
        word = d.pick(["a#b", "x#y", "#b", "'a#b'", "a", "a##b", "$#", "a#"])
        units.append(
            d.pick(["[a] ", "[a]", "[ a ] ", "[[ a ]] ", "[a] x ", "["])
            + word
            + d.pick([" || ", "||", " && ", " | ", "|", "; ", " "])
        )
    tail = d.pick(TAILS + ["", "a#b; rm -rf x", "# c\nrm -rf x"]) if d.chance(0.6) else word_command(d)
    return "".join(units) + tail


SMALL = [gen_alpha, gen_words, gen_heredoc, gen_quoted, gen_ansi_c, gen_newline, gen_bracket]


def gen_long(d):
    shape = d.below(5)
    if shape == 0:
        text = "a#" * d.between(5000, 7000)
    elif shape == 1:
        text = "[a] a#b || " * d.between(910, 1200)
    elif shape == 2:
        text = "cat <<E\n" + "".join(d.pick(["# c\n", "x\n", "a#b\n", "#\n"]) for _ in range(d.between(2600, 3400)))
        text += "E\n"
    else:
        parts = []
        while u16len("".join(parts)) <= MAX_COMMAND_LENGTH:
            parts.append(d.pick(SMALL)(d))
            parts.append(d.pick(["; ", "\n", " && ", "#", " # c\n"]))
        text = "".join(parts)
    while u16len(text) <= MAX_COMMAND_LENGTH:
        text += "a#"
    return text + d.pick(TAILS)


CLASSES = [
    ("alpha", 95_600, 0x7A7C1, gen_alpha),
    ("words", 31_000, 0x7A7C2, gen_words),
    ("heredoc", 20_000, 0x7A7C3, gen_heredoc),
    ("quoted", 15_000, 0x7A7C4, gen_quoted),
    ("ansi_c", 12_000, 0x7A7C5, gen_ansi_c),
    ("newline", 15_000, 0x7A7C6, gen_newline),
    ("bracket", 12_000, 0x7A7C7, gen_bracket),
    ("long", 400, 0x7A7C8, gen_long),
]

seen = set()
with open(OUT, "w", encoding="utf-8") as out:
    for name, count, seed, generate in CLASSES:
        d = Draw(seed)
        kept = 0
        repeats = 0
        while kept < count:
            command = generate(d)
            if not command or command in seen:
                repeats += 1
                if repeats > 10 * count:
                    sys.exit(f"{name}: too few distinct commands ({kept} of {count})")
                continue
            seen.add(command)
            out.write(json.dumps(command, ensure_ascii=False) + "\n")
            kept += 1
print(json.dumps({"count": len(seen)}))
