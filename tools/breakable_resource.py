"""Parse serialized BreakableResource defaults from MonoBehaviour dumps.

Game semantics (verified against Assembly-CSharp): ``prefabList`` is an
ordered list of ``RandomPrefab`` entries, each with ``prefabTechType``
and ``chance``. Breaking rolls ``numChances`` times; each roll tests
entries in order with PlayerEntropy and spawns the first success. If
no roll succeeds, ``defaultPrefabTechType`` spawns instead. Every list
entry and the default are therefore possible yields.

Flattened scalar extraction keeps only the first ``prefabTechType`` /
``chance`` pair, which silently drops later list entries (shale chunks
showed Gold and Diamond but lost Lithium), so consumers must parse
the full document here instead.
"""

import json
import re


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


def parse_breakable_resource(text):
    """Return drops/default/rolls/hits for one dump, or None.

    ``drops`` is a list of ``(tech_id, chance)`` in authored order.
    ``default`` is a tech id or None. Unknown fields stay None.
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
        drops = []
        entries = document.get("prefabList")
        if isinstance(entries, list):
            for entry in entries:
                if not isinstance(entry, dict):
                    continue
                tech = _int(entry.get("prefabTechType"))
                if tech:
                    drops.append((tech, _float(entry.get("chance"))))
        default = _int(document.get("defaultPrefabTechType")) or None
        if not drops and not default:
            return None
        return dict(
            drops=drops,
            default=default,
            num_chances=_int(document.get("numChances")),
            hits_to_break=_int(document.get("hitsToBreak")),
        )
    drops = [
        (int(tech), float(chance))
        for tech, chance in re.findall(
            r"\bprefabTechType = (\d+)\s*\n\s*(?:float )?chance = ([\d.eE+-]+)",
            text,
        )
        if int(tech)
    ]
    # Entries whose chance line is missing or reordered still yield.
    if not drops:
        drops = [
            (int(tech), None)
            for tech in re.findall(r"\bprefabTechType = (\d+)", text)
            if int(tech)
        ]
    default_match = re.search(r"\bdefaultPrefabTechType = (\d+)", text)
    default = int(default_match[1]) if default_match and int(default_match[1]) else None
    if not drops and not default:
        return None

    def field(name):
        match = re.search(r"\b" + name + r" = (-?\d+)", text)
        return int(match[1]) if match else None

    return dict(
        drops=drops,
        default=default,
        num_chances=field("numChances"),
        hits_to_break=field("hitsToBreak"),
    )


def breakable_yield_ids(parsed):
    """All possible yield tech ids: list entries in order, then default."""
    if not parsed:
        return []
    ids = [tech for tech, _chance in parsed["drops"]]
    if parsed.get("default"):
        ids.append(parsed["default"])
    return list(dict.fromkeys(ids))


def breakable_signature(parsed):
    """Identity tuple for matching a nested chunk to its prefab tech."""
    if not parsed:
        return None
    return (
        tuple(parsed["drops"]),
        parsed.get("default"),
        parsed.get("num_chances"),
        parsed.get("hits_to_break"),
    )
