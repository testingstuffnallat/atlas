"""Shared definition of a complete prefab dump.

Resolving a prefab's serialized source needs its GameObject assets:
mature plants and other prefabs without a TechTag are matched by the
authored GameObject name. A MonoBehaviour-only dump therefore cannot
supply component scalars for those prefabs, however complete it looks
to a consumer that only reads components. Every stage that produces
or reuses a prefab dump for component extraction must use these types
and this completeness check, so a stale narrow dump is refreshed
instead of silently yielding empty data on every reimport.

The asset list alone does not prove completeness: AssetStudio can
list assets it did not export (a type-filtered dump's list still
names the filtered-out GameObjects, and batched splits retain listed
assets with no exported file). Completeness therefore requires an
exported GameObject file on disk, not just a listed one. Exported
files are not always flat ``<pathID>.txt`` beside the list either:
batched and load-all dumps nest them under source folders and use
``<name> @<pathID>.txt`` or ``<name>_#<pathID>.txt`` naming, which
the other dump consumers already handle by walking the tree.
"""

import json
import xml.etree.ElementTree as ET
from pathlib import Path

# Identical option string everywhere sharing is intended, so the
# shared export cache serves every consumer from one export.
PREFAB_DUMP_TYPES = "gameObject,monoBehaviour"


def asset_file_stems(name, ident):
    """File stems an exported dump asset may use, most specific first."""
    stems = [str(ident)]
    if name:
        stems += [
            f"{name} @{ident}",
            f"{name}_#{ident}",
            f"{name}_{ident}",
            f"{name}-{ident}",
            f"{ident}_{name}",
            f"{ident}-{name}",
        ]
    return stems


def _entries(folder):
    """(name, type, path_id, source) rows from ``assets.xml``, or None."""
    assets = Path(folder) / "assets.xml"
    if not assets.is_file():
        return None
    try:
        root = ET.parse(assets).getroot()
    except (OSError, ET.ParseError):
        return None
    return [
        (
            entry.findtext("Name"),
            entry.findtext("Type"),
            entry.findtext("PathID"),
            entry.findtext("Source"),
        )
        for entry in root
    ]


def _exported_stems(folder):
    return {
        path.stem
        for pattern in ("*.txt", "*.json")
        for path in Path(folder).rglob(pattern)
        if path.is_file()
        and path.name not in ("asset-index.json", "mesh-index.json")
    }


def _file_present(folder, name, ident, stems=None):
    folder = Path(folder)
    variants = asset_file_stems(name, ident)
    if any(
        (folder / (stem + suffix)).is_file()
        for stem in variants
        for suffix in (".txt", ".json")
    ):
        return True
    if stems is None:
        stems = _exported_stems(folder)
    return any(stem in stems for stem in variants)


def dump_complete(folder):
    """True when ``folder`` holds a dump with exported GameObject assets."""
    entries = _entries(folder)
    if not entries:
        return False
    game_objects = [
        (name, ident)
        for name, kind, ident, _source in entries
        if kind == "GameObject" and ident is not None
    ]
    if not game_objects:
        return False
    mono_behaviours = [
        (name, ident)
        for name, kind, ident, _source in entries
        if kind == "MonoBehaviour" and ident is not None
    ]
    # A partially materialised/split dump can contain the asset list
    # and a GameObject file while every component file is missing;
    # trusting it resolves no prefab.  Completeness needs exported
    # component evidence as well as the GameObject identity.
    stems = _exported_stems(folder)
    return any(
        _file_present(folder, name, ident, stems=stems)
        for name, ident in game_objects
    ) and (
        not mono_behaviours
        or any(
            _file_present(folder, name, ident, stems=stems)
            for name, ident in mono_behaviours
        )
    )


def dump_usable(folder):
    """True when ``folder`` holds a readable index with exported files.

    A bundle with no assets of the requested types exports an empty
    folder with no ``assets.xml`` at all (scenery bundles holding only
    meshes/materials do this). That is an incomplete dump, not a
    reason to abort the whole import: consumers check this before
    parsing and record the prefab unresolved instead. A corrupt or
    truncated index is likewise unusable rather than fatal here, as
    is an index listing assets none of which were exported: parsing
    it would resolve no components and publish empty scalars.
    """
    folder = Path(folder)
    virtual = folder / "asset-index.json"
    if virtual.is_file():
        try:
            rows = json.loads(virtual.read_text(encoding="utf-8-sig"))
        except (OSError, ValueError):
            return False
        if not isinstance(rows, list) or not rows:
            return False
        return any(
            len(row) > 4 and row[4] and Path(row[4]).is_file()
            for row in rows
            if isinstance(row, (list, tuple))
        )
    entries = _entries(folder)
    if not entries:
        return False
    if any(
        _file_present(folder, name, ident, stems=set())
        for name, _kind, ident, _source in entries
        if ident is not None
    ):
        return True
    stems = _exported_stems(folder)
    return any(
        _file_present(folder, name, ident, stems=stems)
        for name, _kind, ident, _source in entries
        if ident is not None
    )
