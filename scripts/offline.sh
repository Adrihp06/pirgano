#!/usr/bin/env bash
# Run a command in a network namespace with loopback only (Linux, needs passwordless sudo).
# Only the local fixtures are reachable from it.
set -euo pipefail
sudo -n unshare --net -- sh -ec '
  ip link set lo up
  exec runuser -u "$SUDO_USER" -- "$@"
' sh "$@"
