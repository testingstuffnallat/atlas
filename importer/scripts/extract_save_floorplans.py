#!/usr/bin/env python3
"""Vehicle and Lifepod Floor Plans — single-purpose Atlas import script."""

from lib.script_main import main, run_script


def run(context, node):
    return run_script("extract_save_floorplans", context, node)


if __name__ == "__main__":
    raise SystemExit(main("extract_save_floorplans"))
