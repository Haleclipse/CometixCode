"""Pick the rows of tests/fixtures/oracles/powershell-security-2.1.88/security.jsonl
from a PS-1 oracle run (docs/POWERSHELL_PERMISSIONS_PS.md, PS-1).

Usage: python3 -I ps1_fixture_pick.py <out.jsonl> <raw-dir> <cc-dir> [witnesses.jsonl]

<raw-dir> holds ps_raw_record.mjs chunks (raw-NNNN.jsonl; the corpus's
--witnesses class as raw-9000.jsonl, the synthetic records of
ps1_synthetic_records.py as raw-9999.jsonl) and <cc-dir> the
ps_security_driver.mjs output of each, under the same name. Kept, in corpus
order and once each: every row of raw-9000 and raw-9999, every command CC does
not spawn pwsh for (over the byte limit), every command of the witnesses file
(ps1_mutation_witnesses.jsonl: `{"m": mutation, "s": command}`, the shortest
corpus commands that tell a mutation apart which the rest of the pick
misses), the three shortest commands of each security verdict (messages
naming a type, a path or a cmdlet count as one verdict) and of each parse
error id, and every 60th command. A row is the record with CC's `parsed` and
`safety` added.
"""

import glob
import json
import os
import re
import sys

EVERY = 60


def template(safety):
    behavior, message = safety
    if message:
        message = re.sub(
            r"'[^']*'|\[[^\]]*\](?= outside)|^\S+(?= (-FilePath|with positional|creates or|can spawn))",
            "<x>",
            message,
        )
    return behavior, message


def utf16_len(text):
    return len(text.encode("utf-16-le")) // 2


def main():
    out_path, raw_dir, cc_dir = sys.argv[1:4]
    witnesses = set()
    if len(sys.argv) > 4:
        witnesses = {json.loads(l)["s"] for l in open(sys.argv[4], encoding="utf-8").read().split("\n") if l}
    rows = []
    for raw_path in sorted(glob.glob(os.path.join(raw_dir, "raw-*.jsonl"))):
        name = os.path.basename(raw_path)
        records = [json.loads(l) for l in open(raw_path, encoding="utf-8").read().split("\n") if l]
        results = [json.loads(l) for l in open(os.path.join(cc_dir, name), encoding="utf-8").read().split("\n") if l]
        assert len(records) == len(results), name
        for record, (parsed, safety) in zip(records, results):
            rows.append((name, {**record, "parsed": parsed, "safety": safety}))

    keep = set()
    by_verdict = {}
    by_error = {}
    for index, (name, row) in enumerate(rows):
        if (
            name in ("raw-9000.jsonl", "raw-9999.jsonl")
            or row.get("skip")
            or row["s"] in witnesses
            or index % EVERY == 0
        ):
            keep.add(index)
        by_verdict.setdefault(template(row["safety"]), []).append(index)
        parsed = row["parsed"]
        if isinstance(parsed, dict) and not parsed.get("valid") and parsed.get("errors"):
            by_error.setdefault(parsed["errors"][0].get("errorId"), []).append(index)
    for groups in (by_verdict, by_error):
        for indexes in groups.values():
            shortest = sorted(indexes, key=lambda i: (utf16_len(rows[i][1]["s"]), rows[i][1]["s"]))
            keep.update(shortest[:3])

    with open(out_path, "w", encoding="utf-8") as f:
        for index in sorted(keep):
            f.write(json.dumps(rows[index][1], ensure_ascii=False) + "\n")
    print(len(keep), "rows of", len(rows))


if __name__ == "__main__":
    main()
