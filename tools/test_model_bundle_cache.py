"""Bounded import batches, source-qualified assets and exact texture filtering."""

import json, sys, tempfile, unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from model_bundle_cache import batches, key, BundleCache, TextureCache


class BundleTests(unittest.TestCase):
    def test_batches_are_bounded_deterministic_and_unique(self):
        with tempfile.TemporaryDirectory() as t:
            paths = []
            for i, size in enumerate([3, 3, 7, 1, 1]):
                p = Path(t) / str(i)
                p.write_bytes(b"x" * size)
                paths.append(p)
            groups = list(batches(paths + paths, max_bytes=6, max_files=2))
            self.assertEqual(
                [[p.name for p in g] for g in groups], [["0", "1"], ["2"], ["3", "4"]]
            )
            self.assertEqual(sum(map(len, groups)), 5)
            self.assertNotEqual(key(groups[0]), key(groups[1]))

    def test_view_prioritizes_authored_prefab_and_preserves_source_mesh_keys(self):
        with tempfile.TemporaryDirectory() as t:
            root = Path(t)
            cache = BundleCache(root, root, root / "tool", "dotnet", root, None)
            cache.entries = {
                "one": (
                    [
                        (1, "Other", "GameObject", "CAB-b", None),
                        (1, "Target", "GameObject", "CAB-a", None),
                    ],
                    {"CAB-a|1": "one.obj", "CAB-b|1": "two.obj"},
                    {"CAB-a": ["CAB-b"]},
                    {"assets/world/target.prefab": "CAB-a"},
                )
            }
            refs = cache.view(["one", "one"], root / "view", "world/target.prefab")
            rows = json.loads((root / "view/asset-index.json").read_text())
            self.assertEqual(rows[0][3], "CAB-a")
            self.assertEqual(len(rows), 2)
            self.assertEqual(
                len(json.loads((root / "view/mesh-index.json").read_text())), 2
            )
            self.assertEqual(refs, {"CAB-a": ["CAB-b"]})

    def test_view_matches_full_internal_prefab_path_and_clears_stale_primary(self):
        with tempfile.TemporaryDirectory() as t:
            root = Path(t)
            cache = BundleCache(root, root, root / "tool", "dotnet", root, None)
            cache.entries = {
                "one": (
                    [(1, "Target", "GameObject", "CAB-a", None)],
                    {},
                    {},
                    {"assets/world/target.prefab": "CAB-a"},
                )
            }
            view = root / "view"
            cache.view(["one"], view, "Assets/World/Target.prefab")
            self.assertEqual((view / "primary-source").read_text(), "CAB-a")
            cache.view(["one"], view, "Assets/World/Missing.prefab")
            self.assertFalse((view / "primary-source").exists())

    def test_view_render_state_includes_spawn_reachable_sources_only(self):
        with tempfile.TemporaryDirectory() as t:
            root = Path(t)
            spawn = root / "spawn.txt"
            spawn.write_text(
                "MonoBehaviour Base\n"
                "\tSInt32 spawnType = 2\n"
                "\tPPtr<GameObject> prefab\n\t\tint m_FileID = 1\n\t\tSInt64 m_PathID = 101\n"
            )
            cache = BundleCache(root, root, root / "tool", "dotnet", root, None)
            cache.entries = {
                "one": (
                    [
                        (1, "Target", "GameObject", "CAB-a", None),
                        (5, "PrefabSpawn", "MonoBehaviour", "CAB-a", str(spawn)),
                        (101, "Fabricator", "GameObject", "CAB-b", None),
                        (201, "Other", "GameObject", "CAB-c", None),
                    ],
                    {},
                    {"CAB-a": ["CAB-b"]},
                    {"assets/world/target.prefab": "CAB-a"},
                )
            }
            cache.render_states = {
                "CAB-a": {"1": {"active": True}},
                "CAB-b": {"101": {"active": False}},
                "CAB-c": {"201": {"active": True}},
            }
            cache.view(["one"], root / "view", "world/target.prefab")
            state = json.loads((root / "view/render-state.json").read_text())
            # Spawned source state rides along; unrelated dependency
            # source state does not.
            self.assertEqual(sorted(state), ["CAB-a", "CAB-b"])
            self.assertEqual(state["CAB-b"], {"101": {"active": False}})

    def test_texture_exports_are_filtered_and_resume_without_tool_launch(self):
        with tempfile.TemporaryDirectory() as t:
            root = Path(t)
            bundles = root / "bundles"
            bundles.mkdir()
            (bundles / "a.bundle").write_bytes(b"a")
            cache = TextureCache(root / "cache", bundles, root / "tool", "dotnet", root)
            calls = []

            def export(group, destination, options, log):
                calls.append(options)
                p = destination / "a.bundle_export/CAB-owned"
                p.mkdir(parents=True, exist_ok=True)
                (p / "123.png").write_bytes(b"png")

            cache.cache.run = export
            cache.prepare(["a.bundle", "a.bundle"], {"123"})
            self.assertEqual(calls, [["-t", "tex2d", "--filter-by-pathid", "123"]])
            self.assertIsNotNone(cache.find("123", "CAB-owned"))
            self.assertIsNone(cache.find("123", "CAB-other"))
            cache.prepare(["a.bundle"], {"123"})
            self.assertEqual(len(calls), 1)

    def test_canonical_groups_ignore_consumer_subset_and_order(self):
        with tempfile.TemporaryDirectory() as t:
            root = Path(t)
            bundles = root / "bundles"
            bundles.mkdir()
            for i in range(30):
                (bundles / f"b{i:02d}.bundle").write_bytes(b"x")
            cache = BundleCache(
                root / "cache", bundles, root / "tool", "dotnet", root, None,
                canonical=True,
            )
            first = cache.groups_for(["b29.bundle"])
            second = cache.groups_for(["b29.bundle", "b28.bundle"])
            self.assertEqual(
                [[p.name for p in g] for g in first],
                [[p.name for p in g] for g in second],
            )
            self.assertIn("b24.bundle", [p.name for p in first[0]])

    def test_concurrent_canonical_prepare_exports_once(self):
        import threading

        with tempfile.TemporaryDirectory() as t:
            root = Path(t)
            bundles = root / "bundles"
            bundles.mkdir()
            (bundles / "a.bundle").write_bytes(b"a")
            calls = []
            lock = threading.Lock()

            def make():
                cache = TextureCache(
                    root / "model-cache/textures", bundles, root / "tool",
                    "dotnet", root, canonical=True,
                )

                def export(group, destination, options, log):
                    with lock:
                        calls.append(options)
                    p = destination / "CAB-a"
                    p.mkdir(parents=True, exist_ok=True)
                    (p / "123.png").write_bytes(b"png")

                cache.cache.run = export
                return cache

            threads = [
                threading.Thread(
                    target=lambda: make().prepare(["a.bundle"], {"123"})
                )
                for _ in range(2)
            ]
            for thread in threads:
                thread.start()
            for thread in threads:
                thread.join(timeout=10)
            self.assertEqual(len(calls), 1)
            # Marker without PNG re-exports.
            for png in (root / "model-cache").rglob("123.png"):
                png.unlink()
            make().prepare(["a.bundle"], {"123"})
            self.assertEqual(len(calls), 2)

    def test_texture_pathid_collision_requires_source_identity(self):
        cache = TextureCache(
            Path("/tmp/cache"), Path("/tmp"), Path("/tmp/tool"), "dotnet", Path("/tmp")
        )
        cache.files = {"123": [Path("/tmp/CAB-a/123.png"), Path("/tmp/CAB-b/123.png")]}
        self.assertIsNone(cache.find("123"))
        self.assertEqual(cache.find("123", "CAB-b"), Path("/tmp/CAB-b/123.png"))


if __name__ == "__main__":
    unittest.main()


class OnePassDumpTests(unittest.TestCase):
    def prepare(self, root):
        import model_bundle_cache

        bundles = root / "bundles"
        bundles.mkdir()
        (bundles / "a.bundle").write_bytes(b"a")
        cache = BundleCache(
            root / "cache", bundles, root / "tool.dll", "dotnet", root,
            root / "SchemaProbe.dll",
        )
        calls = []

        def asset_list(destination, rows):
            destination.mkdir(parents=True, exist_ok=True)
            (destination / "assets.xml").write_text(
                "<Assets>"
                + "".join(
                    "<Asset><Name>%s</Name><Container>assets/a.prefab</Container>"
                    "<Type>%s</Type><PathID>%s</PathID><Source>CAB-a</Source></Asset>"
                    % row
                    for row in rows
                )
                + "</Assets>"
            )

        def run(group, destination, options, log):
            calls.append(options)
            if options[:2] == ["-m", "info"]:
                asset_list(
                    destination,
                    [("Root", "GameObject", 1), ("Box", "BoxCollider", 2),
                     ("Mesh", "Mesh", 3)],
                )
            elif "--filter-by-pathid" in options:
                asset_list(
                    destination,
                    [("Root", "GameObject", 1), ("Box", "BoxCollider", 2)],
                )
                folder = destination / "CAB-a"
                folder.mkdir(parents=True, exist_ok=True)
                (folder / "1.txt").write_text("{}")
                (folder / "2.txt").write_text("{}")
            elif options == ["-t", "mesh"]:
                folder = destination / "CAB-a"
                folder.mkdir(parents=True, exist_ok=True)
                (folder / "3.obj").write_text("obj")

        cache.run = run
        original = model_bundle_cache.run_child

        def probe(command, **kwargs):
            Path(command[4]).write_text(
                json.dumps({"CAB-a": {}} if "state" in command[2] else {"CAB-a": []})
            )

        model_bundle_cache.run_child = probe
        try:
            cache.prepare(["a.bundle"])
        finally:
            model_bundle_cache.run_child = original
        return cache, calls

    def test_cold_batch_dumps_pathids_in_one_pass(self):
        with tempfile.TemporaryDirectory() as t:
            cache, calls = self.prepare(Path(t))
            dumps = [c for c in calls if c[:2] == ["-m", "dump"]]
            self.assertEqual(len(dumps), 1)
            self.assertNotIn("-t", dumps[0])
            # GameObject 1 and BoxCollider 2 from the info listing;
            # Mesh 3 goes through the separate mesh export.
            self.assertEqual(
                dumps[0][dumps[0].index("--filter-by-pathid") + 1], "1,2"
            )
            # info + dump + meshes via run(), plus the two probes
            # counted directly (run() itself is mocked here).
            self.assertEqual(len(calls), 3)
            self.assertEqual(cache.spawns, 2)
            assets = cache.entries["a.bundle"][0]
            self.assertTrue(any(row[2] == "BoxCollider" and row[4] for row in assets))

    def test_warm_batch_reuses_and_moved_cache_resolves_relative_sidecar(self):
        with tempfile.TemporaryDirectory() as t:
            root = Path(t)
            cache, calls = self.prepare(root)
            before = len(calls)
            cache.prepare(["a.bundle"])
            self.assertEqual(len(calls), before)
            sidecar = next((root / "cache").rglob("prepared-index.json"))
            self.assertNotIn(str(root), sidecar.read_text())
            # Moving the whole cache tree keeps sidecar paths valid.
            import shutil

            moved = root / "moved"
            shutil.move(str(root / "cache"), str(moved))
            later = BundleCache(
                moved, root / "bundles", root / "tool.dll", "dotnet", root,
                root / "SchemaProbe.dll",
            )
            later.run = lambda *args: self.fail("warm moved cache re-exported")
            later.prepare(["a.bundle"])
            assets = later.entries["a.bundle"][0]
            self.assertTrue(
                all(
                    row[4] is None or row[4].startswith(str(moved))
                    for row in assets
                )
            )
            # Producer identity is part of the batch key.
            group = [root / "bundles/a.bundle"]
            self.assertNotEqual(key(group, "one"), key(group, "two"))

    def test_incomplete_marker_reexports_instead_of_serving(self):
        with tempfile.TemporaryDirectory() as t:
            root = Path(t)
            cache, calls = self.prepare(root)
            folder = next((root / "cache").iterdir())
            (folder / "dump/assets.xml").unlink()
            before = len(calls)
            import model_bundle_cache

            original = model_bundle_cache.run_child

            def probe(command, **kwargs):
                Path(command[4]).write_text(
                    json.dumps(
                        {"CAB-a": {}} if "state" in command[2] else {"CAB-a": []}
                    )
                )

            model_bundle_cache.run_child = probe
            try:
                cache.prepare(["a.bundle"])
            finally:
                model_bundle_cache.run_child = original
            self.assertGreater(len(calls), before)

    def test_dump_types_mismatch_reexports_instead_of_extending(self):
        with tempfile.TemporaryDirectory() as t:
            root = Path(t)
            cache, calls = self.prepare(root)
            folder = next((root / "cache").iterdir())
            marker = folder / "complete.json"
            recorded = json.loads(marker.read_text())
            recorded["dump_types"] = ["GameObject"]
            marker.write_text(json.dumps(recorded))
            before = len(calls)
            import model_bundle_cache

            original = model_bundle_cache.run_child

            def probe(command, **kwargs):
                Path(command[4]).write_text(
                    json.dumps(
                        {"CAB-a": {}} if "state" in command[2] else {"CAB-a": []}
                    )
                )

            model_bundle_cache.run_child = probe
            try:
                cache.prepare(["a.bundle"])
            finally:
                model_bundle_cache.run_child = original
            self.assertGreater(len(calls), before)
            self.assertFalse((folder / "dump-extension").exists())
            self.assertEqual(
                json.loads(marker.read_text())["dump_types"],
                sorted(cache.dump_types),
            )
            assets = cache.entries["a.bundle"][0]
            self.assertTrue(any(row[2] == "BoxCollider" and row[4] for row in assets))
