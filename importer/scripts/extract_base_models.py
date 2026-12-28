#!/usr/bin/env python3
"""Precursor and Degasi Base Models — single-purpose Atlas import script."""

from lib.script_main import main, run_script


def run(context, node):
    return run_script("extract_base_models", context, node)


if __name__ == "__main__":
    raise SystemExit(main("extract_base_models"))
