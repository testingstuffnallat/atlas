#!/usr/bin/env python3
"""Aurora Hazards — single-purpose Atlas import script."""

from lib.script_main import main, run_script


def run(context, node):
    return run_script("extract_aurora_hazards", context, node)


if __name__ == "__main__":
    raise SystemExit(main("extract_aurora_hazards"))
