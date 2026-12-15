#!/bin/bash
# CC 2.1.88 full permission flow over a corpus, in parallel slices.
# Usage: run_perm.sh <node|bun> <ext|int> <in.jsonl> <out.jsonl> [jobs]
#   in.jsonl: one JSON string per line (the command).
#   out.jsonl: per input line, a JSON array of 15 labels from perm_driver.mjs.
# Env: CC_REBUILD_ROOT (default: ../rebuild next to the checkout);
#      SANDBOX=1 turns on sandboxing with autoAllowBashIfSandboxed.
# "int" is TREE_SITTER_BASH on (its shadow off) with USER_TYPE=ant after import:
# no build.ts build, but what the Rust tests set with test_env::tree_sitter_build
# for their internal-audience pass. The official build keeps the shadow on.
set -euo pipefail
rt=$1; build=$2; jobs=${5:-8}
in=$(cd "$(dirname "$3")" && pwd)/$(basename "$3")
out=$(cd "$(dirname "$4")" && pwd)/$(basename "$4")
H=$(cd "$(dirname "$0")" && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir -p "$work/home" "$work/proj/.claude"
if [ "${SANDBOX:-}" = 1 ]; then
  echo '{"sandbox":{"enabled":true,"autoAllowBashIfSandboxed":true}}' > "$work/proj/.claude/settings.json"
else
  echo '{}' > "$work/proj/.claude/settings.json"
fi
# CC's sandbox dependency check looks for its vendored ripgrep, which the
# rebuilt source tree lacks; the system one satisfies it.
export USE_BUILTIN_RIPGREP=0 HOME="$work/home"
if [ "$build" = int ]; then features=TREE_SITTER_BASH; ant=1; else features=; ant=0; fi
total=$(wc -l < "$in")
per=$(( (total + jobs - 1) / jobs ))
cd "$work/proj"
pids=()
for ((j=0; j<jobs; j++)); do
  s=$((j*per)); e=$(((j+1)*per))
  if [ "$rt" = node ]; then
    CC_FEATURES="$features" CC_ANT=$ant \
      node --import "$H/register.mjs" --experimental-transform-types "$H/perm_driver.mjs" "$in" "$work/part$j" $s $e &
  else
    flag=""; [ -n "$features" ] && flag="--feature=$features"
    CC_ANT=$ant bun $flag --preload "$H/bun_preload.ts" "$H/perm_driver.mjs" "$in" "$work/part$j" $s $e &
  fi
  pids+=($!)
done
for p in "${pids[@]}"; do wait "$p"; done
: > "$out"
for ((j=0; j<jobs; j++)); do cat "$work/part$j" >> "$out"; done
wc -l "$out"
