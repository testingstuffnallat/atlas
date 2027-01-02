"""Shared definition of a complete prefab dump.

Resolving a prefab's serialized source needs its GameObject
identity: mature plants and other prefabs without a TechTag are
matched by the authored GameObject name.  GameObject is not an
exportable AssetStudio type, but the asset list names every
GameObject regardless of the type filter, so a MonoBehaviour dump
with its asset list carries both the identity and the component
files.  Every stage that produces or reuses a prefab dump for
component extraction must use these types and this completeness
check, so a stale narrow dump is refreshed instead of silently
yielding empty data on every reimport.

The asset list alone does not prove completeness: AssetStudio can
list assets it did not export (batched splits retain listed assets
with no exported file).  Completeness therefore requires an
exported MonoBehaviour file on disk when components are listed,
not just the listing.  Exported files are not always flat
``<pathID>.txt`` beside the list either: batched and load-all
dumps nest them under source folders and use
``<name> @<pathID>.txt`` or ``<name>_#<pathID>.txt`` naming, which
the other dump consumers already handle by walking the tree.
"""

import json
import xml.etree.ElementTree as ET
from pathlib import Path

# Identical option string everywhere sharing is intended, so the
# shared export cache serves every consumer from one export.
# MonoBehaviour only: AssetStudioModCLI rejects gameObject as an
# export type (empty output, zero exit), and the asset list names
# every GameObject regardless of the type filter, which is the
# identity evidence consumers read.
PREFAB_DUMP_TYPES = "monoBehaviour"


def prefab_stem(prefab_path):
    """Bundle/dump lookup stem for a prefab path.

    The game's prefab bundle filenames remove spaces from the
    prefab filename stem (``Tropical Plant 6a.prefab`` ships as
    ``tropicalplant6a.prefab_*.bundle``) while keeping
    parentheses and underscores.  Every bundle lookup and dump
    folder name derived from a metadata/prefabs.db prefab path
    must use this normalisation, or space-stem prefabs never
    resolve to a bundle and never get a dump.  Display names
    and the game's own exact-stem EntTechData keys do not use
    this; they keep the authored stem.
    """
    return Path(str(prefab_path).replace("\\", "/")).stem.lower().replace(" ", "")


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
    """True when ``folder`` lists GameObjects and exports components."""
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
    # while every component file is missing; trusting it resolves
    # no prefab.  Completeness needs exported component evidence as
    # well as the GameObject identity the list carries (GameObject
    # assets themselves are not exportable, so no file is required
    # for them).
    stems = _exported_stems(folder)
    return not mono_behaviours or any(
        _file_present(folder, name, ident, stems=stems)
        for name, ident in mono_behaviours
    )


def dump_has_exported(folder, kind):
    """True when ``folder`` exports at least one asset of ``kind``.

    Listing alone is not proof: a type-filtered dump lists assets
    it filtered out, so transform consumers must check the file.
    """
    entries = _entries(folder)
    if not entries:
        return False
    stems = _exported_stems(folder)
    return any(
        _file_present(folder, name, ident, stems=stems)
        for name, entry_kind, ident, _source in entries
        if entry_kind == kind and ident is not None
    )


def dump_usable(folder):
    """True when ``folder`` holds a readable index with exported files.

    A direct AssetStudio run on a bundle with no assets of the
    requested types exports an empty folder with no ``assets.xml``
    at all; ExportCache-produced dumps instead keep an info listing,
    so they are listing-only. Either is incomplete here, not a
    reason to abort the whole import: consumers check this before
    parsing and record the prefab unresolved instead. A corrupt or
    truncated index is likewise unusable rather than fatal here, as
    is an index listing assets none of which were exported: parsing
    it would resolve no components and publish empty scalars. Note
    usable means any listed asset file exists; it is not by itself
    component evidence.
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


def dump_scanned(folder):
    """True when ``folder`` proves the prefab was actually scanned.

    Selection test for consumers choosing among dump roots: a
    listing-only dump (parseable index, MonoBehaviours listed, no
    component file exported) must not shadow a complete dump in a
    later root, and alone it counts as unscanned rather than
    component-free.  A dump listing no MonoBehaviour at all does
    prove scanned (the listing is the evidence), preserving the
    no-component prefab case.  Partial dumps (some component files
    present) count scanned, matching dump_complete's threshold.
    Virtual ``asset-index.json`` dumps use
    ``[path_id, name, kind, source, file]`` rows.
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
        mono = [
            row for row in rows
            if isinstance(row, (list, tuple)) and len(row) > 4
            and row[2] == "MonoBehaviour"
        ]
        return not mono or any(
            row[4] and Path(row[4]).is_file() for row in mono
        )
    entries = _entries(folder)
    if not entries:
        return False
    mono = [
        (name, ident)
        for name, kind, ident, _source in entries
        if kind == "MonoBehaviour" and ident is not None
    ]
    if not mono:
        return True
    stems = _exported_stems(folder)
    return any(
        _file_present(folder, name, ident, stems=stems)
        for name, ident in mono
    )
