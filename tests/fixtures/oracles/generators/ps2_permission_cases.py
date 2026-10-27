"""PS-2 permission cases: hand-written inputs for
`tools/PowerShellTool/powershellPermissions.ts` powershellToolHasPermission
(docs/POWERSHELL_PERMISSIONS_PS.md, PS-2), a few per decision.

Usage: python3 -I ps2_permission_cases.py <out.jsonl>

Lines are ps_cases_driver.mjs cases: {"c": command, "r": [[behavior,
content], ...], "m": mode}. Paths are relative to the directory the driver
and the Rust test run in.
"""

import json
import sys

DENY_RM = [["deny", "Remove-Item:*"]]
ASK_DATE = [["ask", "Get-Date:*"]]

CASES = [
    # Empty and plain reads.
    ("  ", [], "default"),
    ("Get-Date", [], "default"),
    ("Get-ChildItem | Format-Table", [], "default"),
    ("Get-Process | Out-String", [], "default"),
    ("Get-Date; Get-Process", [], "default"),
    ("npm test", [], "default"),
    ("git status; npm test", [], "default"),
    ("Get-Date; npm test; cargo build", [], "default"),
    ("Remove-Item * -Force", [], "default"),
    ("Write-Output 'a\nb'", [], "default"),
    # Security check, using, #Requires.
    ("iex 'Write-Host hi'", [], "default"),
    ("iex 'Write-Host hi'", [], "bypassPermissions"),
    ("Get-Process | Where-Object { $_.CPU -gt 1 }", [], "default"),
    ("using module ./x.psm1", [], "default"),
    ("#Requires -Modules X\nGet-Date", [], "default"),
    # Provider and UNC paths.
    ("Get-Content env:HOME", [], "default"),
    ("Get-Content -Path:env:HOME", [], "default"),
    ("Get-Item HKLM:\\Software", [], "default"),
    ("Get-Item Microsoft.PowerShell.Core\\Registry::HKLM\\Software", [], "default"),
    ("Get-Content \\\\server\\share\\x", [], "default"),
    # Paths, redirections, removal.
    ("Set-Content ./src/main.rs 'x'", [], "default"),
    ("Set-Content ./src/main.rs 'x'", [], "acceptEdits"),
    ("Set-Location ./src; Set-Content ./main.rs 'x'", [], "acceptEdits"),
    ("Write-Output hi > out.txt", [], "default"),
    ("Write-Output hi > $null", [], "default"),
    ("Remove-Item -Recurse /", [], "default"),
    ("rm -Recurse ~", [], "default"),
    ("Get-Date; ri C:\\Windows", [], "default"),
    # Git guards.
    ("Set-Content .git/hooks/pre-commit 'x'", [], "default"),
    ("New-Item hooks/pre-commit; git status", [], "default"),
    ("New-Item a,hooks/pre-commit; git status", [], "default"),
    ("'hooks/pre-commit' | New-Item; git status", [], "default"),
    ("Write-Output x > hooks/pre-commit; git status", [], "default"),
    ("tar -xf a.tar; git status", [], "default"),
    ("cd ..; git status", [], "default"),
    ("Set-Location .; git status", [], "default"),
    ("git status", [], "default"),
    # Compound cd and symlinks.
    ("Set-Location ./src", [], "default"),
    ("Set-Location .; Get-Date", [], "default"),
    ("Set-Location ~; Get-Content ./.ssh/id_rsa", [], "default"),
    ("New-Item -ItemType SymbolicLink -Path l -Target /etc; Get-Content l/passwd", [], "default"),
    # Fail-closed statements.
    ("$env:SECRET", [], "default"),
    ("if ($true) { Get-Process; $env:SECRET }", [], "default"),
    ("$x = Get-Process", [], "default"),
    ("Get-Process && Get-Service", [], "default"),
    ("Out-Null -InputObject:(1 > x)", [], "default"),
    ("Where-Object {$true} | Sort-Object {$env:PATH='evil'}", [], "default"),
    # Parse failures.
    ("Get-Date (", [], "default"),
    ("& $a.`b", [], "default"),
    ("Remove-Item / (", [], "default"),
    ("Get-ChildItem (; Invoke-Expression evil", [["deny", "Invoke-Expression:*"]], "default"),
    ("$x = iex 'p' (", [["deny", "Invoke-Expression:*"]], "default"),
    ("Get-Date (", [["ask", "Get-Date:*"]], "default"),
    ("Get-Date (", [["allow", "Get-Date ("]], "default"),
    # Deny rules.
    ("Get-Date; rm ./secret.txt", DENY_RM + ASK_DATE, "default"),
    ("Write-Output ok | del ./secret.txt", DENY_RM + ASK_DATE, "default"),
    ("rm\t./secret.txt", DENY_RM, "default"),
    ("Microsoft.PowerShell.Management\\Remove-Item ./x", DENY_RM, "default"),
    ("rm ./x", [["deny", "Microsoft.PowerShell.Management\\Remove-Item:*"]], "default"),
    ("Remove-Item secret.txt", [["deny", "rm *"]], "default"),
    ("& 'Remove-Item' ./x", DENY_RM, "default"),
    ("Remove-Item ./x", [["deny", "Remove-Item ./x"]], "default"),
    ("rm ./x", [["deny", "Remove-Item ./x"]], "default"),
    # Ask rules.
    ("Get-Date", ASK_DATE, "default"),
    ("Get-Date; Remove-Item -Recurse /", ASK_DATE, "default"),
    ("Get-Process; Invoke-Expression evil", [["ask", "Get-Process:*"], ["deny", "Invoke-Expression:*"]], "default"),
    ("Get-Date", [["allow", "Get-Date"], ["ask", "Get-Date"]], "default"),
    # Allow rules.
    ("Get-Date", [["allow", "Get-Date"]], "default"),
    ("npm test", [["allow", "npm test"]], "default"),
    ("npm test", [["allow", "npm:*"]], "default"),
    ("npm test; npm run build", [["allow", "npm:*"]], "default"),
    ("scripts\\build.exe --flag", [["allow", "build:*"], ["allow", "build.exe:*"]], "default"),
    ("Write-Output $env:ANTHROPIC_API_KEY", [["allow", "Write-Output:*"]], "default"),
    ("ModuleB\\Get-Thing", [["allow", "ModuleA\\Get-Thing:*"]], "default"),
    ("code\n.\\build.ps1", [["allow", "code .\\build.ps1"]], "default"),
    ("ls -la", [["allow", "Get-ChildItem:*"]], "default"),
    ("Get-ChildItem -la", [["allow", "ls:*"]], "default"),
    ("New-Item -ItemType SymbolicLink -Path l -Target /etc; Get-Content l/passwd", [["allow", "Get-Content:*"]], "default"),
]


def main():
    with open(sys.argv[1], "w", encoding="utf-8") as f:
        for command, rules, mode in CASES:
            f.write(json.dumps({"c": command, "r": rules, "m": mode}, ensure_ascii=False) + "\n")
    print(len(CASES))


if __name__ == "__main__":
    main()
