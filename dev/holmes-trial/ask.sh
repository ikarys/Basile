#!/usr/bin/env bash
# One HolmesGPT run: ask.sh <config> <label> <question> [extra holmes options]. Needs OPENAI_API_BASE, OPENAI_API_KEY, MODEL.
set -euo pipefail
cd "$(dirname "$0")"
config=$1 label=$2 question=$3
shift 3
mkdir -p out
start=$(date +%s)
holmes ask "$question" --config "$config" --model "openai/$MODEL" --no-interactive --bash-always-deny --refresh-toolsets \
  --json-output-file "out/$label.json" "$@" >"out/$label.log" 2>&1 </dev/null || echo "exit $?" >>"out/$label.log"
echo "$label: $(($(date +%s) - start)) s"
