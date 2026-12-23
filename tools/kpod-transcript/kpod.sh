#!/bin/sh
# Manage the kpod server. Runs on this machine, or over SSH when KPOD_HOST is
# set in kpod.local.env beside this script (see kpod.local.env.example).
set -eu

here=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
[ ! -f "$here/kpod.local.env" ] || . "$here/kpod.local.env"
host=${KPOD_HOST:-}
node=${KPOD_NODE:-node}

if [ -z "$host" ]; then
    cd "$here"
    printf '%s\0' "$@" | "$node" --import tsx internal/kpod-cli.ts
    exit
fi
# Send arguments through stdin so feed URLs and search terms never enter a remote shell.
printf '%s\0' "$@" | ssh -T -o BatchMode=yes "$host" \
    "cd ${KPOD_DIR:-/srv/kpod} && $node --import tsx internal/kpod-cli.ts"
