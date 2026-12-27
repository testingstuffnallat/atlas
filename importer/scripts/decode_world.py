#!/usr/bin/env python3
"""World decode — single-purpose Atlas import script."""

from lib.script_main import main, run_script


def run(context, node):
    return run_script("decode_world", context, node)


if __name__ == "__main__":
    raise SystemExit(main("decode_world"))
