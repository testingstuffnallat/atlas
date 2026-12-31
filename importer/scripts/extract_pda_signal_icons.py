#!/usr/bin/env python3
"""PDA Signal Icons — single-purpose Atlas import script."""

from lib.script_main import main, run_script


def run(context, node):
    return run_script("extract_pda_signal_icons", context, node)


if __name__ == "__main__":
    raise SystemExit(main("extract_pda_signal_icons"))
