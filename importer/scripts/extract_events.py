#!/usr/bin/env python3
"""Event and Radio Entries — single-purpose Atlas import script."""

from lib.script_main import main, run_script


def run(context, node):
    return run_script("extract_events", context, node)


if __name__ == "__main__":
    raise SystemExit(main("extract_events"))
