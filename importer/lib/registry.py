"""The import registry: one source for scripts, sections and checkboxes.

Rust embeds the same ``importer/registry.json``.  A checkbox maps to
exact section/artifact ids; the orchestrator expands those to the
single-purpose scripts that produce them plus their named, cached
intermediate prerequisites.  Nothing here expands a selection into a
sibling section: prerequisites are intermediates, never sections.
"""

from __future__ import annotations

import json
from pathlib import Path

import fs_ops

REGISTRY_PATH = fs_ops.normalize_windows_path(Path(__file__).resolve().parents[1]) / "registry.json"
FORMAT_VERSION = 2


def load(path: Path | None = None) -> dict:
    registry = json.loads((path or REGISTRY_PATH).read_text(encoding="utf-8"))
    validate(registry)
    return registry


def validate(registry: dict) -> None:
    if registry.get("format_version") != FORMAT_VERSION:
        raise ValueError("Import registry format is not version 2")
    sections = registry["sections"]
    scripts = registry["scripts"]
    intermediates = registry["intermediates"]
    for name, rows in (
        ("section", sections),
        ("script", scripts),
        ("intermediate", intermediates),
    ):
        ids = [row["key"] if name == "section" else row["id"] for row in rows]
        if len(ids) != len(set(ids)):
            raise ValueError(f"Duplicate {name} id in import registry")
    section_keys = {row["key"] for row in sections}
    script_ids = {row["id"] for row in scripts}
    intermediate_ids = {row["id"] for row in intermediates}
    owned: dict[str, str] = {}
    for section in sections:
        if section["script"] not in script_ids:
            raise ValueError(f"Section {section['key']} has no script")
        for name in section["files"]:
            if name in owned:
                raise ValueError(
                    f"File {name} is owned by both {owned[name]} and {section['key']}"
                )
            owned[name] = section["key"]
        for dependency in section["requires"]:
            if dependency not in section_keys:
                raise ValueError(f"Section {section['key']} requires unknown {dependency}")
        for intermediate in section["intermediates"]:
            if intermediate not in intermediate_ids:
                raise ValueError(
                    f"Section {section['key']} needs unknown intermediate {intermediate}"
                )
    for script in scripts:
        for intermediate in script["inputs"]:
            if intermediate not in intermediate_ids:
                raise ValueError(f"Script {script['id']} needs unknown {intermediate}")
        if script["kind"] == "section" and script["section"] not in section_keys:
            raise ValueError(f"Script {script['id']} names an unknown section")
        for name in script.get("fingerprint_files", []):
            if not isinstance(name, str) or name.startswith("/") or ".." in Path(name).parts:
                raise ValueError(f"Script {script['id']} has invalid fingerprint file")
        phases = script.get("progress_phases", {})
        if not isinstance(phases, dict) or any(
            not isinstance(name, str)
            or not isinstance(share, (int, float))
            or not 0 < share < 1
            for name, share in phases.items()
        ) or sum(phases.values()) >= 1:
            raise ValueError(f"Script {script['id']} has invalid progress phases")
    for intermediate in intermediates:
        if intermediate["script"] not in script_ids:
            raise ValueError(f"Intermediate {intermediate['id']} has no script")
        for dependency in intermediate["inputs"]:
            if dependency not in intermediate_ids:
                raise ValueError(
                    f"Intermediate {intermediate['id']} needs unknown {dependency}"
                )
    # Dependency cycles would make a plan unschedulable; reject them
    # at load rather than deadlocking an import.
    graph = {
        row["id"]: list(row["inputs"]) for row in intermediates
    }
    visiting: set[str] = set()
    visited: set[str] = set()

    def visit(node: str) -> None:
        if node in visited:
            return
        if node in visiting:
            raise ValueError(f"Intermediate dependency cycle at {node}")
        visiting.add(node)
        for dependency in graph[node]:
            visit(dependency)
        visiting.discard(node)
        visited.add(node)

    for node in graph:
        visit(node)


# Registry artifact estimates are the measured Full Terrain 1 m
# values (Mesh Depth at the default 8192 resolution); other
# details/sources scale by expected data volume. Mirrors
# scaled_artifact_estimate in src/import_registry.rs so Python
# progress weighting and Rust header estimates agree.
MESH_DEPTH_BASE_RESOLUTION = 8192


def scaled_artifact_estimate(kind, artifact_id, estimate, mesh_depth_resolution=None):
    if not estimate:
        return estimate
    detail = str(artifact_id).rsplit("-", 1)[-1]
    factor = {
        ("grids", "4m"): 0.08,
        ("grids", "2m"): 0.3,
    }.get((kind, detail))
    if factor is None and kind in ("mesh", "mapping", "mesh-depth"):
        factor = {
            "4m": 0.07,
            "2m": 0.28,
            "1m": 1.0,
            "half": 3.2,
            "third": 6.0,
            "quarter": 10.0,
        }.get(detail, 1.0)
    if factor is None:
        factor = 1.0
    if str(artifact_id).startswith("mini2"):
        factor *= 0.05
    if kind == "mesh-depth" and mesh_depth_resolution:
        factor *= (mesh_depth_resolution / MESH_DEPTH_BASE_RESOLUTION) ** 2
    scaled = dict(estimate)
    if scaled.get("bytes") is not None:
        scaled["bytes"] = round(scaled["bytes"] * factor)
    if scaled.get("seconds") is not None:
        scaled["seconds"] = scaled["seconds"] * max(factor, 0.1)
    return scaled


class Registry:
    def __init__(self, data: dict | None = None):
        self.data = data if data is not None else load()
        validate(self.data)
        self.sections = {row["key"]: row for row in self.data["sections"]}
        self.scripts = {row["id"]: row for row in self.data["scripts"]}
        self.intermediates = {row["id"]: row for row in self.data["intermediates"]}
        self.checkboxes = {row["id"]: row for row in self.data["checkboxes"]}

    def sections_for_game(self, game_id: str) -> list[dict]:
        return [
            row
            for row in self.data["sections"]
            if not row["games"] or game_id in row["games"]
        ]

    def expand_selection(
        self,
        selection: dict,
        game_id: str,
        include_requires: bool = True,
        exact_artifacts: bool = False,
    ) -> dict:
        """Resolve checkboxes/presets/cards to exact sections+artifacts.

        Unknown ids fail closed.  Sections unsupported by the game are
        dropped only when they arrived through a checkbox/preset/card
        (Below Zero has no Subnautica-only overlays); an explicitly
        named unsupported section is an error.
        """
        sections: list[str] = []
        artifacts: list[dict] = []

        def add_section(key: str, explicit: bool) -> None:
            row = self.sections.get(key)
            if row is None:
                raise ValueError("Unknown import section.")
            if row["games"] and game_id not in row["games"]:
                if explicit:
                    game_label = {"below-zero": "Below Zero"}.get(game_id, "Subnautica")
                    raise ValueError(f"{row['label']} is not available for {game_label}.")
                return
            if key not in sections:
                sections.append(key)

        def add_artifact(entry: dict) -> None:
            # Catalogue validation fails closed on traversal ids,
            # non-grid grids, wrong palette ids and Mesh Depth
            # without a named Terrain Grid. A retained Scanner Terrain
            # mapping may still be named by a delete plan
            # (include_requires=False), never by an import.
            import map_artifacts

            map_artifacts.validate_artifact_entry(
                entry, game_id, allow_mini2_mapping=not include_requires
            )
            normalised = {"kind": entry["kind"], "id": entry["id"]}
            if entry.get("grid_id"):
                normalised["grid_id"] = entry["grid_id"]
            if normalised not in artifacts:
                artifacts.append(normalised)

        for key in selection.get("sections", []):
            add_section(key, explicit=True)
        for checkbox_id in selection.get("checkboxes", []):
            checkbox = self.checkboxes.get(checkbox_id)
            if checkbox is None:
                raise ValueError("Unknown import option.")
            for key in checkbox["sections"]:
                add_section(key, explicit=False)
            for entry in checkbox["artifacts"]:
                add_artifact(entry)
        preset = selection.get("basic_preset")
        if preset:
            presets = self.data["basic_presets"]
            if preset not in presets:
                raise ValueError("Unknown Basic Setup preset.")
            spec = presets[preset]
            if game_id in spec:
                spec = spec[game_id]
            for key in spec["sections"]:
                add_section(key, explicit=False)
            for entry in spec["artifacts"]:
                add_artifact(entry)
            for card, enabled in (selection.get("basic_cards") or {}).items():
                if not enabled:
                    continue
                if card not in self.data["basic_cards"]:
                    raise ValueError("Unknown Basic Setup card.")
                for key in self.data["basic_cards"][card]:
                    add_section(key, explicit=False)
        for entry in selection.get("artifacts", []):
            add_artifact(entry)
        # Section prerequisites that are themselves published sections
        # (icons need recipes, audio needs entries, mapping needs its
        # mesh) are added explicitly and visibly in the plan; they are
        # the only section-to-section edges and are declared in the
        # registry, never inferred from file ownership.
        # Deleting a section must not delete its prerequisites:
        # icons/audio/world are independently deletable.
        queue = list(sections) if include_requires else []
        while queue:
            key = queue.pop()
            for dependency in self.sections[key]["requires"]:
                if dependency not in sections:
                    add_section(dependency, explicit=False)
                    queue.append(dependency)
        # Rust Import Data plans already include only missing
        # prerequisites; exact_artifacts prevents ready mesh,
        # palette or grid prerequisites being reimported silently.
        for entry in list(artifacts) if include_requires and not exact_artifacts else []:
            if entry["kind"] == "mapping":
                add_artifact({"kind": "mesh", "id": entry["id"]})
                add_artifact({"kind": "palette", "id": "palette"})
            if entry["kind"] == "mesh-depth":
                if not entry.get("grid_id"):
                    raise ValueError("Mesh Depth requires a Terrain Grid.")
                add_artifact({"kind": "mesh", "id": entry["id"]})
                add_artifact({"kind": "grids", "id": entry["grid_id"]})
        return {"sections": sections, "artifacts": artifacts}

    def script_plan(self, expanded: dict, mesh_depth_resolution=None) -> list[dict]:
        """Ordered script nodes for an expanded selection.

        Nodes carry their dependencies (intermediate ids and section
        keys) so the orchestrator can schedule a DAG.  Intermediates
        are deduplicated; each section/artifact appears once.
        """
        nodes: dict[str, dict] = {}

        def add_intermediate(intermediate_id: str) -> str:
            node_id = f"intermediate:{intermediate_id}"
            if node_id in nodes:
                return node_id
            row = self.intermediates[intermediate_id]
            dependencies = [add_intermediate(dep) for dep in row["inputs"]]
            nodes[node_id] = {
                "id": node_id,
                "script": row["script"],
                "kind": "intermediate",
                "intermediate": intermediate_id,
                "label": row["label"],
                "depends_on": dependencies,
                "resource": self.scripts[row["script"]]["resource"],
                "estimate": self.scripts[row["script"]].get("estimate"),
                "progress_phases": self.scripts[row["script"]].get(
                    "progress_phases", {}
                ),
                "fingerprint_files": self.scripts[row["script"]].get(
                    "fingerprint_files", []
                ),
            }
            return node_id

        for key in expanded["sections"]:
            section = self.sections[key]
            dependencies = [
                add_intermediate(name) for name in section["intermediates"]
            ]
            dependencies += [f"section:{dep}" for dep in section["requires"]]
            nodes[f"section:{key}"] = {
                "id": f"section:{key}",
                "script": section["script"],
                "kind": "section",
                "section": key,
                "label": section["label"],
                "depends_on": dependencies,
                "resource": self.scripts[section["script"]]["resource"],
                "estimate": section.get("estimate"),
                "progress_phases": self.scripts[section["script"]].get(
                    "progress_phases", {}
                ),
                "fingerprint_files": self.scripts[section["script"]].get(
                    "fingerprint_files", []
                ),
            }
        artifact_scripts = {
            "palette": "extract_palette",
            "grids": "build_grid",
            "mesh": "build_mesh",
            "mapping": "sample_mapping",
            "mesh-depth": "build_mesh_depth",
        }
        def artifact_label(entry: dict) -> str:
            """Plain progress label naming source and detail,
            never the raw artifact id."""
            import map_artifacts

            if entry["kind"] == "palette":
                return "Texture Palette"
            option = map_artifacts.BY_ID.get(entry["id"])
            if option is None:
                return self.scripts[artifact_scripts[entry["kind"]]]["purpose"]
            if entry["kind"] == "mesh-depth":
                grid = map_artifacts.BY_ID.get(entry.get("grid_id"))
                grid_label = map_artifacts.label(grid) if grid else "Terrain Grid"
                return (
                    f"Mesh Depth – {map_artifacts.label(option)} Mesh, "
                    f"{grid_label} Grid"
                )
            source, _, detail = map_artifacts.label(option).partition(" – ")
            kind = {"grids": "Grid", "mesh": "Mesh", "mapping": "Mapping"}[
                entry["kind"]
            ]
            return f"{source} {kind} – {detail}"

        def terrain_stream(entry: dict) -> str:
            source = "mini2" if str(entry["id"]).startswith("mini2") else "full"
            node_id = f"intermediate:terrain-stream:{source}"
            if node_id not in nodes:
                nodes[node_id] = {
                    "id": node_id,
                    "script": "prepare_terrain_stream",
                    "kind": "intermediate",
                    "intermediate": "terrain-stream",
                    "source": source,
                    "artifacts": [],
                    "label": (
                        "Scanner Terrain Data"
                        if source == "mini2"
                        else "Full Terrain Data"
                    ),
                    "depends_on": [add_intermediate("world-decode")],
                    "resource": "terrain",
                    "estimate": self._terrain_stream_estimate(source),
                    "progress_phases": self.scripts[
                        "prepare_terrain_stream"
                    ].get("progress_phases", {}),
                }
            if entry not in nodes[node_id]["artifacts"]:
                nodes[node_id]["artifacts"].append(entry)
            return node_id

        for entry in expanded["artifacts"]:
            script = artifact_scripts[entry["kind"]]
            if entry["kind"] in ("grids", "mesh"):
                dependencies = [terrain_stream(entry)]
            else:
                dependencies = [
                    add_intermediate(name)
                    for name in self.scripts[script]["inputs"]
                    if name != "terrain-stream"
                ]
            if entry["kind"] == "grids":
                # Small Caves are part of the grid artifact but have
                # their own script; the grid node depends on it so a
                # grid is never published without its caves.
                cave_id = f"artifact:small-caves:{entry['id']}"
                nodes[cave_id] = {
                    "id": cave_id,
                    "script": "build_small_caves",
                    "kind": "artifact-part",
                    "artifact": {"kind": "small-caves", "id": entry["id"]},
                    "label": "Small Caves – "
                    + artifact_label(entry).replace(" Grid – ", " – "),
                    "depends_on": [terrain_stream(entry)],
                    "resource": "terrain",
                    "estimate": scaled_artifact_estimate(
                        "grids",
                        entry["id"],
                        self.scripts["build_small_caves"].get("estimate"),
                    ),
                    "progress_phases": self.scripts["build_small_caves"].get(
                        "progress_phases", {}
                    ),
                }
                dependencies.append(cave_id)
            if entry["kind"] == "mapping":
                dependencies += [
                    f"artifact:mesh:{entry['id']}",
                    "artifact:palette:palette",
                ]
            if entry["kind"] == "mesh-depth":
                dependencies.append(f"artifact:mesh:{entry['id']}")
                if entry.get("grid_id"):
                    dependencies.append(f"artifact:grids:{entry['grid_id']}")
            node_id = f"artifact:{entry['kind']}:{entry['id']}"
            nodes[node_id] = {
                "id": node_id,
                "script": script,
                "kind": "artifact",
                "artifact": entry,
                "label": artifact_label(entry),
                "depends_on": dependencies,
                "resource": self.scripts[script]["resource"],
                "estimate": scaled_artifact_estimate(
                    entry["kind"],
                    entry["id"],
                    self.scripts[script].get("estimate"),
                    mesh_depth_resolution,
                ),
                "progress_phases": self.scripts[script].get(
                    "progress_phases", {}
                ),
                "fingerprint_files": self.scripts[script].get(
                    "fingerprint_files", []
                ),
            }
        for node in nodes.values():
            node["depends_on"] = [
                dependency
                for dependency in node["depends_on"]
                if dependency in nodes
            ]
        return list(nodes.values())

    def _terrain_stream_estimate(self, source: str):
        estimate = self.scripts["prepare_terrain_stream"].get("estimate")
        if not estimate:
            return estimate
        scaled = dict(estimate)
        if source == "mini2" and scaled.get("seconds") is not None:
            scaled["seconds"] = scaled["seconds"] * 0.08
        return scaled

    def estimate(
        self,
        expanded: dict,
        imported: set[str] | None = None,
        mesh_depth_resolution=None,
    ) -> dict:
        """Checkbox estimate: scripts plus uncached intermediates.

        Bytes sum; time is the critical path through the DAG.
        Unknown estimates contribute nothing and are flagged, never
        invented.  Already-imported current sections estimate zero.
        """
        imported = imported or set()
        nodes = self.script_plan(expanded, mesh_depth_resolution)
        by_id = {node["id"]: node for node in nodes}
        total_bytes = 0
        unknown = False
        for node in nodes:
            if node["kind"] == "section" and node["section"] in imported:
                continue
            estimate = node.get("estimate")
            if not estimate:
                unknown = True
                continue
            if estimate.get("bytes") is None:
                unknown = True
            else:
                total_bytes += estimate["bytes"]

        memo: dict[str, float] = {}

        def critical(node_id: str) -> float:
            if node_id in memo:
                return memo[node_id]
            node = by_id[node_id]
            own = 0.0
            if not (node["kind"] == "section" and node["section"] in imported):
                estimate = node.get("estimate") or {}
                own = float(estimate.get("seconds") or 0)
            memo[node_id] = own + max(
                (critical(dep) for dep in node["depends_on"] if dep in by_id),
                default=0.0,
            )
            return memo[node_id]

        seconds = max((critical(node["id"]) for node in nodes), default=0.0)
        return {"bytes": total_bytes, "seconds": seconds, "unknown": unknown}
