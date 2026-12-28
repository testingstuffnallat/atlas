#!/usr/bin/env python3
"""Command Rules — single-purpose Atlas import script."""

from lib.script_main import main, run_script


def run(context, node):
    return run_script("extract_commands", context, node)


if __name__ == "__main__":
    raise SystemExit(main("extract_commands"))
