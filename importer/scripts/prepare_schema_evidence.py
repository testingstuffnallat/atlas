#!/usr/bin/env python3
"""Schema evidence — single-purpose Atlas import script."""

from lib.script_main import main, run_script


def run(context, node):
    return run_script("prepare_schema_evidence", context, node)


if __name__ == "__main__":
    raise SystemExit(main("prepare_schema_evidence"))
