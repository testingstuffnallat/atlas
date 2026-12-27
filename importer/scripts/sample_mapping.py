#!/usr/bin/env python3
"""Texture Mapping — single-purpose Atlas import script."""

from lib.script_main import main, run_script


def run(context, node):
    return run_script("sample_mapping", context, node)


if __name__ == "__main__":
    raise SystemExit(main("sample_mapping"))
