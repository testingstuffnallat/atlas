#!/usr/bin/env python3
"""World feature census — single-purpose Atlas import script."""

from lib.script_main import main, run_script


def run(context, node):
    return run_script("prepare_world_feature_census", context, node)


if __name__ == "__main__":
    raise SystemExit(main("prepare_world_feature_census"))
