#!/usr/bin/env python3
"""Item Properties and Filters — single-purpose Atlas import script."""

from lib.script_main import main, run_script


def run(context, node):
    return run_script("extract_item_data", context, node)


if __name__ == "__main__":
    raise SystemExit(main("extract_item_data"))
