"""Canonical planning.json evidence rebuilt from split Tools files.

Fragment-model extraction reads one combined planning document as
tool context. The combined file is build-tree evidence only and is
never published; the split files are the owned outputs.
"""

import json
from pathlib import Path

PLANNING_PARTS = {
    "blueprint-rules": (
        "blueprint-rules.json",
        ("tech_ids", "names", "default_blueprints", "blueprints", "databox_sites_present", "source_enum_sha256"),
    ),
    "scanner-rules": ("scanner-rules.json", ("scanner",)),
    "temperature-rules": ("temperature-rules.json", ("temperature",)),
    "fuel-power-rules": (
        "fuel-power-rules.json",
        ("fuels", "fuel_item_sizes", "reactor_rates", "day"),
    ),
}
PLANNING_IDS = (*PLANNING_PARTS, "command-rules")


def combine_planning(root):
    """Rebuild build-tree planning.json from whichever split files exist."""
    root = Path(root)
    combined = {"schema_version": 1}
    found = False
    for filename, fields in PLANNING_PARTS.values():
        path = root / filename
        if not path.is_file():
            continue
        try:
            document = json.loads(path.read_text(encoding="utf-8-sig"))
        except (OSError, ValueError):
            continue
        if not isinstance(document, dict):
            continue
        found = True
        combined["schema_version"] = document.get("schema_version", 1)
        for field in fields:
            if field in document:
                combined[field] = document[field]
    if found and len(combined) > 1:
        (root / "planning.json").write_text(
            json.dumps(combined, ensure_ascii=False, indent=2, allow_nan=False) + "\n",
            encoding="utf-8",
        )
    return found
