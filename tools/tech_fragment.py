"""Parse serialized TechFragment defaults from MonoBehaviour dumps.

Game semantics (verified against Assembly-CSharp): ``techList`` is an
ordered list of ``RandomTech`` entries, each with ``techType`` and
``chance``. On start the placeholder rolls entries in order with
``Random.value <= chance``; the first success wins, otherwise
``defaultTechType`` is used. A chosen tech of None (0) logs an error
and the placeholder remains, so tech id 0 is an explicit unknown
outcome that still consumes its chance mass.
"""

import json
import re
import xml.etree.ElementTree as ET
from pathlib import Path


def _int(value):
    try:
        return int(value)
    except (TypeError, ValueError):
        return None


def _float(value):
    try:
        return float(value)
    except (TypeError, ValueError):
        return None


def parse_tech_fragment(text):
    """Return rolls/default for one dump, or None.

    ``rolls`` is a list of ``(tech_id, chance)`` in authored order;
    tech id 0 is an unknown outcome. ``default`` is a tech id, 0 for
    a present-but-unknown fallback, or None when absent.
    """
    if not isinstance(text, str) or not text.strip():
        return None
    if text.lstrip().startswith("{"):
        try:
            document = json.loads(text)
        except ValueError:
            return None
        if not isinstance(document, dict):
            return None
        rolls = []
        entries = document.get("techList")
        if entries is not None and not isinstance(entries, list):
            return None
        for entry in entries or []:
            if not isinstance(entry, dict):
                return None
            tech = _int(entry.get("techType"))
            chance = _float(entry.get("chance"))
            if tech is None or chance is None:
                return None
            rolls.append((tech, chance))
        default = _int(document.get("defaultTechType"))
        if "defaultTechType" in document and default is None:
            return None
        if not rolls and default is None:
            return None
        return dict(rolls=rolls, default=default)
    rolls = [
        (int(tech), float(chance))
        for tech, chance in re.findall(
            r"\btechType = (\d+)\s*\n\s*(?:float )?chance = ([\d.eE+-]+)",
            text,
        )
    ]
    # A techType whose chance did not parse is a parse failure,
    # not a roll with unknown odds: dropping it would hand its
    # chance mass to later rolls and the fallback.
    if len(rolls) != len(re.findall(r"\btechType = \d+", text)):
        return None
    default_match = re.search(r"\bdefaultTechType = (\d+)", text)
    default = int(default_match[1]) if default_match else None
    if not rolls and default is None:
        return None
    return dict(rolls=rolls, default=default)


def structured_record(host, parsed, enum):
    """JSON record for one TechFragment component, or None.

    ``enum`` maps tech id to TechType name. An outcome the enum
    cannot name (id 0, or an id absent from the enum) is kept as
    an explicit unknown: ``tech`` is None and ``tech_id`` keeps
    the serialized id. It is not placement evidence, but the
    component was parsed, so it still counts for coverage; its
    chance mass still shadows later rolls exactly as the game
    rolls it. A missing fallback stays None, distinct from a
    present unknown fallback.
    """
    if not parsed:
        return None
    rolls = []
    for tech, chance in parsed["rolls"]:
        if chance is None or chance != chance or chance in (float("inf"), float("-inf")):
            return None
        rolls.append(
            {"tech": enum.get(tech) if tech else None, "tech_id": tech, "chance": chance}
        )
    default = parsed["default"]
    fallback = None
    if default is not None:
        fallback = {
            "tech": enum.get(default) if default else None,
            "tech_id": default,
        }
    return {"host": host, "rolls": rolls, "fallback": fallback}


def _asset_file_stems(name, ident):
    # Mirrors prefab_dump.asset_file_stems; kept local so this
    # module stays in the Item Properties fingerprint closure
    # only, instead of marking every prefab-dump consumer out of
    # date for an additive helper.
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


def dump_components(folder):
    """MonoBehaviour components in one prefab dump.

    Returns ``(components, unresolved, indexed)``: components are
    ``(name, path_id, path, text)`` in asset-list order,
    unresolved names the MonoBehaviour entries whose exported
    file could not be found or read, and indexed is False when
    the dump has no readable asset list at all. Exported files
    are not always flat ``<pathID>.txt`` beside the list: batched
    and load-all dumps nest them under source folders and use
    ``<name> @<pathID>.txt`` or ``<name>_#<pathID>.txt`` naming,
    and virtual dumps carry an ``asset-index.json`` of
    ``[path_id, name, kind, source, file]`` rows instead of
    ``assets.xml``. Resolving only the flat numeric name silently
    dropped nearly every component of a batched dump.
    """
    folder = Path(folder)
    virtual = folder / "asset-index.json"
    entries = []
    if virtual.is_file():
        try:
            rows = json.loads(virtual.read_text(encoding="utf-8-sig"))
        except (OSError, ValueError):
            return [], [], False
        if not isinstance(rows, list):
            return [], [], False
        for row in rows:
            if not isinstance(row, (list, tuple)) or len(row) < 5:
                continue
            ident, name, kind, _source, path = row[:5]
            if kind == "MonoBehaviour":
                entries.append((name, ident, Path(path) if path else None))
    else:
        assets = folder / "assets.xml"
        if not assets.is_file():
            return [], [], False
        try:
            listed = list(ET.parse(assets).getroot())
        except (OSError, ET.ParseError):
            return [], [], False
        by_stem = {}
        for pattern in ("*.txt", "*.json"):
            for path in folder.rglob(pattern):
                if path.is_file() and path.name not in (
                    "asset-index.json",
                    "mesh-index.json",
                    "render-state.json",
                    "atlas-export-cache.json",
                ):
                    by_stem.setdefault(path.stem, []).append(path)
        for paths in by_stem.values():
            # Flat beside the list first, then shortest nested path.
            paths.sort(key=lambda path: (len(path.parts), str(path)))
        for asset in listed:
            name = asset.findtext("Name")
            ident = asset.findtext("PathID")
            if asset.findtext("Type") != "MonoBehaviour" or ident is None:
                continue
            candidates = [
                path
                for stem in _asset_file_stems(name, ident)
                for path in by_stem.get(stem, [])
            ]
            entries.append((name, ident, candidates[0] if candidates else None))
    components = []
    unresolved = []
    seen = set()
    for name, ident, path in entries:
        if path is None or not path.is_file():
            unresolved.append(name)
            continue
        key = (name, str(ident), str(path))
        if key in seen:
            continue
        seen.add(key)
        try:
            text = path.read_text(errors="replace", encoding="utf-8-sig")
        except OSError:
            unresolved.append(name)
            continue
        components.append((name, ident, path, text))
    return components, unresolved, True
