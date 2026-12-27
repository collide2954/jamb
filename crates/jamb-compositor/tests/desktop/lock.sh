#!/bin/sh
# The program that the compositor starts in the tests in place of the lock screen. It repeats what the test writes.
set -e
input="$JAMB_TEST/lock-input"
[ -p "$input" ] || mkfifo "$input"
echo "$$" >> "$JAMB_TEST/lock-screens"
exec cat "$input"
