#!/usr/bin/env python3
"""Small Caves — single-purpose Atlas import script."""

from lib.script_main import main, run_script


def run(context, node):
    return run_script("build_small_caves", context, node)


if __name__ == "__main__":
    raise SystemExit(main("build_small_caves"))
