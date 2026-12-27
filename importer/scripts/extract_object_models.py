#!/usr/bin/env python3
"""Wreck, Lifepod and Static Prop Models — single-purpose Atlas import script."""

from lib.script_main import main, run_script


def run(context, node):
    return run_script("extract_object_models", context, node)


if __name__ == "__main__":
    raise SystemExit(main("extract_object_models"))
