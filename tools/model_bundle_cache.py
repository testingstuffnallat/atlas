"""Bounded, source-qualified AssetStudio batches shared across encyclopedia objects.

Each source bundle is loaded once per batch rather than once per consumer. Dump
only hierarchy/material/gameplay objects; mesh/texture binary dumps are wasteful.
Cache keys describe the producing code, the AssetStudio/SchemaProbe
binaries, dotnet, the Managed assemblies and the source bundles, so a
parser fix or a bundled-tool upgrade re-exports instead of serving
stale dumps until someone bumps a version string.
"""

import concurrent.futures, json, os, subprocess, xml.etree.ElementTree as ET
from pathlib import Path
from fs_utils import ensure_dir, exclusive_lock, normalize_command, normalize_env, resolve_path, run_child
import cache_key

DUMP_TYPES = {
    "GameObject",
    "Transform",
    "MeshFilter",
    "MeshRenderer",
    "SkinnedMeshRenderer",
    "Material",
    "MonoBehaviour",
}
# Colliders are dumped with every batch now: one union-type dump pass
# replaces the info-driven PathID chunks plus the later physics
# extension pass that reloaded the same bundles.
COLLIDER_TYPES = {"BoxCollider", "SphereCollider", "CapsuleCollider", "MeshCollider"}
ALL_DUMP_TYPES = DUMP_TYPES | COLLIDER_TYPES
# AssetStudio -t names (camelCase ClassIDType) for the union dump.
TYPE_OPTIONS = {
    "GameObject": "gameObject",
    "Transform": "transform",
    "MeshFilter": "meshFilter",
    "MeshRenderer": "meshRenderer",
    "SkinnedMeshRenderer": "skinnedMeshRenderer",
    "Material": "material",
    "MonoBehaviour": "monoBehaviour",
    "BoxCollider": "boxCollider",
    "SphereCollider": "sphereCollider",
    "CapsuleCollider": "capsuleCollider",
    "MeshCollider": "meshCollider",
}


def batches(paths, max_bytes=32 * 1024 * 1024, max_files=24):
    group = []
    size = 0
    for path in sorted(set(paths)):
        n = path.stat().st_size
        if group and (size + n > max_bytes or len(group) >= max_files):
            yield group
            group = []
            size = 0
        group.append(path)
        size += n
    if group:
        yield group


UNIVERSE = "all-bundles-v1"


def shared_model_cache(argument=None):
    """Resolve the shared model-cache root: argument, then environment.

    Returns None for standalone legacy per-work caches.
    """
    value = argument or os.environ.get("ATLAS_MODEL_CACHE")
    return Path(value) if value else None


def _atomic_json(path, document):
    temporary = path.with_name(path.name + f".{os.getpid()}.tmp")
    temporary.write_text(json.dumps(document) + "\n", encoding="utf-8")
    os.replace(temporary, path)


def key(paths, fingerprint=""):
    """Batch folder key: producer fingerprint plus bundle identities."""
    return cache_key.payload_digest(
        [
            fingerprint,
            [cache_key.stat_identity(path) for path in paths],
        ]
    )[:24]


def _producer_fingerprint(assetstudio, dotnet, managed, schema_probe):
    """Code/binaries identity shared by every batch in one cache.

    The dump code is this module's closure; stage_bundle is borrowed
    from extract_encyclopedia_prefabs and hashed as that one function
    so unrelated prefab-parser edits do not discard every dump.
    """
    here = Path(__file__).resolve().parent
    return cache_key.payload_digest(
        {
            "code": cache_key.code_digest(
                [Path(__file__)], exclude={"extract_encyclopedia_prefabs.py"}
            ),
            "stage_bundle": cache_key.function_digest(
                here / "extract_encyclopedia_prefabs.py", "stage_bundle"
            ),
            "assetstudio": cache_key.binary_digest(assetstudio),
            "schema_probe": cache_key.binary_digest(schema_probe),
            "dotnet": cache_key.dotnet_identity(dotnet),
            "managed": cache_key.managed_identity(managed),
        }
    )


def rows(folder):
    return rows_and_containers(folder)[0]


def rows_and_containers(folder):
    """One assets.xml parse for both asset rows and prefab containers."""
    result = []
    containers = {}
    # One walk instead of a stat per asset row (thousands per batch on
    # every cache hit, discarded by most consumers).
    existing = set()
    for dirpath, _dirs, files in os.walk(folder):
        parent = Path(dirpath).name
        for name in files:
            if name.endswith(".txt"):
                existing.add((parent, name[:-4]))
    for asset in ET.parse(folder / "assets.xml").getroot():
        ident = int(asset.findtext("PathID"))
        source = Path(asset.findtext("Source")).name
        name = asset.findtext("Name") or ""
        kind = asset.findtext("Type")
        path = folder / source / (str(ident) + ".txt")
        result.append(
            (ident, name, kind, source, path if (source, str(ident)) in existing else None)
        )
        container = asset.findtext("Container")
        if container:
            containers[container.lower()] = source
    return result, containers


def merge_asset_list(target, extra):
    """Merge ``extra/assets.xml`` entries into ``target/assets.xml``."""
    target_file = Path(target) / "assets.xml"
    extra_file = Path(extra) / "assets.xml"
    if not extra_file.is_file():
        return
    if not target_file.is_file():
        ensure_dir(target_file.parent, parents=True, exist_ok=True)
        target_file.write_bytes(extra_file.read_bytes())
        return
    document = ET.parse(target_file)
    root = document.getroot()
    seen = {
        (a.findtext("Source"), a.findtext("PathID"), a.findtext("Type"))
        for a in root
    }
    for asset in ET.parse(extra_file).getroot():
        identity = (asset.findtext("Source"), asset.findtext("PathID"), asset.findtext("Type"))
        if identity not in seen:
            root.append(asset)
            seen.add(identity)
    document.write(target_file, encoding="utf-8", xml_declaration=True)


class BundleCache:
    def __init__(
        self,
        root,
        bundles,
        assetstudio,
        dotnet,
        managed,
        schema_probe,
        extra_dump_types=None,
        canonical=False,
    ):
        self.root = root
        self.bundles = bundles
        self.assetstudio = assetstudio
        self.dotnet = dotnet
        self.managed = managed
        self.schema_probe = schema_probe
        self.entries = {}
        self.groups = []
        self.render_states = {}
        self.physics = bool(extra_dump_types)
        self.dump_types = ALL_DUMP_TYPES | set(extra_dump_types or [])
        self.spawns = 0
        self.canonical = canonical
        self.fingerprint = _producer_fingerprint(
            assetstudio, dotnet, managed, schema_probe
        )

    def run(self, source, destination, options, log):
        self.spawns += 1
        from extract_encyclopedia_prefabs import stage_bundle

        stage = destination.parent / "bundles"
        ensure_dir(stage, parents=True, exist_ok=True)
        for path in source:
            stage_bundle(path, stage / path.name)
        command = [
            str(self.dotnet),
            str(self.assetstudio),
            str(stage),
            *options,
            "-g",
            "fileName",
            "-f",
            "pathID",
            "--assembly-folder",
            str(self.managed),
            "--export-asset-list",
            "xml",
            "--max-export-tasks",
            "2",
            "-o",
            str(destination),
            "-r",
        ]
        with log.open("a", encoding="utf-8") as stream:
            run_child(
                normalize_command(command),
                env=normalize_env(dict(os.environ, DOTNET_ROLL_FORWARD="Major")),
                stdout=stream,
                stderr=stream,
                check=True, retry_transient=True, logger=lambda m: print(m, flush=True),
            )

    def _dump_types(self, group, folder, types, log, items=None):
        """One AssetStudio dump pass for ``types`` into ``folder/dump``.

        Falls back to the legacy info-driven PathID chunks when the
        type-filtered pass fails or produces no asset list, so an
        AssetStudio build rejecting a type name cannot break import.
        """
        options = [
            "-m",
            "dump",
            "--load-all",
            "-t",
            ",".join(TYPE_OPTIONS[name] for name in sorted(types)),
        ]
        try:
            self.run(group, folder / "dump", options, log)
            if not (folder / "dump/assets.xml").is_file():
                raise RuntimeError("type-filtered dump produced no assets.xml")
            return
        except Exception as error:  # noqa: BLE001 - legacy fallback below
            print(
                "[bundle-cache] type-filtered dump failed "
                f"({error}); falling back to PathID chunks",
                flush=True,
            )
        if items is None:
            items = rows(folder / "info")
        ids = sorted({str(r[0]) for r in items if r[2] in types})
        # Leave headroom below Windows' command-line limit.
        for i in range(0, len(ids), 700):
            self.run(
                group,
                folder / "dump",
                [
                    "-m",
                    "dump",
                    "--load-all",
                    "--filter-by-pathid",
                    ",".join(ids[i : i + 700]),
                ],
                log,
            )

    def groups_for(self, names):
        """Batch groups containing ``names``.

        Canonical (shared-cache) grouping batches every bundle in the
        game folder in sorted order, so the same bundle always lands
        in the same group regardless of consumer or call order; that
        is what makes one root actually shared. Legacy standalone
        caches keep consumer-local grouping.
        """
        needed = set(names)
        if self.canonical:
            paths = sorted(self.bundles.glob("*.bundle"))
        else:
            paths = [self.bundles / n for n in sorted(needed)]
        return [g for g in batches(paths) if any(p.name in needed for p in g)]

    def _folder(self, group):
        fingerprint = self.fingerprint
        if self.canonical:
            fingerprint = f"{fingerprint}:{UNIVERSE}"
        return self.root / key(group, fingerprint)

    def prepare(self, names, universe=None):
        if self.canonical:
            groups = self.groups_for(names)
        else:
            needed = set(names)
            paths = [self.bundles / n for n in sorted(set(universe or names))]
            groups = [g for g in batches(paths) if any(p.name in needed for p in g)]
        ensure_dir(self.root, parents=True, exist_ok=True)

        def export(group):
            folder = self._folder(group)
            locks = self.root.parent / "locks"
            ensure_dir(locks, parents=True, exist_ok=True)
            with exclusive_lock(
                locks / f"bundles-{folder.name}.lock", blocking=True
            ):
                return export_locked(group, folder)

        def export_locked(group, folder):
            ensure_dir(folder, parents=True, exist_ok=True)
            marker = folder / "complete.json"
            # Marker existence alone is not completeness: a partial or
            # foreign entry (interrupted write, copied tree, older
            # keying) must re-export rather than serve missing dumps.
            complete = False
            if marker.is_file():
                try:
                    recorded = json.loads(marker.read_text(encoding="utf-8-sig"))
                except (ValueError, OSError):
                    recorded = {}
                complete = (
                    recorded.get("fingerprint") == self.fingerprint
                    and recorded.get("universe")
                    == (UNIVERSE if self.canonical else None)
                    and recorded.get("bundles") == [p.name for p in group]
                    and (folder / "info/assets.xml").is_file()
                    and (folder / "dump/assets.xml").is_file()
                    and (folder / "sources.json").is_file()
                )
            if not complete:
                log = folder / "export.log"
                self.run(group, folder / "info", ["-m", "info", "--load-all"], log)
                items = rows(folder / "info")
                self._dump_types(group, folder, self.dump_types, log, items)
                if any(r[2] == "Mesh" for r in items):
                    self.run(group, folder / "meshes", ["-t", "mesh"], log)
                stage = folder / "bundles"
                mapping = folder / "sources.json"
                self.spawns += 1
                with log.open("a", encoding="utf-8") as stream:
                    run_child(
                        normalize_command([
                            str(self.dotnet),
                            str(self.schema_probe),
                            "--asset-references",
                            str(self.assetstudio.parent / "AssetStudio.dll"),
                            str(mapping),
                            str(stage),
                        ]),
                        env=normalize_env(dict(os.environ, DOTNET_ROLL_FORWARD="Major")),
                        stdout=stream,
                        stderr=stream,
                        check=True, retry_transient=True, logger=lambda m: print(m, flush=True),
                    )
                _atomic_json(
                    marker,
                    {
                        "fingerprint": self.fingerprint,
                        "universe": UNIVERSE if self.canonical else None,
                        "bundles": [p.name for p in group],
                        "dump_types": sorted(self.dump_types),
                    },
                )
            # Batches cached before the union dump lack collider
            # types. Extend an existing batch in place with one
            # type-filtered pass: do not re-export meshes/textures
            # or invalidate unrelated model caches. The extension
            # dump lands beside the original so its assets.xml can
            # be merged instead of replacing the original list.
            manifest = json.loads(marker.read_text(encoding="utf-8-sig"))
            missing = self.dump_types - set(manifest.get("dump_types", DUMP_TYPES))
            if missing:
                extension = folder / "dump-extension"
                self._dump_types(
                    group,
                    extension,
                    missing,
                    folder / "export.log",
                    rows(folder / "info"),
                )
                # _dump_types writes below <folder>/dump; move its
                # files into the batch dump and merge asset lists.
                produced = extension / "dump"
                if produced.is_dir():
                    for path in produced.rglob("*"):
                        if path.is_file() and path.name != "assets.xml":
                            target = folder / "dump" / path.relative_to(produced)
                            ensure_dir(target.parent, parents=True, exist_ok=True)
                            if not target.exists():
                                try:
                                    os.link(path, target)
                                except OSError:
                                    import shutil

                                    shutil.copy2(path, target)
                    merge_asset_list(folder / "dump", produced)
                    merge_asset_list(folder / "info", produced)
                    import shutil

                    shutil.rmtree(resolve_path(extension), ignore_errors=True)
                manifest["dump_types"] = sorted(self.dump_types)
                _atomic_json(marker, manifest)
            state_file = folder / (
                "physics-state.json" if self.physics else "render-state.json"
            )
            if self.schema_probe and not state_file.is_file():
                self.spawns += 1
                with (folder / "export.log").open("a", encoding="utf-8") as stream:
                    run_child(
                        normalize_command([
                            str(self.dotnet),
                            str(self.schema_probe),
                            "--model-physics-state"
                            if self.physics
                            else "--model-render-state",
                            str(self.assetstudio.parent / "AssetStudio.dll"),
                            str(state_file),
                            str(folder / "bundles"),
                        ]),
                        env=normalize_env(dict(os.environ, DOTNET_ROLL_FORWARD="Major")),
                        stdout=stream,
                        stderr=stream,
                        check=True, retry_transient=True, logger=lambda m: print(m, flush=True),
                    )
            # Sidecar index: a cache hit otherwise re-parses assets.xml
            # and recursively walks dump/meshes for every batch, which
            # is the warm-reimport cost on Windows.  Keyed by the dump
            # type set so a collider extension rebuilds it.
            sidecar = folder / "prepared-index.json"
            if sidecar.is_file():
                try:
                    doc = json.loads(sidecar.read_text(encoding="utf-8-sig"))
                except (ValueError, OSError):
                    doc = None
                if (
                    doc
                    and doc.get("fingerprint") == self.fingerprint
                    and doc.get("dump_types") == sorted(self.dump_types)
                ):
                    # Paths are stored relative to the batch folder so
                    # a moved cache tree stays valid; resolve on load.
                    def resolve(value):
                        return str(folder / value) if value else None

                    return (
                        group,
                        folder,
                        [
                            (row[0], row[1], row[2], row[3], resolve(row[4]))
                            for row in doc["assets"]
                        ],
                        {
                            name: resolve(value)
                            for name, value in doc["meshes"].items()
                        },
                        doc["containers"],
                        doc["links"],
                    )
            items, containers = rows_and_containers(folder / "info")
            dump = folder / "dump"
            assets = []
            meshes = {}
            dumps = {(p.parent.name, p.stem): p for p in dump.rglob("*.txt")}
            geometry = {
                (p.parent.name, p.stem): p for p in (folder / "meshes").rglob("*.obj")
            }
            for ident, name, kind, source, _ in items:
                path = dumps.get((source, str(ident)))
                assets.append(
                    (
                        ident,
                        name,
                        kind,
                        source,
                        path.relative_to(folder).as_posix() if path else None,
                    )
                )
                mesh = geometry.get((source, str(ident)))
                if kind == "Mesh" and mesh:
                    meshes[source + "|" + str(ident)] = mesh.relative_to(
                        folder
                    ).as_posix()
            links = json.loads(
                (folder / "sources.json").read_text(encoding="utf-8-sig")
            )
            _atomic_json(
                sidecar,
                {
                    "fingerprint": self.fingerprint,
                    "dump_types": sorted(self.dump_types),
                    "assets": assets,
                    "meshes": meshes,
                    "containers": containers,
                    "links": links,
                },
            )
            return (
                group,
                folder,
                [
                    (
                        row[0],
                        row[1],
                        row[2],
                        row[3],
                        str(folder / row[4]) if row[4] else None,
                    )
                    for row in assets
                ],
                {name: str(folder / value) for name, value in meshes.items()},
                containers,
                links,
            )

        with concurrent.futures.ThreadPoolExecutor(max_workers=2) as pool:
            # Report finished batches immediately; a slow first submission
            # must not hide completed work from the progress display.
            futures = [pool.submit(export, group) for group in groups]
            for n, future in enumerate(concurrent.futures.as_completed(futures), 1):
                group, folder, assets, meshes, containers, links = future.result()
                state_file = folder / (
                    "physics-state.json"
                    if self.physics
                    else "render-state.json"
                )
                if state_file.is_file():
                    self.render_states.update(
                        json.loads(state_file.read_text(encoding="utf-8-sig"))
                    )
                data = (assets, meshes, links, containers)
                for path in group:
                    self.entries[path.name] = data
                self.groups.append(folder)
                print(
                    json.dumps(
                        {"event": "model-batch", "batch": n, "batches": len(groups)}
                    ),
                    flush=True,
                )

        print(
            f"[bundle-cache] {len(groups)} batch(es), {self.spawns} "
            "AssetStudio/SchemaProbe spawn(s) so far",
            flush=True,
        )

    def view(self, names, folder, prefab=None):
        """A cheap virtual index joins sources, never numeric PathIDs alone."""
        assets = {}
        meshes = {}
        links = {}
        containers = {}
        seen = set()
        for name in names:
            data = self.entries.get(name)
            if data is None:
                continue
            if id(data) in seen:
                continue
            seen.add(id(data))
            items, geometry, refs, paths = data
            containers.update(paths)
            for row in items:
                assets[(row[3], row[0])] = row
            meshes.update(geometry)
            links.update(refs)
        ensure_dir(folder, parents=True, exist_ok=True)
        primary = None
        if prefab:
            wanted = str(prefab).replace("\\", "/").strip("/").lower()
            exact = []
            suffix = []
            for path, src in containers.items():
                candidate = str(path).replace("\\", "/").strip("/").lower()
                if candidate == wanted:
                    exact.append(src)
                elif candidate.endswith("/" + wanted) or wanted.endswith(
                    "/" + candidate
                ):
                    suffix.append(src)
            matches = exact or suffix
            if len(set(matches)) == 1:
                primary = matches[0]
        marker = folder / "primary-source"
        if primary:
            marker.write_text(primary, encoding="utf-8")
        elif marker.is_file():
            marker.unlink()
        ordered = sorted(assets.values(), key=lambda row: row[3] != primary)
        # A plain PrefabSpawn target is a separate root, possibly in
        # another serialized source; its authored active/renderer
        # state must ride along or spawned subtrees render with
        # guessed visibility. Only spawn-reachable sources are
        # included, never every dependency source in the batch view.
        from extract_encyclopedia_prefabs import (
            source_links_from_rows,
            spawn_reachable_sources,
        )

        reachable = spawn_reachable_sources(
            ordered, primary, source_links_from_rows(ordered, links)
        ) or {primary}
        (folder / "render-state.json").write_text(
            json.dumps(
                {
                    source: self.render_states.get(source, {})
                    for source in [primary]
                    + sorted(reachable - {primary}, key=str)
                }
            ),
            encoding="utf-8",
        )
        # Physics consumers need native collider records for every
        # source in the view, not only the primary prefab source:
        # AssetStudio collider dumps are stubs without owner or bounds.
        sources = {row[3] for row in assets.values()}
        (folder / "physics-state.json").write_text(
            json.dumps({
                source: self.render_states.get(source, {})
                for source in sorted(sources)
            }) if self.physics else "{}",
            encoding="utf-8",
        )
        (folder / "asset-index.json").write_text(json.dumps(ordered), encoding="utf-8")
        (folder / "mesh-index.json").write_text(json.dumps(meshes), encoding="utf-8")
        return links


class TextureCache:
    """Decode only requested Texture2D IDs, sharing work across dependency sets."""

    def __init__(self, root, bundles, assetstudio, dotnet, managed, canonical=False):
        self.cache = BundleCache(
            root, bundles, assetstudio, dotnet, managed, None, canonical=canonical
        )
        self.files = {}

    def prepare(self, names, identifiers, workers=2):
        ensure_dir(self.cache.root, parents=True, exist_ok=True)
        ids = sorted(set(identifiers))
        if not ids:
            return

        def export(group):
            folder = self.cache._folder(group)
            locks = self.cache.root.parent / "locks"
            ensure_dir(locks, parents=True, exist_ok=True)
            with exclusive_lock(
                locks / f"textures-{folder.name}.lock", blocking=True
            ):
                return export_locked(group, folder)

        def export_locked(group, folder):
            ensure_dir(folder, parents=True, exist_ok=True)
            marker = folder / "texture-ids.json"
            done = set()
            if marker.is_file():
                try:
                    recorded = json.loads(marker.read_text(encoding="utf-8-sig"))
                except (ValueError, OSError):
                    recorded = None
                # Legacy markers are a bare id list with no producer
                # identity: re-export once under the fingerprinted key.
                if (
                    isinstance(recorded, dict)
                    and recorded.get("fingerprint") == self.cache.fingerprint
                    and recorded.get("universe")
                    == (UNIVERSE if self.cache.canonical else None)
                ):
                    done = set(recorded.get("ids", []))
            # A marker without its PNGs (pruned or interrupted) must
            # re-export those ids rather than fail consumers later.
            if done:
                present = {
                    path.stem
                    for path in (folder / "textures").rglob("*.png")
                } if (folder / "textures").is_dir() else set()
                done &= present
            missing = sorted(set(ids) - done)
            for i in range(0, len(missing), 700):
                self.cache.run(
                    group,
                    folder / "textures",
                    [
                        "-t",
                        "tex2d",
                        "--filter-by-pathid",
                        ",".join(missing[i : i + 700]),
                    ],
                    folder / "export.log",
                )
            if missing:
                _atomic_json(
                    marker,
                    {
                        "fingerprint": self.cache.fingerprint,
                        "universe": UNIVERSE if self.cache.canonical else None,
                        "ids": sorted(done | set(ids)),
                    },
                )
            return list((folder / "textures").rglob("*.png"))

        groups = self.cache.groups_for(names)
        with concurrent.futures.ThreadPoolExecutor(
            max_workers=max(1, min(workers, len(groups) or 1))
        ) as pool:
            futures = [pool.submit(export, group) for group in groups]
            for n, future in enumerate(concurrent.futures.as_completed(futures), 1):
                files = future.result()
                for path in files:
                    self.files.setdefault(path.stem, []).append(path)
                print(
                    json.dumps(
                        {"event": "texture-batch", "batch": n, "batches": len(groups)}
                    ),
                    flush=True,
                )
        self._find_cache = {}

    def find(self, ident, source=None):
        # Called per material occurrence; resolve() per call was a
        # measurable Windows cost.  Results are stable after prepare().
        cache = getattr(self, "_find_cache", None)
        if cache is None:
            cache = self._find_cache = {}
        key = (ident, source)
        if key not in cache:
            paths = self.files.get(ident, [])
            if source:
                paths = [p for p in paths if p.parent.name == Path(source).name]
            unique = {p.resolve(): p for p in paths}
            cache[key] = next(iter(unique.values())) if len(unique) == 1 else None
        return cache[key]
