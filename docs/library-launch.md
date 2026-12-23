# Launching kpod from the Kindle Library

Tapping the kpod cover runs `/mnt/us/documents/kpod.sh`, installed from
[`kpm/scriptlets/kpod.sh`](../kpm/scriptlets/kpod.sh).

## Handoff

The scriptlet runs `kpm launch kpod`, then polls appmgrd until
`dev.qingshan.kpod` is active (15 seconds at most). This keeps the launcher
alive through the handoff and avoids its normal Home transition.

`# KeepLibraryEntry` tells the launcher not to touch the document timestamp or
request a Library rescan, which preserves the cover UUID while kpod is open.
Only the locally patched SH_Integration launcher recognizes it, installed on
the test Kindle at `/var/local/ksync-launcher/sh_integration_launcher`. Stock
SH_Integration ignores the line.

## The NEW tag

A script that never went through the reader keeps the Library's NEW tag. The
scriptlet starts [`mark-opened.sh`](../kpm/kpod/scripts/mark-opened.sh) in its
own session. Once kpod is active, it clears the tag for `kpod.sh` in
`/var/local/cc.db`, retries once if the tag returns, and asks the scanner to
refresh the cover. It changes nothing when kpod does not open within 20
seconds or the tag is already gone.

## Closing

The header's close button (`KPP_CLOSE`) comes from `updateChrome` in
`common/waf-base.js`. The system handles it and returns to the Library.
