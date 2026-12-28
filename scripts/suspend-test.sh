#!/usr/bin/env bash
# Suspends the computer many times in a row, and measures how long the Wi-Fi needs after each time.
#
# suspend-test.sh [COUNT]
#
# It runs in a terminal of a Jamb session with Wi-Fi, 50 times without COUNT. The clock that wakes the computer needs sudo.
set -euo pipefail

count=${1:-50}
asleep=20   # seconds from the alarm to its end, with the time until the computer sleeps
limit=5000  # milliseconds until the Wi-Fi has to be back
longest=60  # seconds until a computer that does not sleep, or a network that does not come back, is a fault
stats=/sys/power/suspend_stats
log=${HOME}/jamb-suspend-test.csv

fail() {
  echo "$1" >&2
  exit 1
}

now() {
  date +%s%3N
}

seconds() {
  printf '%d.%d s' $(($1 / 1000)) $(($1 % 1000 / 100))
}

is_connected() {
  [[ $(nmcli -g GENERAL.STATE device show "${wifi}") == 100* ]]
}

[[ ${count} =~ ^[1-9][0-9]*$ ]] || fail "Usage: suspend-test.sh [COUNT]"
wifi=$(nmcli -g DEVICE,TYPE device | sed -n 's/:wifi$//p' | head -n 1)
[[ -n ${wifi} ]] || fail "This computer does not have a Wi-Fi device."
is_connected || fail "The Wi-Fi is not connected."
jamb=$(pidof jamb-compositor) || fail "Jamb does not run."
sudo -v

echo "round,wifi_ms" > "${log}"
late=0
worst=0
for ((round = 1; round <= count; round++)); do
  before=$(< "${stats}/success")
  sudo rtcwake --mode no --seconds "${asleep}" > /dev/null
  systemctl suspend
  SECONDS=0
  # The kernel counts a suspend after the computer is awake again.
  while [[ $(< "${stats}/success") == "${before}" ]]; do
    ((SECONDS < longest)) || fail "Round ${round}: The computer did not sleep. Last fault: $(< "${stats}/last_failed_dev")"
    sleep 0.05
  done

  awake=$(now)
  while ! is_connected; do
    (($(now) - awake < longest * 1000)) || fail "Round ${round}: The Wi-Fi did not come back."
    sleep 0.1
  done
  time=$(($(now) - awake))
  echo "${round},${time}" >> "${log}"
  echo "Round ${round} of ${count}: Wi-Fi after $(seconds "${time}")"
  ((time <= limit)) || late=$((late + 1))
  ((time <= worst)) || worst=${time}

  [[ $(pidof jamb-compositor) == "${jamb}" ]] || fail "Round ${round}: Jamb has crashed. The journal has the reason."
  sleep 5
done

echo "The longest time was $(seconds "${worst}"), and ${late} of ${count} were over $(seconds "${limit}"). All times are in ${log}."
((late == 0))
