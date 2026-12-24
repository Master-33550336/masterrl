#!/bin/sh
# Guided owner run. Keep invite links and access tokens out of the terminal.
set -eu
step() {
  printf '\n%s\nType yes to record a pass. ' "$1"
  read -r answer
  test "$answer" = yes || exit 1
  date -u '+Pass %FT%TZ'
}
step "Laptop A. Confirm WSL2 systemd user services, a trusted TLS certificate and an always-on power setting. Check the team package matches the laptop."
step "Mac and laptop B. Use Test connection with the team address and confirm it is ready. Confirm both use the same Supabase project."
step "Mac. Sign in, connect laptop A through SSH, choose Team, select A, install the server and verify the owner role."
step "Laptop A. Check systemctl --user is-active masterrl-team and curl -fsS http://127.0.0.1:9091/readyz inside WSL2."
step "Mac. Create a researcher invite for the second person's email. On laptop B open it, sign in as that person, trust the server when asked and join. Withdraw a second invite and confirm it no longer works. Confirm the same team on both computers."
step "Enroll one GPU on the team core. Submit two short jobs concurrently under different accounts. Confirm one reservation per device and the waiting person in the queue."
step "Disconnect B. Confirm the unreachable message and that A continues the job. Reconnect B. Confirm the queue and GPU hours recover."
step "On A restart the service. Check both jobs are still present. On the Mac remove B and verify B immediately loses access."
