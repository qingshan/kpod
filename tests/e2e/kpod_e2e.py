#!/usr/bin/env python3
"""The single kpod end-to-end entry point.

``just e2e`` runs the host WAF suite and the transport-geometry check. No
Kindle is required. ``just demo`` adds the device tour and renders its video.
"""
import argparse
import subprocess
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
sys.path[:0] = [str(HERE), str(ROOT / "tools")]

import geometry


def scenario(name, fn, *args):
    print("\n== {} ==".format(name), flush=True)
    fn(*args)


def waf_suite():
    subprocess.run(["node", str(HERE / "waf_e2e.js")], cwd=ROOT, check=True)


def host_suite():
    scenario("WAF commands and rendering", waf_suite)
    scenario("transport geometry", geometry.self_check)


def demo_suite():
    # Imported here: these need Pillow and the shared Kindle driver.
    import demo_build
    import kindle_demo
    scenario("Kindle player tour", kindle_demo.main, [])
    scenario("demo video", demo_build.main, [])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--record", action="store_true",
                        help="record the Kindle tour and encode GIF/MP4")
    args = parser.parse_args()
    host_suite()
    if args.record:
        demo_suite()
    print("\nkpod E2E: all selected scenarios passed", flush=True)


if __name__ == "__main__":
    main()
