#!/usr/bin/env python3
"""PDA, Data Box, Tablet and Other Sites — single-purpose Atlas import script."""

from lib.script_main import main, run_script


def run(context, node):
    return run_script("extract_sites", context, node)


if __name__ == "__main__":
    raise SystemExit(main("extract_sites"))
