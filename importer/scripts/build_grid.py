#!/usr/bin/env python3
"""Terrain Grid — single-purpose Atlas import script."""

from lib.script_main import main, run_script


def run(context, node):
    return run_script("build_grid", context, node)


if __name__ == "__main__":
    raise SystemExit(main("build_grid"))
