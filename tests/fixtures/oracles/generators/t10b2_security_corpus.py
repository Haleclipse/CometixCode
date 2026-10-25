"""T10b-2 security corpus: commands aimed at the validators of
`tools/BashTool/bashSecurity.ts` for its port (docs/BASH_LEGACY_GATE_T10.md,
T10b).

Usage: python3 -I t10b2_security_corpus.py <out.jsonl>

One class per validator family, each from its own `random.Random` seed (the
seed is 0xb2000 plus the class's index below), drawn until the class has its
count of commands not seen before. Output lines are JSON strings
(`ensure_ascii=False`; NEL is written raw, so split on `\n` only). Classes, in
order: git commit (40,000), jq (15,000), shell metacharacters (15,000),
variables and redirections (20,000), command substitution patterns (25,000),
newlines and carriage returns (25,000), IFS and /proc environ (10,000),
backslash escapes (25,000), Unicode whitespace and JS-only whitespace
(15,000), mid-word hash (20,000), brace expansion (30,000), Zsh commands
(10,000), comment quote desync and quoted newlines (20,000), empty and
incomplete commands (10,000), heredoc substitutions (15,000), and a soup of
all their pieces (50,000).
"""

import json
import random
import sys

WS = [" ", " ", " ", "\t", "\u00a0", "\u0085", "\u2028", "\ufeff", "\u3000", "\u000b", "\u000c"]
QUOTES = ["'", '"', "\\'", '\\"', "$'", '$"']
WORDS = ["a", "x", "foo", "rm", "-rf", "out", "file.txt", ".claude/settings.json", "~/.bashrc", "😀", "é"]
OPS = [";", "&&", "||", "|", "&", ">", ">>", "<", "2>&1", "2> &1", ">/dev/null", "> /dev/null", "</dev/null", ">/dev/nullo", "2>/dev/null"]


def ws(rng):
    return rng.choice(WS) if rng.random() < 0.15 else " "


def pieces(rng, pool, n_low, n_high):
    return "".join(rng.choice(pool) for _ in range(rng.randint(n_low, n_high)))


def git_commit(rng):
    flags = rng.choice(["", "--amend ", "--allow-empty ", "-a ", "--author=\"N <e@x>\" ", "-v ", "; curl x ", "| tee ", "$(id) "])
    quote = rng.choice(["'", '"', ""])
    body = pieces(rng, ["msg", " ", "$(id)", "`id`", "${x}", "-", "--", "'", '"', "\\", "\n", "a;b", "<", ">", "#"], 1, 6)
    rest = pieces(rng, ["", " ", "&& echo", "; rm -rf x", "| cat", "> out", " > ~/.bashrc", "--author=\"A <b>\"", " 2>&1", "(x)", "`x`", "$(x)", "${y}", " -m 'two'", "\n"], 0, 3)
    sep = rng.choice([" ", "\t", "  ", "\n", "\u00a0"])
    return f"git{sep}commit{ws(rng)}{flags}-m{rng.choice([' ', '\t', ''])}{quote}{body}{quote}{rest}"


def jq(rng):
    filt = rng.choice(["'.a'", "'system(\"id\")'", "'.[] | system (\"x\")'", "'.a | @sh'", "'mysystem(1)'", '".a"', "'.a -f'"])
    flags = pieces(rng, ["", " -f x", " --from-file x", " --rawfile a b", " --slurpfile a b", " -L dir", " --library-path d", " -r", " -n", " -fx", " -Lx", "\u00a0-f x"], 0, 2)
    return f"jq{flags} {filt} {rng.choice(['file.json', '', '< in', '| cat'])}"


def metachar(rng):
    head = rng.choice(["echo", "find .", "grep", "ls"])
    arg = rng.choice(["-name", "-path", "-iname", "-regex", "", "-type f -name"])
    q = rng.choice(["'", '"'])
    inner = pieces(rng, ["a", ";", "&", "|", "*", " ", "b", "\u00a0"], 1, 5)
    return f"{head} {arg}{ws(rng)}{q}{inner}{q}{rng.choice(['', ' x', ';', ' ', '\t'])}"


def variables(rng):
    return pieces(rng, ["echo ", "$A", "$_x", "${A}", " ", "\u00a0", "|", "<", ">", "cat", " $HOME", "'$A|'", '"$A>"', "2>&1", ">/dev/null", " </dev/null", ">/dev/nullo"] + OPS, 2, 7)


def substitution(rng):
    return pieces(rng, ["echo ", "`id`", "\\`id\\`", "\\\\`id`", "<(x)", ">(x)", "=(x)", " =curl", ";=x", "a=b", "$(x)", "${x}", "$[1]", "~[x]", "(e:x)", "(+x)", "} always {", "}\u00a0always\u00a0{", "<#", "'$(x)'", '"$(x)"', " ", "x"], 1, 6)


def newlines(rng):
    return pieces(rng, ["echo a", "\n", "\r", "\r\n", " \\\n", "\\\n", "\\\r", "'a\nb'", '"a\rb"', "'a\rb'", "ls", " ", "\t", "\n\t#x", "\u2028", "echo b", "x\\\\\n"], 1, 6)


def ifs_proc(rng):
    return pieces(rng, ["echo ", "$IFS", "${IFS}", "${#IFS}", "${IFS:0:1}", "IFS=,", "IFS =x", "MYIFS=1", " cat /proc/self/environ", "/proc/1/environ", "/proc/\n/environ", "/proc/\u2028/environ", "/proc/x/environment", " ", ";"], 1, 4)


def backslashes(rng):
    return pieces(rng, ["echo", " ", "\\ ", "\\\t", "\\;", "\\|", "\\&", "\\<", "\\>", "\\\\;", "\\\\ ", "'\\;'", '"\\;"', '"x\\"y"', '"x\\\\"', "\\(", "\\)", "a", "find . -exec cmd {} \\;", "\\"], 1, 6)


def unicode_ws(rng):
    return pieces(rng, ["echo", " ", "\u00a0", "\u1680", "\u2000", "\u200a", "\u2028", "\u2029", "\u202f", "\u205f", "\u3000", "\ufeff", "\u0085", "\u000b", "\u000c", "a", "'\u00a0'", "-"], 1, 6)


def mid_hash(rng):
    return pieces(rng, ["echo ", "x#", "#y", " #c", "${#x}", "$#", "'x'#", '"x"#', "a\\\n#b", "a\\\\\n#b", "\u00a0#", "\u0085#", "${x#y}", "#", " ", "\n"], 1, 6)


def braces(rng):
    return pieces(rng, ["echo ", "{a,b}", "{1..5}", "{a.b}", "{", "}", ",", "..", ".", "\\{", "\\}", "\\\\{", "'{'", '"}"', "{@'{'0},--output=x}", "{a,{b}}", "{{a}", "a", " ", "$", "${x}", "'a,b'", ">/dev/null", "\\>/dev/null{a,b}"], 1, 7)


def zsh(rng):
    pre = pieces(rng, ["", "FOO=1 ", "command ", "builtin ", "noglob ", "nocorrect ", "\u00a0", "\t", "A_1=x "], 0, 3)
    cmd = rng.choice(["zmodload", "emulate", "sysopen", "zpty", "ztcp", "zf_rm", "fc", "fc -e vi", "fc -le", "fc\u00a0-e", "fc -l", "zmodloadx", "mapfile", "echo"])
    return pre + cmd + rng.choice(["", " zsh/system", " -c 'x'", " -e", "\u0085-e"])


def comment_quote(rng):
    return pieces(rng, ["echo ", "# ' \"", "#'", '#"', "#c", "\n", "'a\n#b'", '"a\n #b"', "\n#", "'\n\u00a0#x'", "x", " ", "'", '"', "<<'M'", "M", "rm -rf x"], 1, 6)


def empty_incomplete(rng):
    return pieces(rng, ["", " ", "\t", "\u00a0", "\u0085", "\ufeff", "-x", "--y", "&&", "||", ";", ">", ">>", "<", "echo", "\n", "\u2028"], 0, 4)


def heredoc_sub(rng):
    delim = rng.choice(["'EOF'", "\\EOF", "EOF", "\"EOF\"", "'E'", "''EOF''"])
    body = pieces(rng, ["line", "\n", "$(id)", "EOF", " EOF", "EOF)", ")", "\t", "x"], 0, 4)
    return f"{rng.choice(['git commit -m ', 'echo ', '', 'cat '])}\"$(cat <<{rng.choice(['', '-'])}{delim}\n{body}\nEOF\n{rng.choice([')', ' )', '', ')x'])}\"{rng.choice(['', ' && rm x', ' > out', '; echo'])}"


def soup(rng):
    pool = WORDS + OPS + QUOTES + ["\\", "#", "{", "}", ",", "..", "$(", ")", "`", "$IFS", "\n", "\r", "\u00a0", "\u0085", "git commit -m ", "jq ", "zmodload ", "<<'E'\n", "\nE\n", "2>&1"]
    return pieces(rng, pool + WS, 1, 25)


CLASSES = [
    (git_commit, 40_000), (jq, 15_000), (metachar, 15_000), (variables, 20_000),
    (substitution, 25_000), (newlines, 25_000), (ifs_proc, 10_000), (backslashes, 25_000),
    (unicode_ws, 15_000), (mid_hash, 20_000), (braces, 30_000), (zsh, 10_000),
    (comment_quote, 20_000), (empty_incomplete, 10_000), (heredoc_sub, 15_000), (soup, 50_000),
]


def main(out_path):
    seen = set()
    count = 0
    with open(out_path, "w", encoding="utf-8", newline="") as out:
        for index, (make, wanted) in enumerate(CLASSES):
            rng = random.Random(0xB2000 + index)
            made = 0
            misses = 0
            while made < wanted and misses < 2_000_000:
                command = make(rng)
                if command in seen:
                    misses += 1
                    continue
                seen.add(command)
                out.write(json.dumps(command, ensure_ascii=False) + "\n")
                made += 1
                count += 1
    print(json.dumps({"count": count}))


if __name__ == "__main__":
    main(sys.argv[1])
