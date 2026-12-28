#!/usr/bin/env python3
"""Statistics — single-purpose Atlas import script."""

from lib.script_main import main, run_script


def run(context, node):
    return run_script("extract_statistics", context, node)


if __name__ == "__main__":
    raise SystemExit(main("extract_statistics"))
