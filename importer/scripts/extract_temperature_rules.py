#!/usr/bin/env python3
"""Temperature Rules — single-purpose Atlas import script."""

from lib.script_main import main, run_script


def run(context, node):
    return run_script("extract_temperature_rules", context, node)


if __name__ == "__main__":
    raise SystemExit(main("extract_temperature_rules"))
