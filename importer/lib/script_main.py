"""Entry point shared by every file in ``importer/scripts``.

Each script file names exactly one purpose and delegates to the
matching stage function.  Scripts can also be run standalone with a
plan JSON for debugging; the orchestrator normally imports them.
"""

from __future__ import annotations

import argparse
import json
from pathlib import Path


def run_script(script_id: str, context, node: dict):
    from . import stages

    return stages.run(script_id, context, node)


def main(script_id: str, argv=None) -> int:
    parser = argparse.ArgumentParser(description=f"Atlas import script: {script_id}")
    parser.add_argument("--plan", type=Path, required=True)
    parser.add_argument("--node", default="{}")
    args = parser.parse_args(argv)
    from .context import ImportContext

    plan = json.loads(args.plan.read_text(encoding="utf-8"))
    context = ImportContext(plan)
    try:
        result = run_script(script_id, context, json.loads(args.node))
        print(json.dumps({"event": "script-complete", "script": script_id, "result": result}, default=str))
        return 0
    finally:
        context.close()
