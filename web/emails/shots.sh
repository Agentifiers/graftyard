#!/usr/bin/env bash
# Screenshots of every template, light and dark (prefers-color-scheme), at 2x, from `build.mjs --preview`, in
# Chromium through agent-browser. A preview, not BF-81's client run: Gmail, Outlook, and Apple Mail render apart.
#
#   bash web/emails/shots.sh OUTDIR [NAME ...]
set -euo pipefail
cd "$(dirname "$0")/.."
out=${1:?OUTDIR}; shift
pre=$(mktemp -d)
node emails/build.mjs --preview "$pre" >/dev/null
names=("$@")
[ ${#names[@]} -gt 0 ] || names=($(cd "$pre" && ls *.html | sed 's/\.html$//'))
mkdir -p "$out"
agent-browser set viewport 680 900 2 >/dev/null
for scheme in light dark; do
  agent-browser set media "$scheme" >/dev/null
  for n in "${names[@]}"; do
    agent-browser open "file://$pre/$n.html" >/dev/null
    agent-browser screenshot --full "$out/$n-$scheme.png" >/dev/null
  done
done
agent-browser set media light >/dev/null
rm -r "$pre"
echo "$((${#names[@]} * 2)) screenshots in $out"
