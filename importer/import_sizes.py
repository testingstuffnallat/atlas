"""Measured published import sizes for the copyable import log.

The report is deliberately accounting-based rather than a second
estimate: every row names the published entries it measured, their
logical byte total, file count and allocated bytes where the
filesystem reports blocks.  Option rows can overlap the shared core
dataset and map profiles can duplicate core terrain, so the report
states those overlaps instead of pretending the rows sum to the
dataset total.  That makes an uploaded log usable as exact evidence
when replacing the planning estimates in a later build.
"""

from __future__ import annotations

import json
import os
from pathlib import Path

import data_sections as sections

# First-import Other Data options and the catalog sections whose
# published files belong to each option.  Composite options stay
# composite here so their measured row matches the checkbox Maddy
# selected, while the section rows below retain the finer split.
OPTION_SECTIONS = {
    "encyclopedia": (
        "Encyclopedia entries, images and details",
        ("encyclopedia-entries", "encyclopedia-images", "encyclopedia-details"),
    ),
    "crafting": ("Crafting recipes and icons", ("recipes", "icons")),
    "base-planner": (
        "Base Planning catalogue, rules and models",
        ("base-planner",),
    ),
    "planning": (
        "Blueprint, scanner, temperature and fuel rules",
        ("planning",),
    ),
    "fragment-models": ("Fragment models and textures", ("fragment-models",)),
    "field-guide": ("Farming, food and resource renewal", ("field-guide",)),
    "aurora-models": ("Aurora models and textures", ("aurora-models",)),
    "base-models": ("Alien and Degasi base models", ("base-models",)),
    "object-models": (
        "Wreck, lifepod and static prop models",
        ("object-models",),
    ),
    "event-entries": ("Events and radio message entries", ("event-entries",)),
    "audio": ("Event/radio audio and music", ("audio",)),
    "events": ("Events, radio messages, audio and music", ("event-entries", "audio")),
}

# Timing stage names that correspond to an option.  When events and
# audio were imported as one scheduled group, both option rows carry
# that shared duration and say so in the report notes; inventing a
# split would make the uploaded log look more exact than it is.
OPTION_STAGE = {
    "encyclopedia": "encyclopedia",
    "crafting": "crafting",
    "base-planner": "base-planner",
    "planning": "planning",
    "fragment-models": "fragment-models",
    "field-guide": "field-guide",
    "aurora-models": "aurora-models",
    "base-models": "base-models",
    "object-models": "object-models",
    "event-entries": "event-entries",
    "audio": "audio",
    "events": "events",
}


def _allocated(stat):
    blocks = getattr(stat, "st_blocks", None)
    return int(blocks) * 512 if blocks is not None else None


def _measure_path(path):
    """Logical bytes, allocated bytes, files and symlinks below a path.

    Anything that cannot be stat'ed or listed is counted in
    ``unreadable`` and flags the row as an undercount instead of
    silently presenting a smaller total as exact.
    """
    result = {
        "bytes": 0,
        "allocated_bytes": 0,
        "files": 0,
        "symlinks": 0,
        "unreadable": 0,
    }
    allocated_known = True
    stack = [Path(path)]
    while stack:
        current = stack.pop()
        try:
            stat = current.lstat()
        except OSError:
            result["unreadable"] += 1
            continue
        if current.is_symlink():
            result["symlinks"] += 1
            result["bytes"] += stat.st_size
            allocated = _allocated(stat)
            if allocated is None:
                allocated_known = False
            else:
                result["allocated_bytes"] += allocated
            continue
        if current.is_dir():
            try:
                with os.scandir(current) as entries:
                    stack.extend(Path(entry.path) for entry in entries)
            except OSError:
                result["unreadable"] += 1
                continue
            continue
        if current.is_file():
            result["files"] += 1
            result["bytes"] += stat.st_size
            allocated = _allocated(stat)
            if allocated is None:
                allocated_known = False
            else:
                result["allocated_bytes"] += allocated
    if not allocated_known:
        result["allocated_bytes"] = None
    return result


def measure_entries(root, entries):
    # Overlapping option/section definitions must not double-count
    # a shared entry within one row.
    entries = list(dict.fromkeys(entries))
    root = Path(root)
    total = {
        "bytes": 0,
        "allocated_bytes": 0,
        "files": 0,
        "symlinks": 0,
        "unreadable": 0,
    }
    allocated_known = True
    missing = []
    for entry in entries:
        path = root / entry
        if not path.exists() and not path.is_symlink():
            missing.append(entry)
            continue
        measured = _measure_path(path)
        total["bytes"] += measured["bytes"]
        total["files"] += measured["files"]
        total["symlinks"] += measured["symlinks"]
        total["unreadable"] += measured.get("unreadable", 0)
        if measured["allocated_bytes"] is None:
            allocated_known = False
        else:
            total["allocated_bytes"] += measured["allocated_bytes"]
    if not allocated_known:
        total["allocated_bytes"] = None
    total["entries"] = list(entries)
    total["missing_entries"] = missing
    total["undercount"] = total["unreadable"] > 0
    return total


def measure_tree(root, exclude_top=()):
    root = Path(root)
    if not root.exists():
        return {
            "bytes": 0,
            "allocated_bytes": 0,
            "files": 0,
            "symlinks": 0,
            "entries": [],
            "missing_entries": [],
            "unreadable": 0,
            "undercount": False,
        }
    entries = []
    unreadable_root = 0
    try:
        with os.scandir(root) as children:
            entries = [entry.name for entry in children if entry.name not in exclude_top]
    except OSError:
        entries = []
        unreadable_root = 1
    measured = measure_entries(root, sorted(entries))
    if unreadable_root:
        measured["unreadable"] += unreadable_root
        measured["undercount"] = True
    return measured


def _row(kind, key, label, measured, seconds=None, selected=None, notes=None):
    row = {
        "kind": kind,
        "key": key,
        "label": label,
        "bytes": measured["bytes"],
        "allocated_bytes": measured["allocated_bytes"],
        "files": measured["files"],
        "symlinks": measured["symlinks"],
        "unreadable": measured.get("unreadable", 0),
        "undercount": bool(measured.get("undercount")),
        "seconds": None if seconds is None else round(float(seconds), 3),
        "entries": measured.get("entries", []),
        "missing_entries": measured.get("missing_entries", []),
    }
    if selected is not None:
        row["selected"] = bool(selected)
    if notes:
        row["notes"] = notes
    return row


def _catalog_parts(profile):
    return [
        part
        for part in sections.CATALOG
        if profile.id in part.get("games", ["subnautica", "below-zero"])
    ]


def _map_rows(output, selected_maps, selected_textures, durations):
    try:
        import map_profiles
    except Exception:
        # Present profiles exist but cannot be described: report
        # them as an undercount row instead of claiming none exist.
        folder = output / "map-imports"
        if folder.is_dir() and any(folder.iterdir()):
            measured = measure_entries(output, ["map-imports"])
            measured["unreadable"] += 1
            measured["undercount"] = True
            return [
                {
                    "id": "unknown",
                    "label": "Map profiles",
                    "selected": False,
                    "textures_selected": False,
                    "mesh_ready": False,
                    "textures_ready": False,
                    "mesh_depth_ready": False,
                    "mesh_depth_resolution": 0,
                    "seconds": None,
                    "mesh": measured,
                    "textures": measure_entries(output, []),
                    "mesh_depth": measure_entries(output, []),
                    "total": measured,
                }
            ], ["unknown"]
        return [], []
    rows = []
    selected_order = list(selected_maps or ())
    selected_ids = set(selected_order)
    textured_ids = set(selected_textures or ())
    for option in map_profiles.OPTIONS:
        folder = output / "map-imports" / option["id"]
        if not folder.exists():
            continue
        profile_doc = {}
        try:
            profile_doc = json.loads(
                (folder / "profile.json").read_text(encoding="utf-8-sig")
            )
        except (OSError, ValueError, TypeError):
            profile_doc = {}
        # Measure the tree once and split by the same top-level
        # ownership map_profiles.describe uses, so file counts are
        # exact even for profiles written by older builds.
        mesh_entries = []
        texture_entries = []
        depth_entries = []
        other_entries = []
        listing_unreadable = False
        try:
            with os.scandir(folder) as children:
                for child in children:
                    if child.name == "profile.json":
                        continue
                    if child.name == "terrain-colours":
                        texture_entries.append(child.name)
                    elif child.name == "mesh-depth":
                        depth_entries.append(child.name)
                    elif child.name == "mesh3d" or child.name in map_profiles.MAP_FILES:
                        mesh_entries.append(child.name)
                    else:
                        other_entries.append(child.name)
        except OSError:
            listing_unreadable = True
        mesh = measure_entries(folder, sorted(mesh_entries + other_entries))
        if listing_unreadable:
            mesh["unreadable"] += 1
            mesh["undercount"] = True
        textures = measure_entries(folder, sorted(texture_entries))
        depth = measure_entries(folder, sorted(depth_entries))
        total = measure_tree(folder, exclude_top=("profile.json",))
        duration = durations.get("profile-" + option["id"])
        if duration is None and selected_order and option["id"] == selected_order[0]:
            # The first setup profile is produced by the core map
            # stage; later profiles record their own stage below.
            duration = durations.get("map")
        base = {
            "id": option["id"],
            "label": option.get("label", option["id"]),
            "source": option.get("source"),
            "cell_metres": option.get("cell_metres"),
            "raster_resolution": option.get("raster_resolution"),
            "selected": option["id"] in selected_ids,
            "textures_selected": option["id"] in textured_ids,
            "mesh_ready": bool(profile_doc.get("mesh_ready")),
            "textures_ready": bool(profile_doc.get("textures_ready")),
            "mesh_depth_ready": bool(profile_doc.get("mesh_depth_ready")),
            "mesh_depth_resolution": profile_doc.get("mesh_depth_resolution", 0),
            "seconds": None if duration is None else round(float(duration), 3),
        }
        rows.append(
            {
                **base,
                "mesh": mesh,
                "textures": textures,
                "mesh_depth": depth,
                "total": total,
            }
        )
    return rows, [row["id"] for row in rows]


def build_report(
    output,
    profile,
    *,
    status="complete",
    mode="import",
    selected_options=(),
    selected_maps=(),
    selected_textures=(),
    durations=None,
    total_seconds=None,
):
    output = Path(output)
    durations = dict(durations or {})
    selected = set(selected_options or ())
    parts = _catalog_parts(profile)
    part_by_key = {part["key"]: part for part in parts}

    section_rows = []
    section_measured = {}
    for part in parts:
        measured = measure_entries(output, part["files"])
        section_measured[part["key"]] = measured
        section_rows.append(
            _row(
                "section",
                part["key"],
                part.get("label", part["key"]),
                measured,
                seconds=durations.get(part["key"]),
            )
        )

    option_rows = []
    for key, (label, section_keys) in OPTION_SECTIONS.items():
        if key == "events" and "events" not in selected:
            continue
        if not any(section_key in part_by_key for section_key in section_keys):
            continue
        entries = []
        for section_key in section_keys:
            part = part_by_key.get(section_key)
            if part:
                entries.extend(part["files"])
        measured = measure_entries(output, entries)
        stage = OPTION_STAGE.get(key)
        seconds = durations.get(stage)
        notes = None
        if seconds is None and key in {"event-entries", "audio"}:
            seconds = durations.get("events")
            if seconds is not None:
                notes = "Shared events and audio stage duration; not split."
        option_rows.append(
            _row(
                "option",
                key,
                label,
                measured,
                seconds=seconds,
                selected=key in selected,
                notes=notes,
            )
        )

    map_rows, present_maps = _map_rows(
        output, selected_maps, selected_textures, durations
    )
    dataset = measure_tree(output)
    core = measure_tree(output, exclude_top=("map-imports",))
    profiles = measure_entries(output, ["map-imports"]) if (output / "map-imports").exists() else {
        "bytes": 0,
        "allocated_bytes": 0,
        "files": 0,
        "symlinks": 0,
        "entries": [],
        "missing_entries": ["map-imports"],
        "unreadable": 0,
        "undercount": False,
    }
    catalog_entries = []
    for part in parts:
        catalog_entries.extend(part["files"])
    catalog = measure_entries(output, catalog_entries)
    unassigned = {
        "bytes": max(0, core["bytes"] - catalog["bytes"]),
        "allocated_bytes": None
        if core["allocated_bytes"] is None or catalog["allocated_bytes"] is None
        else max(0, core["allocated_bytes"] - catalog["allocated_bytes"]),
        "files": max(0, core["files"] - catalog["files"]),
        "symlinks": max(0, core["symlinks"] - catalog["symlinks"]),
        "entries": [],
        "missing_entries": [],
        "unreadable": core.get("unreadable", 0) + catalog.get("unreadable", 0),
        "undercount": bool(core.get("undercount") or catalog.get("undercount")),
    }
    selected_option_bytes = sum(
        row["bytes"] for row in option_rows if row.get("selected")
    )
    selected_map_bytes = sum(
        row["total"]["bytes"] for row in map_rows if row["selected"]
    )
    return {
        "format": "atlas-import-sizes/1",
        "status": status,
        "mode": mode,
        "game": profile.id,
        "total_seconds": None
        if total_seconds is None
        else round(float(total_seconds), 3),
        "selected_options": sorted(selected),
        "selected_maps": sorted(selected_maps or ()),
        "selected_textures": sorted(selected_textures or ()),
        "present_maps": present_maps,
        "options": option_rows,
        "sections": section_rows,
        "maps": map_rows,
        "totals": {
            "dataset": dataset,
            "core_dataset_excluding_map_profiles": core,
            "map_profiles": profiles,
            "catalog_sections": catalog,
            "unassigned_core": unassigned,
            "selected_options_bytes": selected_option_bytes,
            "selected_maps_bytes": selected_map_bytes,
        },
        "notes": [
            "Bytes are logical published file bytes; allocated_bytes is filesystem block allocation where reported.",
            "Option rows measure their owned published entries. Shared core data is reported separately.",
            "Map profiles can duplicate core terrain files, so option, core and map rows do not sum to the dataset total.",
            "Rows with undercount=true could not read every published file; their bytes and files are lower bounds.",
            "Hardlinked files are counted in each row that owns them; allocated bytes can therefore double-count shared inodes across rows.",
            "Seconds are stage durations from this import; parallel stages overlap and do not sum to total_seconds.",
        ],
    }


def _human_bytes(value):
    value = float(value)
    for unit in ("B", "KB", "MB", "GB", "TB"):
        if abs(value) < 1024 or unit == "TB":
            return f"{value:.0f} {unit}" if unit == "B" else f"{value:.1f} {unit}"
        value /= 1024
    return f"{value:.1f} TB"


def summary_lines(report):
    lines = [
        "=== Measured import sizes ===",
        f"Status: {report['status']}; game: {report['game']}; mode: {report['mode']}",
    ]
    if report.get("total_seconds") is not None:
        lines.append(f"Total importer time: {report['total_seconds']:.1f} sec")
    lines.append("Selected options and sections, measured published size:")
    for row in report["options"]:
        if not row.get("selected"):
            continue
        seconds = (
            "time not recorded"
            if row["seconds"] is None
            else f"{row['seconds']:.1f} sec"
        )
        lines.append(
            f"  {row['key']}: {row['bytes']:,} bytes "
            f"({_human_bytes(row['bytes'])}), {row['files']:,} files, {seconds}"
        )
    for row in report["maps"]:
        if not row["selected"]:
            continue
        seconds = (
            "time not recorded"
            if row["seconds"] is None
            else f"{row['seconds']:.1f} sec"
        )
        lines.append(
            f"  map {row['id']} mesh: {row['mesh']['bytes']:,} bytes "
            f"({_human_bytes(row['mesh']['bytes'])}), {row['mesh']['files']:,} files"
        )
        lines.append(
            f"  map {row['id']} textures: {row['textures']['bytes']:,} bytes "
            f"({_human_bytes(row['textures']['bytes'])}), "
            f"{row['textures']['files']:,} files"
        )
        if row["mesh_depth"]["bytes"]:
            lines.append(
                f"  map {row['id']} mesh-depth: "
                f"{row['mesh_depth']['bytes']:,} bytes "
                f"({_human_bytes(row['mesh_depth']['bytes'])}), "
                f"{row['mesh_depth']['files']:,} files"
            )
        lines.append(
            f"  map {row['id']} total: {row['total']['bytes']:,} bytes "
            f"({_human_bytes(row['total']['bytes'])}), "
            f"{row['total']['files']:,} files, {seconds}"
        )
    totals = report["totals"]
    if any(
        row.get("undercount")
        for row in [*report["options"], *report["sections"]]
    ) or totals["dataset"].get("undercount"):
        lines.append(
            "Warning: some published files could not be read while measuring; "
            "rows flagged undercount in the JSON table are lower bounds, not exact totals."
        )
    lines.extend(
        [
            "Totals:",
            f"  dataset: {totals['dataset']['bytes']:,} bytes "
            f"({_human_bytes(totals['dataset']['bytes'])}), "
            f"{totals['dataset']['files']:,} files",
            f"  core excluding map profiles: "
            f"{totals['core_dataset_excluding_map_profiles']['bytes']:,} bytes, "
            f"{totals['core_dataset_excluding_map_profiles']['files']:,} files",
            f"  map profiles: {totals['map_profiles']['bytes']:,} bytes, "
            f"{totals['map_profiles']['files']:,} files",
            f"  unassigned core: {totals['unassigned_core']['bytes']:,} bytes, "
            f"{totals['unassigned_core']['files']:,} files",
            "Rows overlap shared core and duplicated map terrain; see the JSON table notes.",
            "Machine-readable measured import size table follows on one line:",
            "ATLAS_IMPORT_SIZES_JSON " + json.dumps(report, sort_keys=True),
            "=== End of measured import sizes ===",
        ]
    )
    return lines
