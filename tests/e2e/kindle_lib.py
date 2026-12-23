#!/usr/bin/env python3
"""The kpod page on a physical Kindle, for the recorded tour.

SSH, `status.json`, framebuffer, and cleanup helpers come from the
`kindle_e2e` package in https://github.com/qingshan/kindle. It is used when
installed, else from a checkout beside this repository.

    with KpodE2E() as test:
        test.launch()
        test.page.wait("status", lambda state: "playing" in state)
        test.page.tap(40, 400)
        test.page.expect(lambda state: state.get("compact") is True)
"""
import json
import shlex
import subprocess
import sys
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]

try:
    import kindle_e2e
except ImportError:
    sys.path.insert(0, str(ROOT.parent / "kindle"))
    try:
        import kindle_e2e
    except ImportError:
        sys.exit("error: the kindle_e2e package is required; clone "
                 "https://github.com/qingshan/kindle to {}".format(ROOT.parent / "kindle"))

LIPC_SERVICE = "dev.qingshan.kpodd"
XINPUT_BINARY = ROOT / "target/kindlehf-x11/bin/kindle_xinput"


class Device(kindle_e2e.Device):
    """The Kindle under test, with kpod commands and logged gestures.

    Gestures are XTEST events from `tools/kindle_xinput.c`, because the LIPC
    `cmd` property reaches the daemon and never the page.
    """

    def __init__(self, host=None):
        super().__init__("kpod", host=host, input_binary=str(XINPUT_BINARY))

    def cmd(self, op):
        """One-way JSON op through the daemon's LIPC `cmd` property."""
        self.ssh("lipc-set-prop {} cmd {}".format(
            LIPC_SERVICE, shlex.quote(json.dumps(op, separators=(",", ":")))))

    def ensure_input(self):
        if not XINPUT_BINARY.exists():
            subprocess.run([str(ROOT / "tools/build-kindle-xinput.sh")], check=True)
        super().ensure_input()

    def gesture(self, commands):
        """Run injected touch or key commands, raising with the log if any failed."""
        self.ensure_input()
        out = self.ssh("DISPLAY=:0 /tmp/kindle_xinput 2>&1 <<'KPOD_INPUT'\n"
                       "{}\nKPOD_INPUT\necho input_status=$?".format(commands.rstrip()),
                       check=False).stdout
        if "input_status=0" not in out:
            raise RuntimeError("gesture injection failed:\n{}".format(out))


class KindlePage(kindle_e2e.Page):
    """The physical WAF.

    ``tap`` is XTEST input. ``command`` is for a daemon op whose on-screen
    control is not part of the step. Screenshots are the framebuffer.
    """

    def command(self, op):
        self.device.cmd(op)

    def wait(self, label, predicate, timeout=30):
        return self.expect(predicate, label, timeout)

    def tap(self, x, y, pause=450):
        super().tap(x, y, pause)

    def screenshot(self, path, settle=0):
        """Save the framebuffer after the e-ink screen has settled."""
        time.sleep(settle)
        return super().screenshot(path)


class KpodE2E:
    """A Kindle session. The screen-saver setting and the foreground app are
    restored on exit."""

    def __init__(self):
        self.device = Device()
        self.page = KindlePage(self.device)
        self.fixture = kindle_e2e.KindleFixture(self.device)

    def launch(self):
        """Open the WAF, detached so it survives the ssh session."""
        self.device.ssh("setsid /var/local/kmc/bin/kpm launch kpod "
                        ">/tmp/kpod-demo-launch.log 2>&1 </dev/null &", check=False)

    def __enter__(self):
        self.fixture.__enter__()
        return self

    def __exit__(self, *exc):
        return self.fixture.__exit__(*exc)
