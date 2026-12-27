#!/usr/bin/env python3
"""Fuel and Power Rules — single-purpose Atlas import script."""

from lib.script_main import main, run_script


def run(context, node):
    return run_script("extract_fuel_power_rules", context, node)


if __name__ == "__main__":
    raise SystemExit(main("extract_fuel_power_rules"))
