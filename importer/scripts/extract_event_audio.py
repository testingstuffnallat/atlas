#!/usr/bin/env python3
"""Event Audio and Music — single-purpose Atlas import script."""

from lib.script_main import main, run_script


def run(context, node):
    return run_script("extract_event_audio", context, node)


if __name__ == "__main__":
    raise SystemExit(main("extract_event_audio"))
