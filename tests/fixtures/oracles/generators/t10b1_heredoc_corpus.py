"""T10b-1 heredoc corpus: commands dense in heredoc syntax for the
`utils/bash/heredoc.ts` port (docs/BASH_LEGACY_GATE_T10.md, T10b).

Usage: python3 -I t10b1_heredoc_corpus.py <out.jsonl>

Three classes, each from its own `random.Random` seed, drawn until the class
has its count of commands not seen before; output lines are JSON strings
(`ensure_ascii=False`), the classes in this order:

- 0xb1001, 120,000 "structured": one to three command lines, each with zero
  to three heredoc operators (`<<`, `<<-`, quoted, double-quoted, escaped,
  spaced, followed by a word character or a metacharacter) and text on the
  operator line, then bodies in which the closing delimiter appears alone,
  tab-indented, with trailing text or a closer (`)`, `}`, a backtick, `|`,
  `;`), or not at all;
- 0xb1002, 60,000 "token soup": 1 to 40 tokens from heredoc pieces, quotes,
  backslashes, `#`, `$(`, `$'`, backticks, `((`, operators, newlines, tabs,
  CR, NEL, NBSP and astral characters;
- 0xb1003, 20,000 "large": a heredoc of 200 to 1,500 lines holding `<<`,
  quotes and near-delimiter lines, with commands after it.
"""

import json
import random
import sys

DELIMITERS = ["EOF", "E", "A", "B", "x_1", "END", "EO", "E1"]
COMMANDS = ["cat", "echo hi", "rm -rf x", "git push origin", "grep a", "python3 -", "tee out", "bash"]
SAME_LINE = ["", " && echo done", " | rm -rf y", "; git push", " > out", " 2>&1", " \\", " #c", " '", ' "', " $(x)", " `x`", " (", " ))", " <<<x"]
BODY_LINES = ["body", "$(id)", "`id`", "${x}", "rm -rf z", "<<'SAFE'", "<<EOF", "SAFE", "a'b", 'a"b', "\\", "# note", "\tbody", "", "x << y", "EOF ", " EOF", "EOFx", "EOF)", "EOF}", "EOF`", "EOF|", "EOF;", "EOF&", "EOF<", "😀", " ", "\u0085", "a\rb"]
SOUP = ["<<", "<<-", "<<<", "<", "EOF", "'EOF'", '"EOF"', "\\EOF", "'E F'", "E", "\n", "\t", " ", "'", '"', "\\", "#", "$(", ")", "$'", '$"', "`", "((", "))", "&&", ";", "|", "&", "cat", "echo", "rm -rf x", "git push", "😀", "\u0085", " ", "\r", "\\\n", "${", "}", "a", "x#y", "<<'A'", "<<B", "A", "B"]


def operator(rng):
    dash = rng.choice(["", "", "-"])
    space = rng.choice(["", "", " ", "\t"])
    word = rng.choice(DELIMITERS)
    form = rng.randrange(8)
    if form == 0:
        quoted = f"'{word}'"
    elif form == 1:
        quoted = f'"{word}"'
    elif form == 2:
        quoted = f"\\{word}"
    elif form == 3:
        quoted = f"'\\{word}'"
    elif form == 4:
        quoted = rng.choice([f"'{word} X'", f'"{word}"x', f"'{word}'a", f"{word}$"])
    else:
        quoted = word
    return f"<<{dash}{space}{quoted}", word, dash == "-"


def closing(rng, word, dash):
    form = rng.randrange(10)
    if form < 5:
        return word
    if form == 5:
        return "\t" + word if dash or rng.random() < 0.5 else " " + word
    if form == 6:
        return word + rng.choice([")", "}", "`", "|", ";", "&", "<", " ", "x"])
    if form == 7:
        return rng.choice(DELIMITERS)
    return None


def structured(rng):
    lines = []
    for _ in range(rng.randint(1, 3)):
        line = rng.choice(COMMANDS)
        pending = []
        for _ in range(rng.choice([0, 1, 1, 1, 2, 3])):
            text, word, dash = operator(rng)
            line += " " + text + rng.choice(SAME_LINE)
            pending.append((word, dash))
        lines.append(line)
        for word, dash in pending:
            for _ in range(rng.randint(0, 4)):
                lines.append(rng.choice(BODY_LINES))
            end = closing(rng, word, dash)
            if end is not None:
                lines.append(end)
    return "\n".join(lines)


def soup(rng):
    return "".join(rng.choice(SOUP) for _ in range(rng.randint(1, 40)))


def large(rng):
    text, word, dash = operator(rng)
    lines = [rng.choice(COMMANDS) + " " + text + rng.choice(SAME_LINE)]
    for _ in range(rng.randint(200, 1500)):
        lines.append(rng.choice(BODY_LINES + ["std::cout << x;", "a << b << c", "'", '"']))
    end = closing(rng, word, dash)
    if end is not None:
        lines.append(end)
    lines.append(rng.choice(COMMANDS))
    return "\n".join(lines)


CLASSES = [(0xB1001, 120_000, structured), (0xB1002, 60_000, soup), (0xB1003, 20_000, large)]


def main(out_path):
    seen = set()
    count = 0
    with open(out_path, "w", encoding="utf-8") as out:
        for seed, wanted, make in CLASSES:
            rng = random.Random(seed)
            made = 0
            while made < wanted:
                command = make(rng)
                if command in seen:
                    continue
                seen.add(command)
                out.write(json.dumps(command, ensure_ascii=False) + "\n")
                made += 1
                count += 1
    print(json.dumps({"count": count}))


if __name__ == "__main__":
    main(sys.argv[1])
