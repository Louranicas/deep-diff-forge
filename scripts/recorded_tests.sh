#!/usr/bin/env bash
# Run a test command and check the attempt records its log holds (registers KI-498, KI-501;
# scripts/hook_attempts.py): the arm64 job's one pass of the workspace's tests, which has no
# scripts/test_step.sh. The output is shown as it comes and kept in a file for the check. Exit
# status: the command's own where it failed, else the check's.
# Usage: scripts/recorded_tests.sh COMMAND [ARGUMENT...]
set -u
[ "$#" -gt 0 ] || { echo "usage: scripts/recorded_tests.sh COMMAND [ARGUMENT...]"; exit 2; }
log=$(mktemp "${TMPDIR:-/var/tmp}/recorded-tests.XXXXXX") || exit 1
trap 'rm -f -- "$log"' EXIT
"$@" 2>&1 | tee "$log"
ran=("${PIPESTATUS[@]}")
[ "${ran[1]}" -eq 0 ] || { echo "recorded_tests.sh: the log could not be kept"; exit 1; }
python3 -I "$(dirname "$0")/hook_attempts.py" --system "$(uname -s)" "$log"
checked=$?
echo "recorded tests: rc=${ran[0]}, attempt records rc=$checked"
[ "${ran[0]}" -eq 0 ] || exit "${ran[0]}"
exit "$checked"
