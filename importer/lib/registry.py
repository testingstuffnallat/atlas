"""The import registry: one source for scripts, sections and checkboxes.

Rust embeds the same ``importer/registry.json``.  A checkbox maps to
exact section/artifact ids; the orchestrator expands those to the
single-purpose scripts that produce them plus their named, cached
intermediate prerequisites.  Nothing here expands a selection into a
sibling section: prerequisites are intermediates, never sections.
"""

from __future__ import annotations

import ast
import hashlib
import json
import math
from pathlib import Path

import fs_ops

REGISTRY_PATH = fs_ops.normalize_windows_path(Path(__file__).resolve().parents[1]) / "registry.json"
FORMAT_VERSION = 2
RESOURCE_CAPS = {"cpu": 4, "assetstudio": 2, "terrain": 1, "io": 1}
SCRIPT_KINDS = {"section", "intermediate", "artifact"}
ESTIMATE_BASES = {"measured", "estimated", "cold-estimated"}
GAME_IDS = {"subnautica", "below-zero"}
ARTIFACT_KINDS = {"palette", "grids", "mesh", "mapping", "mesh-depth"}


def load(path: Path | None = None) -> dict:
    registry = json.loads((path or REGISTRY_PATH).read_text(encoding="utf-8"))
    validate(registry)
    return registry


def _require(condition, message):
    if not condition:
        raise ValueError(message)


def _validate_estimate(owner, estimate):
    _require(isinstance(estimate, dict), f"{owner} has no estimate")
    _require(
        set(estimate) <= {"bytes", "seconds", "basis"},
        f"{owner} estimate has unknown fields",
    )
    for field in ("bytes", "seconds"):
        value = estimate.get(field)
        _require(
            isinstance(value, (int, float))
            and not isinstance(value, bool)
            and math.isfinite(value)
            and value >= 0,
            f"{owner} estimate {field} is invalid",
        )
    _require(
        estimate.get("basis") in ESTIMATE_BASES,
        f"{owner} estimate basis is invalid",
    )


def _validate_artifact_entry(owner, entry):
    _require(isinstance(entry, dict), f"{owner} artifact is invalid")
    _require(
        set(entry) <= {"kind", "id", "grid_id"},
        f"{owner} artifact has unknown fields",
    )
    _require(entry.get("kind") in ARTIFACT_KINDS, f"{owner} artifact kind is unknown")
    _require(
        isinstance(entry.get("id"), str) and entry["id"],
        f"{owner} artifact id is invalid",
    )
    if entry["kind"] == "mesh-depth":
        _require(
            isinstance(entry.get("grid_id"), str) and entry["grid_id"],
            f"{owner} Mesh Depth artifact has no grid",
        )
    else:
        _require("grid_id" not in entry, f"{owner} artifact has a stray grid_id")


def validate(registry: dict) -> None:
    """Fail closed on any registry inconsistency.

    The registry is the most-edited import file and both languages
    consume it; a typo must be a load-time error, never a silently
    dropped dependency or a section that estimates as free.
    """
    _require(isinstance(registry, dict), "Import registry is not an object")
    _require(
        set(registry)
        == {
            "format_version", "intermediates", "scripts", "sections",
            "checkboxes", "basic_presets", "basic_cards",
        },
        "Import registry has unknown or missing fields",
    )
    _require(
        registry.get("format_version") == FORMAT_VERSION,
        "Import registry format is not version 2",
    )
    sections = registry["sections"]
    scripts = registry["scripts"]
    intermediates = registry["intermediates"]
    checkboxes = registry["checkboxes"]
    for name, rows in (
        ("section", sections),
        ("script", scripts),
        ("intermediate", intermediates),
        ("checkbox", checkboxes),
    ):
        _require(isinstance(rows, list) and rows, f"Import registry {name}s missing")
        _require(
            all(isinstance(row, dict) for row in rows),
            f"Import registry {name} row is invalid",
        )
        ids = [row.get("key") if name == "section" else row.get("id") for row in rows]
        _require(
            all(isinstance(value, str) and value for value in ids),
            f"Import registry {name} id is invalid",
        )
        _require(len(ids) == len(set(ids)), f"Duplicate {name} id in import registry")
    section_keys = {row["key"] for row in sections}
    script_ids = {row["id"] for row in scripts}
    intermediate_ids = {row["id"] for row in intermediates}
    scripts_by_id = {row["id"]: row for row in scripts}

    owned: dict[str, str] = {}
    for section in sections:
        _require(
            set(section)
            == {
                "key", "group", "label", "files", "games", "script",
                "intermediates", "requires", "unfinished", "default", "estimate",
            },
            f"Section {section['key']} has unknown or missing fields",
        )
        _require(
            isinstance(section["group"], str) and section["group"]
            and isinstance(section["label"], str) and section["label"],
            f"Section {section['key']} label is invalid",
        )
        _require(
            isinstance(section["files"], list)
            and section["files"]
            and len(section["files"]) == len(set(section["files"]))
            and all(
                isinstance(name, str)
                and name
                and not name.startswith(("/", "."))
                and ".." not in Path(name).parts
                and "/" not in name
                for name in section["files"]
            ),
            f"Section {section['key']} files are invalid",
        )
        _require(
            isinstance(section["games"], list)
            and set(section["games"]) <= GAME_IDS
            and len(section["games"]) == len(set(section["games"])),
            f"Section {section['key']} games are invalid",
        )
        _require(
            isinstance(section["unfinished"], bool)
            and isinstance(section["default"], bool),
            f"Section {section['key']} flags are invalid",
        )
        _validate_estimate(f"Section {section['key']}", section["estimate"])
        _require(section["script"] in script_ids, f"Section {section['key']} has no script")
        script = scripts_by_id[section["script"]]
        _require(
            script.get("kind") == "section" and script.get("section") == section["key"],
            f"Section {section['key']} script does not name it back",
        )
        _require(
            isinstance(section["intermediates"], list)
            and len(section["intermediates"]) == len(set(section["intermediates"]))
            and set(section["intermediates"]) == set(script.get("inputs") or []),
            f"Section {section['key']} intermediates do not match its script inputs",
        )
        for name in section["files"]:
            _require(
                name not in owned,
                f"File {name} is owned by both {owned.get(name)} and {section['key']}",
            )
            owned[name] = section["key"]
        _require(
            isinstance(section["requires"], list)
            and len(section["requires"]) == len(set(section["requires"]))
            and section["key"] not in section["requires"],
            f"Section {section['key']} requires are invalid",
        )
        for dependency in section["requires"]:
            _require(
                dependency in section_keys,
                f"Section {section['key']} requires unknown {dependency}",
            )
        for intermediate in section["intermediates"]:
            _require(
                intermediate in intermediate_ids,
                f"Section {section['key']} needs unknown intermediate {intermediate}",
            )

    # Section requires graph must be acyclic (expand_selection walks it).
    requires_graph = {row["key"]: list(row["requires"]) for row in sections}
    _validate_acyclic(requires_graph, "Section requires")

    for script in scripts:
        _require(
            set(script)
            <= {
                "id", "purpose", "kind", "section", "intermediate", "path",
                "resource", "inputs", "estimate", "progress_phases",
                "fingerprint_files",
            },
            # No maintained code_fingerprint: the expected value is
            # derived from the extractor closure (Python at publish,
            # build.rs at build), so a stored copy can only go stale.
            f"Script {script['id']} has unknown fields",
        )
        _require(
            isinstance(script.get("purpose"), str) and script["purpose"],
            f"Script {script['id']} purpose is invalid",
        )
        _require(script.get("kind") in SCRIPT_KINDS, f"Script {script['id']} kind is unknown")
        _require(
            script.get("resource") in RESOURCE_CAPS,
            f"Script {script['id']} resource is unknown",
        )
        _require(
            script.get("path") == f"importer/scripts/{script['id']}.py",
            f"Script {script['id']} path does not match its id",
        )
        _require(
            isinstance(script.get("inputs"), list)
            and len(script["inputs"]) == len(set(script["inputs"])),
            f"Script {script['id']} inputs are invalid",
        )
        for intermediate in script["inputs"]:
            _require(
                intermediate in intermediate_ids or intermediate == "terrain-stream",
                f"Script {script['id']} needs unknown {intermediate}",
            )
        if script["kind"] == "section":
            _require(
                script.get("section") in section_keys and "intermediate" not in script,
                f"Script {script['id']} names an unknown section",
            )
        elif script["kind"] == "intermediate":
            _require(
                script.get("intermediate") in intermediate_ids
                and "section" not in script,
                f"Script {script['id']} names an unknown intermediate",
            )
        else:
            _require(
                "section" not in script and "intermediate" not in script,
                f"Script {script['id']} artifact row is invalid",
            )
        for name in script.get("fingerprint_files", []):
            _require(
                isinstance(name, str)
                and name
                and not name.startswith("/")
                and ".." not in Path(name).parts,
                f"Script {script['id']} has invalid fingerprint file",
            )
        _validate_estimate(f"Script {script['id']}", script.get("estimate"))
        phases = script.get("progress_phases", {})
        _require(
            isinstance(phases, dict)
            and all(
                isinstance(name, str)
                and name
                and isinstance(share, (int, float))
                and not isinstance(share, bool)
                and math.isfinite(share)
                and 0 < share < 1
                for name, share in phases.items()
            )
            and sum(phases.values()) < 1,
            f"Script {script['id']} has invalid progress phases",
        )

    for intermediate in intermediates:
        _require(
            set(intermediate) == {"id", "label", "script", "inputs"},
            f"Intermediate {intermediate['id']} has unknown or missing fields",
        )
        _require(
            isinstance(intermediate["label"], str) and intermediate["label"],
            f"Intermediate {intermediate['id']} label is invalid",
        )
        _require(
            intermediate["script"] in script_ids,
            f"Intermediate {intermediate['id']} has no script",
        )
        script = scripts_by_id[intermediate["script"]]
        _require(
            script.get("kind") == "intermediate"
            and script.get("intermediate") == intermediate["id"],
            f"Intermediate {intermediate['id']} script does not name it back",
        )
        _require(
            isinstance(intermediate["inputs"], list)
            and len(intermediate["inputs"]) == len(set(intermediate["inputs"]))
            and set(intermediate["inputs"]) == set(script.get("inputs") or []),
            f"Intermediate {intermediate['id']} inputs do not match its script inputs",
        )
        for dependency in intermediate["inputs"]:
            _require(
                dependency in intermediate_ids,
                f"Intermediate {intermediate['id']} needs unknown {dependency}",
            )
    _validate_acyclic(
        {row["id"]: list(row["inputs"]) for row in intermediates},
        "Intermediate dependency",
    )

    for checkbox in checkboxes:
        _require(
            set(checkbox) == {"id", "label", "sections", "artifacts"},
            f"Checkbox {checkbox['id']} has unknown or missing fields",
        )
        _require(
            isinstance(checkbox["label"], str) and checkbox["label"],
            f"Checkbox {checkbox['id']} label is invalid",
        )
        _validate_section_list(f"Checkbox {checkbox['id']}", checkbox["sections"], section_keys)
        _require(
            isinstance(checkbox["artifacts"], list),
            f"Checkbox {checkbox['id']} artifacts are invalid",
        )
        for entry in checkbox["artifacts"]:
            _validate_artifact_entry(f"Checkbox {checkbox['id']}", entry)

    presets = registry["basic_presets"]
    _require(isinstance(presets, dict) and presets, "Basic presets missing")
    for preset_id, preset in presets.items():
        _require(isinstance(preset, dict) and preset, f"Basic preset {preset_id} is invalid")
        specs = (
            [preset[game] for game in preset if game in GAME_IDS]
            if set(preset) <= GAME_IDS
            else [preset]
        )
        _require(specs, f"Basic preset {preset_id} is invalid")
        for spec in specs:
            _require(
                isinstance(spec, dict) and set(spec) == {"sections", "artifacts"},
                f"Basic preset {preset_id} has unknown or missing fields",
            )
            _validate_section_list(f"Basic preset {preset_id}", spec["sections"], section_keys)
            _require(
                isinstance(spec["artifacts"], list),
                f"Basic preset {preset_id} artifacts are invalid",
            )
            for entry in spec["artifacts"]:
                _validate_artifact_entry(f"Basic preset {preset_id}", entry)

    cards = registry["basic_cards"]
    _require(isinstance(cards, dict) and cards, "Basic cards missing")
    for card_id, card_sections in cards.items():
        _validate_section_list(f"Basic card {card_id}", card_sections, section_keys)


def _validate_section_list(owner, values, section_keys):
    _require(
        isinstance(values, list) and len(values) == len(set(values)),
        f"{owner} sections are invalid",
    )
    for key in values:
        _require(key in section_keys, f"{owner} names unknown section {key}")


def _validate_acyclic(graph, label):
    visiting: set[str] = set()
    visited: set[str] = set()

    def visit(node: str) -> None:
        if node in visited:
            return
        _require(node not in visiting, f"{label} cycle at {node}")
        visiting.add(node)
        for dependency in graph.get(node, []):
            visit(dependency)
        visiting.discard(node)
        visited.add(node)

    for node in graph:
        visit(node)



# ---------------------------------------------------------------- code fingerprints
#
# A section's published manifest records the code fingerprint of the
# script that produced it. The value is derived, never maintained:
# Python computes it from the real extractor closure at publish
# time, and build.rs hashes the same closure at build time so Rust
# status can compare without running Python. The closure is the
# wrapper, the stage plumbing, every tool the stage (and its
# intermediates) names, those tools' sibling imports/literals,
# declared fingerprint files and helper sources. Shipping an
# extractor fix therefore marks existing sections Out of Date
# instead of leaving wrong data labelled Imported, with no stored
# fingerprint to forget to regenerate.
#
# The one generated input is the closure file list itself
# (importer/code_fingerprint_files.json, read by build.rs and
# shipped in packages). Content edits need no regeneration for
# correctness; only a change to which files are in a closure
# does, plus the recorded per-file digests the packaged importer
# falls back to for closure files that do not ship (the
# SchemaProbe source; its helper ships prebuilt):
#   PYTHONPATH=importer python3 -m lib.registry --write-fingerprint-files
# A test recomputes the list and the packaging gate recomputes
# list and digests, so forgetting fails CI or packaging; and if a
# stale list or digest ever shipped, the Python and Rust hashes
# would disagree and sections would read Out of Date (fail
# closed), never falsely Imported.

_CODE_SUFFIXES = {".py", ".cpp", ".h", ".cs"}
_fingerprint_memo: dict = {}


def _repo_root() -> Path:
    return Path(__file__).resolve().parents[2]


def _stage_function_literals(root: Path) -> dict[str, tuple[set[str], set[str]]]:
    """Per stage function: (code-file literals, importer methods called).

    Follows calls to sibling stage helpers transitively, so a section
    that reaches a tool through ``_ensure_*``/``_planning_tool`` still
    fingerprints that tool.
    """
    memo_key = ("stage", str(root))
    if memo_key in _fingerprint_memo:
        return _fingerprint_memo[memo_key]
    stages_path = root / "importer/lib/stages.py"
    tree = ast.parse(stages_path.read_text(encoding="utf-8-sig"))
    functions = {
        node.name: node
        for node in tree.body
        if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef))
    }
    direct: dict[str, tuple[set[str], set[str], set[str]]] = {}
    for name, node in functions.items():
        literals, methods, calls = set(), set(), set()
        for child in ast.walk(node):
            if isinstance(child, ast.Constant) and isinstance(child.value, str):
                if Path(child.value).suffix in _CODE_SUFFIXES:
                    literals.add(Path(child.value).name)
            elif isinstance(child, ast.Call):
                func = child.func
                if isinstance(func, ast.Name) and func.id in functions:
                    calls.add(func.id)
                elif isinstance(func, ast.Attribute):
                    methods.add(func.attr)
        # Helper binaries are reached through importer accessors, not
        # file literals.
        if "schema_probe_path" in methods:
            literals.add("SchemaProbe/Program.cs")
        if "terrain_probe" in methods:
            literals.add("TerrainProbe/Program.cs")
        direct[name] = (literals, methods, calls)
    resolved: dict[str, tuple[set[str], set[str]]] = {}

    def resolve(name: str, visiting=frozenset()):
        if name in resolved:
            return resolved[name]
        if name not in direct or name in visiting:
            return set(), set()
        literals, methods, calls = direct[name]
        literals, methods = set(literals), set(methods)
        for call in calls:
            child_literals, child_methods = resolve(call, visiting | {name})
            literals |= child_literals
            methods |= child_methods
        resolved[name] = (literals, methods)
        return resolved[name]

    result = {name: resolve(name) for name in functions}
    _fingerprint_memo[memo_key] = result
    return result


def _importer_method_literals(root: Path) -> dict[str, set[str]]:
    """Code-file literals per Importer method, following self-calls."""
    memo_key = ("methods", str(root))
    if memo_key in _fingerprint_memo:
        return _fingerprint_memo[memo_key]
    path = root / "importer/import_game.py"
    tree = ast.parse(path.read_text(encoding="utf-8-sig"))
    methods: dict[str, ast.AST] = {}
    for node in ast.walk(tree):
        if isinstance(node, ast.ClassDef):
            for child in node.body:
                if isinstance(child, (ast.FunctionDef, ast.AsyncFunctionDef)):
                    methods[child.name] = child
    direct = {}
    for name, node in methods.items():
        literals, calls = set(), set()
        for child in ast.walk(node):
            if isinstance(child, ast.Constant) and isinstance(child.value, str):
                if Path(child.value).suffix in _CODE_SUFFIXES:
                    literals.add(Path(child.value).name)
            elif isinstance(child, ast.Call) and isinstance(child.func, ast.Attribute):
                if isinstance(child.func.value, ast.Name) and child.func.value.id == "self":
                    calls.add(child.func.attr)
        if "schema_probe_path" in calls:
            literals.add("SchemaProbe/Program.cs")
        if "terrain_probe" in calls:
            literals.add("TerrainProbe/Program.cs")
        direct[name] = (literals, calls)
    resolved: dict[str, set[str]] = {}

    def resolve(name: str, visiting=frozenset()):
        if name in resolved:
            return resolved[name]
        if name not in direct or name in visiting:
            return set()
        literals, calls = direct[name]
        literals = set(literals)
        for call in calls:
            literals |= resolve(call, visiting | {name})
        resolved[name] = literals
        return literals

    result = {name: resolve(name) for name in methods}
    _fingerprint_memo[memo_key] = result
    return result


def _locate_code_file(root: Path, name: str) -> Path | None:
    if "/" in name:
        candidate = root / "importer" / name
        return candidate if candidate.is_file() else None
    for folder in (
        root / "tools",
        root / "importer",
        root / "importer/lib",
        root / "importer/SchemaProbe",
        root / "importer/TerrainProbe",
        root / "distribution",
    ):
        candidate = folder / name
        if candidate.is_file():
            return candidate
    return None


def _tool_closure(root: Path, entry_names) -> set[Path]:
    """Transitive sibling imports/literals of the named code files.

    A path-like name (`SchemaProbe/Program.cs`) is a declared repo
    file: it stays in the closure even when absent, as in a
    packaged install where the helper source does not ship, and
    computing its fingerprint then needs the recorded digest (see
    ``compute_code_fingerprint``) or fails hard. A bare name that
    resolves nowhere is a stdlib/third-party import or a generated
    game-evidence file (`TechType.cs`); the file naming it is
    itself in the closure, so renaming the reference still
    changes the fingerprint.
    """
    memo_key = ("closure", str(root), tuple(sorted(entry_names)))
    if memo_key in _fingerprint_memo:
        return set(_fingerprint_memo[memo_key])
    seen: dict[str, Path] = {}
    pending = list(entry_names)
    while pending:
        name = pending.pop()
        path = _locate_code_file(root, name)
        if path is None:
            if "/" in name:
                path = root / "importer" / name
            else:
                continue
        key = path.relative_to(root).as_posix()
        if key in seen:
            continue
        seen[key] = path
        if path.suffix == ".py":
            parse_key = ("parse", str(path))
            names = _fingerprint_memo.get(parse_key)
            if names is None:
                names = []
                try:
                    tree = ast.parse(path.read_text(encoding="utf-8-sig"))
                except (OSError, SyntaxError, UnicodeDecodeError):
                    tree = None
                if tree is not None:
                    for node in ast.walk(tree):
                        if isinstance(node, ast.Import):
                            names.extend(alias.name.split(".")[0] + ".py" for alias in node.names)
                        elif isinstance(node, ast.ImportFrom) and node.module:
                            names.append(node.module.split(".")[0] + ".py")
                        elif isinstance(node, ast.Constant) and isinstance(node.value, str):
                            if Path(node.value).suffix in _CODE_SUFFIXES:
                                names.append(Path(node.value).name)
                _fingerprint_memo[parse_key] = names
            pending.extend(names)
        elif path.suffix in (".cpp", ".h"):
            try:
                text = path.read_text(encoding="utf-8-sig", errors="ignore")
            except OSError:
                text = ""
            import re

            pending.extend(
                Path(include).name
                for include in re.findall(r'#include\s*"([^"]+)"', text)
            )
    result = set(seen.values())
    _fingerprint_memo[memo_key] = result
    return set(result)


def code_fingerprint_files(registry: dict, script_id: str, root: Path | None = None) -> list[Path]:
    """Every file whose contents can change this script's output."""
    root = root or _repo_root()
    scripts = {row["id"]: row for row in registry["scripts"]}
    intermediates = {row["id"]: row for row in registry["intermediates"]}
    stage_literals = _stage_function_literals(root)
    method_literals = _importer_method_literals(root)
    files: set[Path] = set()
    visited_scripts: set[str] = set()

    def add_script(current_id: str) -> None:
        if current_id in visited_scripts:
            return
        visited_scripts.add(current_id)
        script = scripts[current_id]
        wrapper = root / script["path"]
        if not wrapper.is_file():
            raise FileNotFoundError(
                f"Code fingerprint closure for {current_id} is missing {script['path']}"
            )
        files.add(wrapper)
        literals, methods = stage_literals.get(current_id, (set(), set()))
        names = set(literals)
        for method in methods:
            names |= method_literals.get(method, set())
        files.update(_tool_closure(root, names))
        for name in script.get("fingerprint_files", []):
            candidate = root / name
            if not candidate.is_file():
                raise FileNotFoundError(
                    f"Code fingerprint closure for {current_id} is missing {name}"
                )
            files.add(candidate)
            files.update(_tool_closure(root, [Path(name).name]))
        # Intermediates are part of the producing code: a fix in a
        # prerequisite extractor changes this section's data too.
        for intermediate_id in script.get("inputs", []):
            if intermediate_id == "terrain-stream":
                add_script("prepare_terrain_stream")
            elif intermediate_id in intermediates:
                add_script(intermediates[intermediate_id]["script"])

    add_script(script_id)
    # Shared plumbing every script runs through.
    for relative in (
        "importer/lib/stages.py",
        "importer/lib/context.py",
        "importer/lib/script_main.py",
        "importer/lib/registry.py",
        "importer/import_game.py",
        "importer/fs_ops.py",
        "importer/map_artifacts.py",
        "tools/cache_key.py",
        "tools/fs_utils.py",
    ):
        candidate = root / relative
        if not candidate.is_file():
            raise FileNotFoundError(
                f"Code fingerprint closure for {script_id} is missing {relative}"
            )
        files.add(candidate)
    return sorted(files, key=lambda path: path.relative_to(root).as_posix())


FINGERPRINT_FILES_PATH = (
    fs_ops.normalize_windows_path(Path(__file__).resolve().parents[1])
    / "code_fingerprint_files.json"
)


def _file_digest(path: Path) -> str:
    file_key = ("file", str(path))
    file_digest = _fingerprint_memo.get(file_key)
    if file_digest is None:
        inner = hashlib.sha256()
        with path.open("rb") as stream:
            for block in iter(lambda: stream.read(1024 * 1024), b""):
                inner.update(block)
        file_digest = inner.hexdigest()
        _fingerprint_memo[file_key] = file_digest
    return file_digest


def _recorded_file_digests(root: Path) -> dict:
    """Per-file digests from the generated closure list, if present."""
    memo_key = ("recorded-digests", str(root))
    if memo_key not in _fingerprint_memo:
        path = root / "importer/code_fingerprint_files.json"
        digests = {}
        if path.is_file():
            try:
                document = json.loads(path.read_text(encoding="utf-8-sig"))
                recorded = document.get("file_sha256")
                if isinstance(recorded, dict):
                    digests = {
                        name: value
                        for name, value in recorded.items()
                        if isinstance(name, str) and isinstance(value, str)
                    }
            except (OSError, ValueError):
                digests = {}
        _fingerprint_memo[memo_key] = digests
    return _fingerprint_memo[memo_key]


def compute_code_fingerprint(registry: dict, script_id: str, root: Path | None = None) -> str:
    """Derived fingerprint of one script's extractor closure.

    Present files hash live. A closure file absent from this
    install (the SchemaProbe source in a packaged release, whose
    helper ships prebuilt) contributes its recorded digest from
    the generated closure list; with no recorded digest the
    computation fails hard rather than silently hashing a smaller
    closure than build.rs did.
    """
    root = root or _repo_root()
    digest = hashlib.sha256()
    digest.update(b"atlas-code-fingerprint-v1\0")
    digest.update(script_id.encode())
    recorded = None
    for path in code_fingerprint_files(registry, script_id, root):
        relative = path.relative_to(root).as_posix()
        digest.update(b"\0")
        digest.update(relative.encode())
        digest.update(b"\0")
        if path.is_file():
            file_digest = _file_digest(path)
        else:
            if recorded is None:
                recorded = _recorded_file_digests(root)
            file_digest = recorded.get(relative)
            if not file_digest:
                raise FileNotFoundError(
                    f"Code fingerprint closure for {script_id} is missing "
                    f"{relative} and has no recorded digest for it"
                )
        digest.update(file_digest.encode())
    return digest.hexdigest()


def fingerprint_files_document(registry: dict, root: Path | None = None) -> dict:
    """The generated closure list: per-script files plus digests.

    Every listed file must exist here (the repository or a source
    checkout); generating from a packaged install, where the
    SchemaProbe source is absent, is a hard error.
    """
    root = root or _repo_root()
    scripts = {}
    digests = {}
    for script in registry["scripts"]:
        files = code_fingerprint_files(registry, script["id"], root)
        scripts[script["id"]] = [
            path.relative_to(root).as_posix() for path in files
        ]
        for path in files:
            relative = path.relative_to(root).as_posix()
            if not path.is_file():
                raise FileNotFoundError(
                    f"Code fingerprint closure for {script['id']} is missing {relative}"
                )
            digests[relative] = _file_digest(path)
    return {
        "format_version": 1,
        "scripts": scripts,
        "file_sha256": dict(sorted(digests.items())),
    }


def write_fingerprint_files(path: Path | None = None) -> None:
    path = path or FINGERPRINT_FILES_PATH
    document = fingerprint_files_document(load())
    path.write_text(
        json.dumps(document, indent=2) + "\n", encoding="utf-8", newline="\n"
    )


def check_fingerprint_files(
    path: Path | None = None, *, digests: bool = True
) -> list[str]:
    """Drift between the generated closure list and the real closure.

    With ``digests`` the recorded per-file digests must also match
    the files on disk (the packaging gate); without it only the
    file lists are compared (CI, so a content edit alone does not
    demand regeneration).
    """
    path = path or FINGERPRINT_FILES_PATH
    expected = fingerprint_files_document(load())
    try:
        recorded = json.loads(path.read_text(encoding="utf-8-sig"))
    except (OSError, ValueError):
        return ["code_fingerprint_files.json is missing or unreadable"]
    problems = []
    if recorded.get("format_version") != 1:
        problems.append("code_fingerprint_files.json format is not version 1")
    recorded_scripts = recorded.get("scripts")
    if not isinstance(recorded_scripts, dict):
        problems.append("code_fingerprint_files.json has no script lists")
        recorded_scripts = {}
    for script_id, files in expected["scripts"].items():
        if recorded_scripts.get(script_id) != files:
            problems.append(f"{script_id} closure list is stale")
    for script_id in recorded_scripts:
        if script_id not in expected["scripts"]:
            problems.append(f"{script_id} is not a registry script")
    recorded_digests = recorded.get("file_sha256")
    if not isinstance(recorded_digests, dict):
        problems.append("code_fingerprint_files.json has no file digests")
    elif digests and recorded_digests != expected["file_sha256"]:
        stale = sorted(
            name
            for name in set(recorded_digests) | set(expected["file_sha256"])
            if recorded_digests.get(name) != expected["file_sha256"].get(name)
        )
        problems.append("recorded digests are stale for: " + ", ".join(stale))
    elif set(recorded_digests) != set(expected["file_sha256"]):
        problems.append("recorded digest file set is stale")
    return problems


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



def simulate_schedule_seconds(nodes: list[dict]) -> float:
    """Resource-capped list-schedule makespan for plan nodes.

    Priority is longest downstream path, matching the orchestrator
    progress simulation; caps are RESOURCE_CAPS. Shared shape with
    the Rust estimate so UI and orchestrator totals agree.
    """
    if not nodes:
        return 0.0
    by_id = {node["id"]: node for node in nodes}
    order = {node["id"]: index for index, node in enumerate(nodes)}
    durations = {
        node["id"]: float((node.get("estimate") or {}).get("seconds") or 0)
        for node in nodes
    }
    dependents = {node["id"]: [] for node in nodes}
    for node in nodes:
        for dependency in node.get("depends_on", []):
            if dependency in dependents:
                dependents[dependency].append(node["id"])
    critical: dict[str, float] = {}

    def critical_path(node_id: str, visiting=frozenset()) -> float:
        if node_id in critical:
            return critical[node_id]
        if node_id in visiting:
            return durations[node_id]
        downstream = max(
            (critical_path(child, visiting | {node_id}) for child in dependents[node_id]),
            default=0.0,
        )
        critical[node_id] = durations[node_id] + downstream
        return critical[node_id]

    for node in nodes:
        critical_path(node["id"])
    completed: set[str] = set()
    started: set[str] = set()
    active: list[tuple[float, str, str]] = []
    usage = {name: 0 for name in RESOURCE_CAPS}
    finishes: dict[str, float] = {}
    current = 0.0
    while len(completed) < len(nodes):
        ready = [
            node["id"]
            for node in nodes
            if node["id"] not in started
            and all(
                dependency in completed
                for dependency in node.get("depends_on", [])
                if dependency in by_id
            )
        ]
        ready.sort(key=lambda node_id: (-critical[node_id], node_id))
        progressed = False
        completed_zero = False
        for node_id in ready:
            resource = by_id[node_id].get("resource") or "cpu"
            if resource not in usage:
                resource = "cpu"
            if usage[resource] >= RESOURCE_CAPS[resource]:
                continue
            finish = current + durations[node_id]
            finishes[node_id] = finish
            started.add(node_id)
            progressed = True
            if durations[node_id] <= 0:
                completed.add(node_id)
                completed_zero = True
            else:
                active.append((finish, node_id, resource))
                usage[resource] += 1
        if len(completed) >= len(nodes):
            break
        if completed_zero:
            # Newly ready nodes start at the current time, not
            # after the next active finish.
            continue
        if active:
            current = min(finish for finish, _, _ in active)
            finishing = [entry for entry in active if entry[0] <= current]
            active = [entry for entry in active if entry[0] > current]
            for _, node_id, resource in finishing:
                completed.add(node_id)
                usage[resource] -= 1
        elif not progressed:
            # Cycle/missing dependency: validation rejects these in
            # the registry; never invent a long estimate for them.
            break
    return max(finishes.values(), default=0.0)


class Registry:
    def __init__(self, data: dict | None = None):
        self.data = data if data is not None else load()
        validate(self.data)
        self.sections = {row["key"]: row for row in self.data["sections"]}
        self.scripts = {row["id"]: row for row in self.data["scripts"]}
        self.intermediates = {row["id"]: row for row in self.data["intermediates"]}
        self.checkboxes = {row["id"]: row for row in self.data["checkboxes"]}
        self._code_fingerprints: dict[str, str] = {}

    def code_fingerprint(self, script_id: str) -> str:
        """Derived fingerprint of one script's extractor closure."""
        if script_id not in self._code_fingerprints:
            self._code_fingerprints[script_id] = compute_code_fingerprint(
                self.data, script_id
            )
        return self._code_fingerprints[script_id]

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

        A plan may also name ``intermediates`` directly, alone or
        alongside sections/artifacts; they are returned verbatim
        (deduplicated) and ``script_plan`` adds their prerequisites.
        Unknown ids fail closed.  Sections unsupported by the game are
        dropped only when they arrived through a checkbox/preset/card
        (Below Zero has no Subnautica-only overlays); an explicitly
        named unsupported section is an error.
        """
        sections: list[str] = []
        artifacts: list[dict] = []
        intermediates: list[str] = []

        def add_intermediate(intermediate_id) -> None:
            if (
                not isinstance(intermediate_id, str)
                or intermediate_id not in self.intermediates
            ):
                raise ValueError(
                    f"Unknown import intermediate: {intermediate_id!r}."
                )
            if intermediate_id not in intermediates:
                intermediates.append(intermediate_id)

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
        named_intermediates = selection.get("intermediates") or []
        if not isinstance(named_intermediates, list):
            raise ValueError("Unknown import intermediate: intermediates must be a list.")
        for intermediate_id in named_intermediates:
            add_intermediate(intermediate_id)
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
        return {
            "sections": sections,
            "artifacts": artifacts,
            "intermediates": intermediates,
        }

    def script_plan(self, expanded: dict, mesh_depth_resolution=None) -> list[dict]:
        """Ordered script nodes for an expanded selection.

        Nodes carry their dependencies (intermediate ids and section
        keys) so the orchestrator can schedule a DAG.  Intermediates
        are deduplicated; each section/artifact appears once.  An
        intermediates-only selection plans exactly those intermediates
        plus their own prerequisites, never a section or artifact.
        """
        nodes: dict[str, dict] = {}

        def add_terrain_stream(source: str, entry: dict | None = None) -> str:
            # Terrain stream is the one intermediate with a source
            # variant (full/mini2); the stage reads node["source"]
            # and node["artifacts"], so an explicitly selected
            # terrain-stream gets the same node shape (full source,
            # no artifacts) an artifact plan would create.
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
                    "fingerprint_files": self.scripts[
                        "prepare_terrain_stream"
                    ].get("fingerprint_files", []),
                    "code_fingerprint": self.code_fingerprint(
                        "prepare_terrain_stream"
                    ),
                }
            if entry is not None and entry not in nodes[node_id]["artifacts"]:
                nodes[node_id]["artifacts"].append(entry)
            return node_id

        def add_intermediate(intermediate_id: str) -> str:
            if intermediate_id == "terrain-stream":
                return add_terrain_stream("full")
            if intermediate_id not in self.intermediates:
                raise ValueError(
                    f"Unknown import intermediate: {intermediate_id!r}."
                )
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
                "code_fingerprint": self.code_fingerprint(row["script"]),
            }
            return node_id

        for key in expanded.get("sections") or []:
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
                "code_fingerprint": self.code_fingerprint(section["script"]),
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
            return add_terrain_stream(source, entry)

        for entry in expanded.get("artifacts") or []:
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
                    "fingerprint_files": self.scripts[
                        "build_small_caves"
                    ].get("fingerprint_files", []),
                    "code_fingerprint": self.code_fingerprint(
                        "build_small_caves"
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
            if entry["kind"] == "mesh-depth":
                # Same mesh paired with different grids is a
                # distinct node; without the grid the pairs
                # collide and one silently replaces the other.
                node_id += f":{entry.get('grid_id')}"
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
                "code_fingerprint": self.code_fingerprint(script),
            }
        # Explicitly selected intermediates (alone or alongside
        # sections/artifacts) plan after the rest so existing plan
        # order is unchanged; deduplication makes naming an
        # intermediate a section already needs a no-op.
        for intermediate_id in expanded.get("intermediates") or []:
            add_intermediate(intermediate_id)
        # A dependency outside the plan is an already-imported
        # prerequisite (exact-artifacts mapping/Mesh Depth, or a
        # section requirement the game does not support). It is
        # recorded explicitly and verified against the published
        # manifest before the node runs; it never silently vanishes
        # and the node never runs against whatever is on disk.
        for node in nodes.values():
            external = []
            internal = []
            for dependency in node["depends_on"]:
                if dependency in nodes:
                    if dependency not in internal:
                        internal.append(dependency)
                elif dependency.startswith(("section:", "artifact:")):
                    if dependency not in external:
                        external.append(dependency)
                else:
                    raise ValueError(
                        f"Import plan node {node['id']} depends on unknown {dependency}"
                    )
            node["depends_on"] = internal
            node["external_depends_on"] = external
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

        Bytes sum; time is a resource-capped list schedule of the
        DAG (the same caps the orchestrator runs), not the bare
        critical path, so parallel branches beyond the caps are
        charged serially. Unknown estimates contribute nothing and
        are flagged, never invented. Already-imported current
        sections estimate zero and pull in no intermediates.
        """
        imported = imported or set()
        nodes = self.script_plan(expanded, mesh_depth_resolution)
        by_id = {node["id"]: node for node in nodes}
        # Keep only nodes reachable from work that will actually run.
        # Explicitly selected intermediates are roots in their own
        # right (an intermediates-only plan estimates its real work);
        # intermediates merely pulled in by an already-imported
        # section stay free.
        explicit_intermediates = set(expanded.get("intermediates") or [])
        reachable: set[str] = set()
        stack = [
            node["id"]
            for node in nodes
            if (
                node["kind"] in ("section", "artifact")
                and not (
                    node["kind"] == "section" and node["section"] in imported
                )
            )
            or (
                node["kind"] == "intermediate"
                and node.get("intermediate") in explicit_intermediates
            )
        ]
        while stack:
            node_id = stack.pop()
            if node_id in reachable:
                continue
            reachable.add(node_id)
            stack.extend(by_id[node_id]["depends_on"])
        nodes = [node for node in nodes if node["id"] in reachable]
        by_id = {node["id"]: node for node in nodes}
        total_bytes = 0
        unknown = False
        for node in nodes:
            estimate = node.get("estimate")
            if not estimate or estimate.get("bytes") is None:
                unknown = True
            else:
                total_bytes += estimate["bytes"]
            if not estimate or estimate.get("seconds") is None:
                unknown = True
        # Split-extractor siblings share one combined run when at
        # least two are selected; charge the longest sibling once.
        groups = [
            {"blueprint-rules", "scanner-rules", "temperature-rules", "fuel-power-rules"},
            {"food-rules", "garden-rules", "renewable-rules"},
            {"encyclopedia-statistics", "encyclopedia-acquisition", "encyclopedia-game-reference"},
            {"alien-arch-links", "brine-pools"},
            {"builder-catalogue", "placement-rules", "builder-models"},
        ]
        schedule_nodes = [dict(node) for node in nodes]
        for group in groups:
            siblings = [
                node for node in schedule_nodes
                if node["kind"] == "section" and node["section"] in group
            ]
            if len(siblings) >= 2:
                longest = max(
                    siblings,
                    key=lambda node: float((node.get("estimate") or {}).get("seconds") or 0),
                )
                for node in siblings:
                    if node is not longest:
                        node["estimate"] = {
                            **(node.get("estimate") or {}), "seconds": 0,
                        }
        seconds = simulate_schedule_seconds(schedule_nodes)
        return {"bytes": total_bytes, "seconds": seconds, "unknown": unknown}


if __name__ == "__main__":
    import sys

    if sys.argv[1:] == ["--write-fingerprint-files"]:
        write_fingerprint_files()
        print("Code fingerprint file list updated")
    elif sys.argv[1:] == ["--check-fingerprint-files"]:
        problems = check_fingerprint_files()
        if problems:
            raise SystemExit(
                "Stale code fingerprint file list: " + "; ".join(problems)
                + "; run PYTHONPATH=importer python3 -m lib.registry "
                "--write-fingerprint-files"
            )
        print("Code fingerprint file list current")
    else:
        raise SystemExit(
            "Usage: python3 -m lib.registry "
            "--write-fingerprint-files|--check-fingerprint-files"
        )
