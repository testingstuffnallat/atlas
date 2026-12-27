#!/usr/bin/env python3
"""Lifepod Spawn Area — single-purpose Atlas import script."""

from lib.script_main import main, run_script


def run(context, node):
    return run_script("extract_lifepod_mask", context, node)


if __name__ == "__main__":
    raise SystemExit(main("extract_lifepod_mask"))
