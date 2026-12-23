# Agent notes

Standalone **kpm** package for a jailbroken Kindle Oasis 10th gen (`kindlehf`,
firmware 5.16.x “juno”, Mesquite WAF): podcast player with OPML subscriptions
or a server-prepared queue, and Bluetooth playback. The server is a separate
TypeScript project in [`tools/kpod-transcript/`](tools/kpod-transcript/).

## Commands

```sh
just test                 # cargo test -p kpod --lib, then the host e2e suite
just e2e                  # WAF suite and transport geometry; no Kindle
just test-transcript      # tests and typecheck for tools/kpod-transcript
just demo                 # Kindle tour and dist/demo encode; needs ssh kindle
just package              # cross-compile kindlehf + pack .kpkg into dist/
just package <x.y.z>      # bump kpm package version while packing
just toolchain            # once: ~/x-tools kindlehf gcc + liblipc stub
```

Kindle crates **cannot be linked natively** (`liblipc`). Use
`cargo test -p kpod --lib`; do not build `kpodd` on the host. That test does not
compile `src/bin/`. After changing it, type-check for the Kindle target:

```sh
CC_armv7_unknown_linux_gnueabihf=~/x-tools/arm-kindlehf-linux-gnueabihf/bin/arm-kindlehf-linux-gnueabihf-gcc \
  cargo check -p kpod --release --target armv7-unknown-linux-gnueabihf
```

`.kpkg` files under `dist/` are build output.

## Version bumps

KPM only reinstalls when the version changes. After daemon, WAF, or script
edits, bump **all** of:

- `kpm/manifest.json`
- `crates/kpod/Cargo.toml` and `Cargo.lock`
- `kpm/waf/index.html` `?v=` on every stylesheet and script

`just package <x.y.z>` rewrites the kpm bits; still bump the crate version.

## Package shape

Rust LIPC daemon + Mesquite WAF.

| Daemon / LIPC | On-device |
| --- | --- |
| `kpodd` `dev.qingshan.kpodd` | `/mnt/us/kpod` |

Shared Kindle helpers: [`common/`](common/) (`pkg-lib.sh`, `waf-base.js/css`).
Install scripts are POSIX `sh` (Kindle ash). `KEEP_ON_UPGRADE` (`var/` and
`episodes/`) survives reinstall — do not wipe user config.

WAF talks one-way JSON on the LIPC `cmd` property (`sendJsonCmd`) and
**polls** `status.json` in `/var/local/mesquite/kpod/`. No fetch, no sync
LIPC RPC. The daemon also writes `nav.json` (page buttons) and
`transcript.json` (the open transcript) there. WebKit cannot play audio;
`kpodd` decodes in the daemon.

| Path | Holds |
| --- | --- |
| `crates/kpod/src/sync.rs` | `Stores`: sync, queue mirror, downloads, WAF views |
| `crates/kpod/src/playback.rs` | MP3 decode, seek index, stop/switch requests |
| `crates/kpod/src/voice.rs` | "Spoken Word" equalizer and limiter |
| `crates/kpod/src/bin/kpodd/dispatcher.rs` | One arm per `cmd` op |
| `crates/kpod/src/bin/kpodd/worker.rs` | The single sync/download/playback job |
| `crates/kpod/src/bin/kpodd/{queue,transcript,subscriptions}.rs` | Network work off the dispatcher |
| `kpm/waf/{core,views,overlay,script}.js` | State, rendering, pickers and transcript, input |

`common/` is copied between the Kindle app repositories. Change it in all of
them or leave it alone.

## WAF (Mesquite WebKitGTK 1.0.7.2)

- **JS:** ES5 only — `var`, no `const`/`let`, arrows, template literals,
  Promises, `class`, modules.
- **CSS:** CSS2 — no flexbox, grid, or `position:fixed`.
- Prefer `mousedown` over `click` (this WebKit often never delivers
  mouseup/click). Invert a beat (`PRESS_FLASH_MS`) before navigation so
  e-ink shows the tap.
- One overlay at a time (dropdown / modal / error pop).

## Style

- Rust 2021, `cargo fmt`. Host-testable logic in `crates/kpod/src/*.rs`
  (`#[cfg(test)]`); keep `src/bin/kpodd.rs` as the LIPC shell and
  `src/bin/kpodd/` as threads and wiring.
- Lock shared state with `kpodd::lock`. Write device files with
  `kpodd::store::write_atomic`.
- Commit subject: imperative, what changed (“Add kpod feed error row”).
- Comments: short and factual; no changelog narration.
- Do not add a native `cargo build` of Kindle bins to CI-style checks on
  the host.
