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
        if isinstance(entries, list):
            for entry in entries:
                if not isinstance(entry, dict):
                    continue
                tech = _int(entry.get("techType"))
                if tech is not None:
                    rolls.append((tech, _float(entry.get("chance"))))
        default = _int(document.get("defaultTechType"))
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
    if not rolls:
        rolls = [
            (int(tech), None)
            for tech in re.findall(r"\btechType = (\d+)", text)
        ]
    default_match = re.search(r"\bdefaultTechType = (\d+)", text)
    default = int(default_match[1]) if default_match else None
    if not rolls and default is None:
        return None
    return dict(rolls=rolls, default=default)
