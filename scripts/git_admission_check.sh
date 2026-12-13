#!/bin/sh
# Lane CFGHOOK of 0.11.2 (register KI-429; Vesper's answer 2, section 6): the Git a CI runner
# tests with, against this release's admission table
# (crates/deep-diff-forge-core/src/git_admission.rs, TABLE).
#
#   scripts/git_admission_check.sh audited    the Git first on PATH, which the hook-security
#                                             members run, must be an audited upstream minor
#                                             (2.55.x or 2.56.x); no override is passed to them.
#   scripts/git_admission_check.sh sentinel   every runner-native Git (PATH's, and /usr/bin/git
#                                             where it is another) must be in a row of the table:
#                                             a runner upgrade to a Git the table does not hold
#                                             fails here, loudly, and opens an audit task.
#
# One `git version` per executable: no download, no build.
set -eu
mode=${1:-}

audited='^git version 2\.5[56]\.[0-9]{1,5}$'
legacy='^git version (0|1|2)\.[0-9]{1,5}\.[0-9]{1,5}$'
apple='^git version [0-9]{1,5}\.[0-9]{1,5}\.[0-9]{1,5} \(Apple Git-[0-9]{1,6}\)$'

line_of() {
  "$1" version 2>/dev/null || {
    echo "error: $1 did not answer 'git version'" >&2
    exit 1
  }
}

# Below 2.54 (major 0 or 1, or 2 with a minor below 54).
below_254() {
  major=$(printf '%s\n' "$1" | sed -E 's/^git version ([0-9]+)\.([0-9]+).*/\1/')
  minor=$(printf '%s\n' "$1" | sed -E 's/^git version ([0-9]+)\.([0-9]+).*/\2/')
  [ "$major" -lt 2 ] || { [ "$major" -eq 2 ] && [ "$minor" -lt 54 ]; }
}

in_table() {
  if printf '%s\n' "$1" | grep -Eq "$audited"; then return 0; fi
  if printf '%s\n' "$1" | grep -Eq "$legacy" && below_254 "$1"; then return 0; fi
  if printf '%s\n' "$1" | grep -Eq "$apple" && below_254 "$1"; then return 0; fi
  return 1
}

case "$mode" in
  audited)
    line=$(line_of git)
    if ! printf '%s\n' "$line" | grep -Eq "$audited"; then
      echo "error: the Git first on PATH ($(command -v git)) says '$line'; the hook-security members need an audited upstream Git (2.55.x or 2.56.x)" >&2
      exit 1
    fi
    echo "audited Git for the hook-security members: $line ($(command -v git))"
    ;;
  sentinel)
    status=0
    seen=""
    for exe in "$(command -v git)" /usr/bin/git; do
      [ -x "$exe" ] || continue
      [ "$exe" = "$seen" ] && continue
      seen=$exe
      line=$(line_of "$exe")
      if in_table "$line"; then
        echo "runner-native Git in the admission table: $exe: $line"
      else
        echo "error: runner-native Git $exe says '$line', which this release's admission table does not hold: audit its configuration-hook events and switches (crates/deep-diff-forge-core/src/git_admission.rs) before the members can trust it" >&2
        status=1
      fi
    done
    exit "$status"
    ;;
  *)
    echo "usage: scripts/git_admission_check.sh audited|sentinel" >&2
    exit 2
    ;;
esac
