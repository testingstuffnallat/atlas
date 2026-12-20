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
