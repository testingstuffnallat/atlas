#!/usr/bin/env python3
"""Fragment Models and Textures — single-purpose Atlas import script."""

from lib.script_main import main, run_script


def run(context, node):
    return run_script("extract_fragment_models", context, node)


if __name__ == "__main__":
    raise SystemExit(main("extract_fragment_models"))
