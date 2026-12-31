"""Normalised item/container sizes and equipment types for Inspect.

Pure helpers for extract_tech_info.py, kept separate so the
normalisation rules are unit-testable without a game install.
Values come only from TechData entries and serialized prefab
scalars; nothing here invents a size the game data did not state,
beyond TechData's own documented defaults (1x1 item size,
EquipmentType.None, QuickSlotType.None).
"""

import re


def _axis(value):
    # TechData only records non-default axes; a missing, zero or
    # malformed axis is the game's 1-cell default for that axis.
    if isinstance(value, bool) or not isinstance(value, (int, float)):
        return 1
    value = int(value)
    return value if value >= 1 else 1


def item_size(entry):
    """[width, height] for one TechData entry, per-axis default 1."""
    size = entry.get("itemSize") if isinstance(entry, dict) else None
    if not isinstance(size, dict):
        return [1, 1]
    return [_axis(size.get("x")), _axis(size.get("y"))]


def container_size(width, height):
    """[width, height] from prefab scalars, or None when the
    serialized values are absent or not positive whole cells."""
    result = []
    for value in (width, height):
        if isinstance(value, bool) or not isinstance(value, (int, float)):
            return None
        if int(value) != value or value < 1:
            return None
        result.append(int(value))
    return result


def enum_names(source):
    """Ordinal -> member name from SchemaProbe enum evidence text."""
    if not source:
        return {}
    return {
        int(number): name
        for name, number in re.findall(
            r"^\s*(\w+)\s*=\s*(\d+)", source, re.M
        )
    }


def enum_value(raw, names):
    """Equipment/slot type for one TechData entry.

    Absent and 0 are the game's None default and stay absent in
    the output. A known ordinal becomes its enum member name;
    without evidence for that ordinal the raw value is emitted
    unchanged rather than guessed.
    """
    if raw is None or isinstance(raw, bool) or not isinstance(raw, (int, float)):
        return None
    if int(raw) != raw or raw == 0:
        return None
    return names.get(int(raw), int(raw))


def merge_container_sizes(sizes):
    """Collapse observed container sizes for one tech/entity.

    Returns ("container_size", [w, h]) for a single distinct
    size, ("container_sizes", [[w, h], ...]) sorted when a
    prefab family genuinely carries several, or None when no
    serialized size was observed.
    """
    distinct = sorted({tuple(size) for size in sizes if size})
    if not distinct:
        return None
    if len(distinct) == 1:
        return ("container_size", list(distinct[0]))
    return ("container_sizes", [list(size) for size in distinct])
