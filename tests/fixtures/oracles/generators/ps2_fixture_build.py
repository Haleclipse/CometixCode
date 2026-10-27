"""Build tests/fixtures/oracles/powershell-permissions-2.1.88/cases.jsonl
(docs/POWERSHELL_PERMISSIONS_PS.md, PS-2).

Usage: python3 -I ps2_fixture_build.py <out.jsonl> <cc.jsonl> <raw.jsonl>

<cc.jsonl> is ps_cases_driver.mjs output for the ps2_permission_cases.py
cases and <raw.jsonl> the ps_raw_record.mjs records of their trimmed
commands. Each output line is the case with CC's `result` and, as `pwsh`,
the record of its trimmed command (null for an empty command, which CC
allows before parsing).
"""

import json
import sys


def js_trim(text):
    return text.strip(" \t\n\r\v\f         "
                      "        　﻿")


def main():
    out_path, cc_path, raw_path = sys.argv[1:4]
    records = {}
    for line in open(raw_path, encoding="utf-8").read().split("\n"):
        if line:
            record = json.loads(line)
            records[record["s"]] = record
    with open(out_path, "w", encoding="utf-8") as f:
        count = 0
        for line in open(cc_path, encoding="utf-8").read().split("\n"):
            if not line:
                continue
            case = json.loads(line)
            command = js_trim(case["c"])
            case["pwsh"] = records[command] if command else None
            f.write(json.dumps(case, ensure_ascii=False) + "\n")
            count += 1
    print(count)


if __name__ == "__main__":
    main()
