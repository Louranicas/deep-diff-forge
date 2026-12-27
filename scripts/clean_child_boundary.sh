#!/usr/bin/env bash
# The one clean start of the repository's test and fuzz processes (lane PDOOR of 0.11.2, ruling 5,
# A3.1; the block lane GDOOR's ruling 1 part C2 wrote into scripts/fuzz_target.sh, moved here so
# that one mechanism serves every caller). The product's libraries refuse a child-producing call
# while their process holds a descriptor above 2 that is open across `exec` (KI-457, KI-460), and a
# hosted runner hands its steps such descriptors: every test binary that cargo starts, and the
# fuzzer, would inherit them. So the caller's shell closes every one it holds before it starts
# them, and one line on standard error records how many there were before and after (with their
# kinds, never a target).
#
# Sourced: `. scripts/clean_child_boundary.sh` defines `clean_child_boundary LABEL WHAT`, which
# closes them in the calling shell, prints
#   LABEL: inheritable descriptors above 2 before WHAT: N (KINDS); after closing: M
# and returns 2 (after a second line, "LABEL: ... stayed open; WHAT is not started") when one
# stayed open. Run: `scripts/clean_child_boundary.sh
# LABEL WHAT COMMAND [ARGUMENT...]` does the same and then replaces itself with the command.
#
# Off Linux (no /proc) nothing is counted or closed, nor where the shell has no BASHPID (bash
# before 4.0, as macOS ships it): the test reads it as empty under set -u. The libraries' own
# refusal is unchanged: this only keeps a runner's descriptors away from the tests and the fuzzer.
# Runs on bash 3.2.
inheritable_count=0
inheritable_kinds=
count_inheritable() {
  local path n key value flags link
  inheritable_count=0
  inheritable_kinds=
  for path in "/proc/$BASHPID/fd"/*; do
    n=${path##*/}
    [ "$n" -gt 2 ] 2>/dev/null || continue
    flags=
    while read -r key value; do
      if [ "$key" = flags: ]; then flags=$value; fi
    done 2>/dev/null <"/proc/$BASHPID/fdinfo/$n" || continue
    [ -n "$flags" ] || continue
    if (((8#$flags & 8#2000000) == 0)); then
      inheritable_count=$((inheritable_count + 1))
      link=$(readlink "$path" 2>/dev/null) || link=
      case "$link" in /*) link=path ;; *) link=${link%%:*} ;; esac
      inheritable_kinds="$inheritable_kinds ${link:-unknown}"
      if [ "${1:-}" = close ]; then eval "exec $n>&-"; fi
    fi
  done
}
clean_child_boundary() {
  local label=$1 what=$2 before
  if [ -n "${BASHPID:-}" ] && [ -d "/proc/$BASHPID/fd" ]; then
    count_inheritable close
    before="$inheritable_count (${inheritable_kinds# })"
    count_inheritable
    echo "$label: inheritable descriptors above 2 before $what: $before; after closing: $inheritable_count" >&2
    if [ "$inheritable_count" -ne 0 ]; then
      echo "$label: an inheritable descriptor above 2 stayed open; $what is not started" >&2
      return 2
    fi
  fi
  return 0
}
if [ "${BASH_SOURCE[0]}" = "$0" ]; then
  set -u
  if [ $# -lt 3 ]; then
    echo "usage: $0 LABEL WHAT COMMAND [ARGUMENT...]" >&2
    exit 2
  fi
  label=$1 what=$2
  shift 2
  clean_child_boundary "$label" "$what" || exit 2
  exec "$@"
fi
