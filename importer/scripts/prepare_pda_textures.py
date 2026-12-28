#!/usr/bin/env python3
"""PDA textures — single-purpose Atlas import script."""

from lib.script_main import main, run_script


def run(context, node):
    return run_script("prepare_pda_textures", context, node)


if __name__ == "__main__":
    raise SystemExit(main("prepare_pda_textures"))
