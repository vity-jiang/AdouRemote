#!/usr/bin/env bash
set -euo pipefail
cd /etc/adou-hub
# Do not accidentally enable wildcard registration on a later restart.
if grep -q -F '*' members.txt; then
    echo "Wildcard registration is disabled for this service" >&2
    exit 1
fi
export DESKLAB_PFX_PASSWORD
DESKLAB_PFX_PASSWORD=$(<pfx-password)
exec /usr/bin/dotnet /opt/adou-hub/DeskHub.dll 0.0.0.0 46371 hub.pfx members.txt --p2p
