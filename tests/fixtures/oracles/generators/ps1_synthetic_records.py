"""PS-1 synthetic pwsh records: spawn results the real recording never
produced, for what CC 2.1.88 utils/powershell/parser.ts
parsePowerShellCommandImpl does with an execa result (:1218-1260) and the
Rust port's counterpart (docs/POWERSHELL_PERMISSIONS_PS.md, PS-1).

Usage: python3 -I ps1_synthetic_records.py <out.jsonl>

Lines are ps_raw_record.mjs records ({"s", "stdout", "stderr", "exitCode",
"timedOut"}): non-zero exits with LF and CRLF stderr, a signal (exit code
null), a double timeout, empty and whitespace-only stdout, invalid JSON, and
a valid parse wrapped in characters JS trim and Rust trim disagree on (BOM,
NEL, U+2028, NBSP). Each record's command is unique so the replay can key on
it.
"""

import json
import sys

VALID = json.dumps({
    "valid": True,
    "errors": [],
    "statements": [{
        "type": "PipelineAst",
        "text": "Get-Date",
        "elements": [{
            "type": "CommandAst",
            "text": "Get-Date",
            "commandElements": [{"type": "StringConstantExpressionAst", "text": "Get-Date", "value": "Get-Date"}],
            "redirections": [],
        }],
    }],
    "variables": [],
    "hasStopParsing": False,
    "originalCommand": "Get-Date",
    "typeLiterals": [],
    "hasUsingStatements": False,
    "hasScriptRequirements": False,
}, separators=(",", ":"))


def record(tag, stdout="", stderr="", exit_code=0, timed_out=False):
    return {"s": f"Get-Date # synthetic {tag}", "stdout": stdout, "stderr": stderr,
            "exitCode": exit_code, "timedOut": timed_out}


RECORDS = [
    record("exit 1 lf", stderr="boom\n", exit_code=1),
    record("exit 1 crlf", stderr="boom\r\n", exit_code=1),
    record("exit 2 two newlines", stderr="a\n\n", exit_code=2),
    record("exit 1 no stderr", exit_code=1),
    record("exit 1 with stdout", stdout=VALID + "\n", stderr="warn\n", exit_code=1),
    record("signal", stderr="killed\n", exit_code=None),
    record("timeout", timed_out=True, exit_code=None),
    record("empty stdout"),
    record("newline stdout", stdout="\n"),
    record("spaces stdout", stdout="  \t \n"),
    record("bom only stdout", stdout="﻿\n"),
    record("invalid json", stdout="{not json}\n"),
    record("truncated json", stdout=VALID[:50] + "\n"),
    record("valid", stdout=VALID + "\n"),
    record("valid crlf", stdout=VALID + "\r\n"),
    record("valid bom", stdout="﻿" + VALID + "\n"),
    record("valid nel", stdout="\u0085" + VALID + "\u0085\n"),
    record("valid ls", stdout=" " + VALID + " \n"),
    record("valid nbsp", stdout=" " + VALID + " \n"),
    record("valid two lines", stdout=VALID + "\n" + VALID + "\n"),
    record("valid stderr", stdout=VALID + "\n", stderr="warning\n"),
    record("null", stdout="null\n"),
]


def main():
    with open(sys.argv[1], "w", encoding="utf-8") as f:
        for r in RECORDS:
            f.write(json.dumps(r, ensure_ascii=False) + "\n")
    print(len(RECORDS))


if __name__ == "__main__":
    main()
