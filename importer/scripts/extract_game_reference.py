#!/usr/bin/env python3
"""Object Reference — single-purpose Atlas import script."""

from lib.script_main import main, run_script


def run(context, node):
    return run_script("extract_game_reference", context, node)


if __name__ == "__main__":
    raise SystemExit(main("extract_game_reference"))
