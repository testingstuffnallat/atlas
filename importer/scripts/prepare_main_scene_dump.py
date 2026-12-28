#!/usr/bin/env python3
"""Main scene dump — single-purpose Atlas import script."""

from lib.script_main import main, run_script


def run(context, node):
    return run_script("prepare_main_scene_dump", context, node)


if __name__ == "__main__":
    raise SystemExit(main("prepare_main_scene_dump"))
