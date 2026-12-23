# Developing kpod

kpod is a Rust daemon (`kpodd`) and a web page shown by the Kindle's Mesquite
runtime. The optional server is a separate TypeScript project in
[`tools/kpod-transcript/`](../tools/kpod-transcript/README.md).

## Build and test

```sh
just toolchain         # once: kindlehf gcc and a liblipc link stub
just test              # host tests and the page suite; no Kindle needed
just test-transcript   # server tests; run npm ci there once first
just package           # dist/kpod_<version>_kindlehf.kpkg
```

`just package x.y.z` sets the package version. KPM reinstalls a package only
when its version changes.

The daemon links `liblipc`, which exists only on the Kindle, so `cargo build` of
`kpodd` on the host is not supported. `cargo test -p kpod --lib` runs the
portable logic.

## End-to-end tests and demo

`just e2e` runs only the page suite. `just demo` records a tour of the installed
player and encodes `dist/demo/kpod-demo.mp4`. The README tour,
`docs/kpod-demo.gif`, is copied from that render. The Kindle's SSH host is
`kindle`; override it with `KINDLE_E2E_HOST`. The tour does not sync, play, or
edit the queue. See [e2e.md](e2e.md).

For how the Library cover opens the player, see
[library-launch.md](library-launch.md).

## Check feeds from the command line

The page's **Check for new episodes** button sends a command to the daemon. To
send it over SSH:

```sh
lipc-set-prop dev.qingshan.kpodd cmd '{"op":"sync_now"}'
```

## Transcript service API

Any service can supply transcripts if `transcriptApi` points to it and it
answers this request:

```text
GET {transcriptApi}?url={audio}&id={episode}
```

| Status | Meaning |
| --- | --- |
| `200` | The transcript is ready, as WebVTT, SRT, JSON, or plain text |
| `503` | Still working; kpod asks again |
| `502` | The job failed |

If `transcriptApi` already has a query string, kpod's parameters are appended
to it.

## Publish

1. Build with `just package <version>`.
2. Upload the `.kpkg` to the matching GitHub Release, `v<version>`.
3. Run `just publish <version>` to add the download URL to the KPM catalog.

The release workflow does step 3 when `KINDLE_CATALOG_TOKEN` is configured.
Packages stay in GitHub Releases; the catalog stores only their URLs.

The default catalog is `https://github.com/qingshan/kindle.git`; override it
with `KINDLE_CATALOG_REPO`. A private catalog needs `KINDLE_CATALOG_TOKEN`.
