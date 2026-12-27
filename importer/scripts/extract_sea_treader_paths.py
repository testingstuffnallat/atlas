#!/usr/bin/env python3
"""Sea Treader Paths — single-purpose Atlas import script."""

from lib.script_main import main, run_script


def run(context, node):
    return run_script("extract_sea_treader_paths", context, node)


if __name__ == "__main__":
    raise SystemExit(main("extract_sea_treader_paths"))
