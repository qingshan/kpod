# End-to-end tests

| File | Purpose |
| --- | --- |
| `kpod_e2e.py` | Entry point for `just e2e` and `just demo` |
| `waf_e2e.js` | Runs the shipped ES5 page in Node with a stubbed DOM |
| `geometry.py` | Finds the eight transport buttons in a framebuffer; the host suite checks that a shorter row is rejected |
| `kindle_lib.py` | `KpodE2E`, `KindlePage`, and `Device`: kpod on a real Kindle, built on the shared `kindle_e2e` package |
| `kindle_demo.py` | The recorded tour |

The first three need no Kindle. The tour measures the transport buttons on the
opening framebuffer and fails when that row is ambiguous, so a layout change
cannot tap Play or Bluetooth at an old coordinate.

See [docs/e2e.md](../../docs/e2e.md) for commands and requirements.
