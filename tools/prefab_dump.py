"""Shared definition of a complete prefab dump.

Resolving a prefab's serialized source needs its GameObject assets:
mature plants and other prefabs without a TechTag are matched by the
authored GameObject name. A MonoBehaviour-only dump therefore cannot
supply component scalars for those prefabs, however complete it looks
to a consumer that only reads components. Every stage that produces
or reuses a prefab dump for component extraction must use these types
and this completeness check, so a stale narrow dump is refreshed
instead of silently yielding empty data on every reimport.
"""

import json
import xml.etree.ElementTree as ET
from pathlib import Path

# Identical option string everywhere sharing is intended, so the
# shared export cache serves every consumer from one export.
PREFAB_DUMP_TYPES = "gameObject,monoBehaviour"


def dump_complete(folder):
    """True when ``folder`` holds a dump with GameObject assets."""
    assets = Path(folder) / "assets.xml"
    if not assets.is_file():
        return False
    try:
        return "<Type>GameObject</Type>" in assets.read_text(
            encoding="utf-8-sig", errors="replace"
        )
    except OSError:
        return False


def dump_usable(folder):
    """True when ``folder`` holds a readable asset index.

    A bundle with no assets of the requested types exports an empty
    folder with no ``assets.xml`` at all (scenery bundles holding only
    meshes/materials do this). That is an incomplete dump, not a
    reason to abort the whole import: consumers check this before
    parsing and record the prefab unresolved instead. A corrupt or
    truncated index is likewise unusable rather than fatal here.
    """
    folder = Path(folder)
    virtual = folder / "asset-index.json"
    if virtual.is_file():
        try:
            return isinstance(json.loads(virtual.read_text(encoding="utf-8-sig")), list)
        except (OSError, ValueError):
            return False
    assets = folder / "assets.xml"
    if not assets.is_file():
        return False
    try:
        ET.parse(assets)
    except (OSError, ET.ParseError):
        return False
    return True
