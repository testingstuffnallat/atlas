#!/usr/bin/env python3
"""Objects and Biomes — single-purpose Atlas import script."""

from lib.script_main import main, run_script


def run(context, node):
    return run_script("assemble_map_objects", context, node)


if __name__ == "__main__":
    raise SystemExit(main("assemble_map_objects"))
