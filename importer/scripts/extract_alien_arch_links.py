#!/usr/bin/env python3
"""Precursor Arch Links — single-purpose Atlas import script."""

from lib.script_main import main, run_script


def run(context, node):
    return run_script("extract_alien_arch_links", context, node)


if __name__ == "__main__":
    raise SystemExit(main("extract_alien_arch_links"))
