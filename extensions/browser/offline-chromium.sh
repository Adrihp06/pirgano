#!/bin/sh
# Start Chromium in an empty network namespace: no route to anything, not even loopback.
# Playwright drives it over inherited pipes, which do not need a network.
# If the namespace cannot be created, Chromium never starts (fail closed).
exec unshare --user --map-current-user --net -- "${PIRGANO_BROWSER_CHROMIUM:?}" "$@"
