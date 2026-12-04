# What a Worker script serves now, for day scripts that carry "every live var" into the next deploy. Source it:
#
#   source "$REPO/tests/fanout/live.sh"
#   live_settings graft-m4a-edge | jq ...    # in place of `api .../workers/scripts/<name>/settings`
#   live_guard graft-m4a-edge                # first in a step that deploys: stops it unless /settings agrees
#
# `live_settings` answers in `/settings`'s shape (`{"result": {"bindings": [...], "compatibility_flags": [...]}}`), so a
# caller's jq stays as it was, but from the version the deployments API serves at the highest percentage
# (`.../versions/<id>`, `resources.bindings`). `GET /workers/scripts/{name}/settings` is the latest uploaded version's:
# after `wrangler rollback` it still listed the rolled-back version's bindings on graft-m4a and graft-m2b
# (`decisions/OPEN-QUESTIONS.md`, F297), so a day that read it would have shipped them again. Each read also compares
# the two and warns on stderr when they disagree on a binding name.
#
# `live_guard` exits 4 when a script has no deployment or no readable bindings, or when its `/settings` and its
# deployed version disagree on a binding name, unless LIVE_SETTINGS_OK=1. Call it in the shell that runs the deploy
# step: inside that step's `{ ...; } | log` group the exit stops the step, and at top level the whole script. A step
# that only reads or reverts (state, teardown, a rollback check) leaves it out, since a rollback makes the two disagree
# until the next deploy.
# Needs CLOUDFLARE_ACCOUNT_ID and CLOUDFLARE_API_TOKEN; the token goes only in a header.

_live_api() { curl -s -m 60 -H "Authorization: Bearer $CLOUDFLARE_API_TOKEN" \
  "https://api.cloudflare.com/client/v4/accounts/$CLOUDFLARE_ACCOUNT_ID/workers/scripts/$1"; }

live_version() { _live_api "$1/deployments" | jq -r '.result.deployments[0].versions // [] | max_by(.percentage) | .version_id // empty'; }

# The binding names `/settings` and the deployed version `$2` disagree on, as JSON, or nothing.
_live_diff() {
  local deployed settings
  deployed=$(_live_api "$1/versions/$2" | jq -c '.result.resources.bindings // []')
  settings=$(_live_api "$1/settings" | jq -c '.result.bindings // []')
  jq -nc --argjson d "$deployed" --argjson s "$settings" \
    '([$s[].name] - [$d[].name]) as $a | ([$d[].name] - [$s[].name]) as $b
     | select(($a | length) + ($b | length) > 0) | {settings_only: $a, deployed_only: $b}'
}

live_settings() {
  local v d; v=$(live_version "$1")
  [ -n "$v" ] || { echo "live_settings: $1 has no deployment" >&2; echo '{"result": null}'; return 1; }
  d=$(_live_diff "$1" "$v")
  [ -n "$d" ] && echo "live_settings: WARNING (F297) $1: /settings disagrees with the deployed version ${v:0:8}: $d; reading the deployed version" >&2
  _live_api "$1/versions/$v" | jq -c '{result: {bindings: .result.resources.bindings,
    compatibility_flags: (.result.resources.script_runtime.compatibility_flags // [])}}'
}

live_guard() {
  local name v d
  for name in "$@"; do
    v=$(live_version "$name")
    [ -n "$v" ] || { echo "live_guard: $name has no deployment" >&2; exit 4; }
    [ -n "$(_live_api "$name/versions/$v" | jq -c '.result.resources.bindings // empty')" ] \
      || { echo "live_guard: no bindings for $name version ${v:0:8}" >&2; exit 4; }
    d=$(_live_diff "$name" "$v")
    if [ -n "$d" ]; then
      echo "live_guard: $name: /settings and the deployed version ${v:0:8} disagree on bindings: $d" >&2
      [ "${LIVE_SETTINGS_OK:-}" = 1 ] || { echo "live_guard: stopped (F297); LIVE_SETTINGS_OK=1 goes on from the deployed version" >&2; exit 4; }
    fi
  done
}
