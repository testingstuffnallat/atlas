"""Batched AssetStudio exports split back to per-bundle layout; cache reuse."""

import os
import sys
import threading
import uuid as uuid_module
from unittest import mock
import tempfile
import unittest
import xml.etree.ElementTree as ET
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import asset_export_cache
from asset_export_cache import (
    ExportCache,
    _manifest,
    _stat_fingerprint,
    _unique_dir,
    cache_key,
    managed_fingerprint,
)


def fake_assetstudio(calls, ambiguous=False, layout=None):
    """Simulate AssetStudio dump output for single and staged-folder loads.

    ``layout`` reproduces batched-export shapes seen from real
    AssetStudio: the default is the real ``-g fileName`` grouping,
    ``<bundle file name>_export/<CAB-source>/...`` (assuming a flat
    ``<CAB-source>/...`` folder made every real batch salvage nothing
    and fall back to one process per bundle); "flat-source" is that
    flat shape, "missing-file" a listed asset AssetStudio failed to
    read (no file exported for it, in batch and single alike),
    "unmapped" one source whose container names no batch job,
    "shared-source" a second serialized source claiming the same
    prefab, and "no-list" no assets.xml at all in the batch.
    """

    def runner(command):
        calls.append(command)
        source = Path(command[2])
        destination = Path(command[command.index("-o") + 1])
        destination.mkdir(parents=True, exist_ok=True)
        bundles = sorted(source.glob("*.bundle")) if source.is_dir() else [source]
        if layout == "no-list" and source.is_dir():
            return
        root = ET.Element("Assets")
        for bundle in bundles:
            stem = bundle.name.split(".prefab_")[0]
            source_name = "CAB-" + stem
            if not source.is_dir():
                folder = destination
            elif layout == "flat-source":
                folder = destination / source_name
            else:
                folder = destination / (bundle.name + "_export") / source_name
            if layout != "missing-folder" or not source.is_dir():
                folder.mkdir(parents=True, exist_ok=True)
                (folder / "1.txt").write_text(
                    "dump of " + stem, encoding="utf-8"
                )
            container = "" if ambiguous else f"assets/{stem}.prefab"
            if layout == "unmapped" and source.is_dir() and stem == "gamma":
                container = "assets/shared.prefab"
            entry = ET.SubElement(root, "Asset")
            for tag, value in [
                ("Name", stem),
                ("Container", container),
                ("Type", "MonoBehaviour"),
                ("PathID", "1"),
                ("Source", source_name),
            ]:
                ET.SubElement(entry, tag).text = value
            if layout == "missing-file" and stem == "beta":
                # Listed but never exported: AssetStudio failed to read
                # this asset's type (drillable prefab dumps do this).
                entry = ET.SubElement(root, "Asset")
                for tag, value in [
                    ("Name", "Unreadable"),
                    ("Container", container),
                    ("Type", "MonoBehaviour"),
                    ("PathID", "2"),
                    ("Source", source_name),
                ]:
                    ET.SubElement(entry, tag).text = value
            if layout == "shared-source" and source.is_dir() and stem == "alpha":
                shared = (
                    destination
                    / (bundle.name + "_export")
                    / (source_name + ".sharedAssets")
                )
                shared.mkdir(parents=True, exist_ok=True)
                (shared / "9.txt").write_text("shared", encoding="utf-8")
                entry = ET.SubElement(root, "Asset")
                for tag, value in [
                    ("Name", "SharedTexture"),
                    ("Container", container),
                    ("Type", "Texture2D"),
                    ("PathID", "9"),
                    ("Source", source_name + ".sharedAssets"),
                ]:
                    ET.SubElement(entry, tag).text = value
        ET.ElementTree(root).write(destination / "assets.xml", encoding="utf-8")

    return runner


class ExportCacheTests(unittest.TestCase):
    def make(self, root, calls, ambiguous=False, layout=None, messages=None):
        game = root / "game"
        (game / "Managed").mkdir(parents=True)
        bundles = root / "bundles"
        bundles.mkdir()
        for stem in ["alpha", "beta", "gamma"]:
            (bundles / f"{stem}.prefab_abc.bundle").write_bytes(stem.encode())
        cache = ExportCache(
            root / "cache",
            "dotnet",
            root / "AssetStudioModCLI.dll",
            game / "Managed",
            runner=fake_assetstudio(calls, ambiguous, layout),
            logger=messages.append if messages is not None else lambda m: None,
        )
        return bundles, cache

    def jobs(self, root, bundles):
        return [
            dict(
                source=bundles / f"{stem}.prefab_abc.bundle",
                destination=root / "work" / stem,
                options=["-m", "dump", "--load-all", "-g", "none", "-f", "pathID"],
                stem=stem,
            )
            for stem in ["alpha", "beta", "gamma"]
        ]

    def test_command_never_hands_assetstudio_verbatim_destination(self):
        with tempfile.TemporaryDirectory() as t:
            root = Path(t)
            _, cache = self.make(root, [])
            command = cache._command(
                r"\\?\C:\game\resources.assets",
                r"\\?\C:\Users\user\Desktop\atlas-data\import-work\.tmp-abc",
                ["-m", "dump"],
            )
            self.assertFalse(any(arg.startswith("\\\\?\\") for arg in command))
            self.assertIn(r"C:\Users\user\Desktop\atlas-data\import-work\.tmp-abc", command)

    def test_runner_transient_failure_is_not_retried_twice(self):
        # Importer.run is the retry layer for runner-backed exports;
        # the cache must not multiply attempts around it.
        with tempfile.TemporaryDirectory() as t:
            root = Path(t)
            calls = []
            bundles, cache = self.make(root, calls)
            attempts = []
            def flaky(command):
                attempts.append(command)
                raise RuntimeError("Reading game assets failed (exit 3221225794)")
            cache.runner = flaky
            with self.assertRaises(RuntimeError):
                cache.export(
                    bundles / "alpha.prefab_abc.bundle",
                    root / "work" / "alpha",
                    ["-m", "dump"],
                )
            self.assertEqual(len(attempts), 1)


    def test_unsupported_gameobject_type_is_dropped_not_empty(self):
        # AssetStudioModCLI rejects gameObject (empty output, zero
        # exit); the asset list still names GameObjects, so the
        # supported remainder is exported as-is.
        with tempfile.TemporaryDirectory() as t:
            root = Path(t)
            calls = []
            bundles, cache = self.make(root, calls)
            cache.export(
                bundles / "alpha.prefab_abc.bundle",
                root / "work" / "alpha",
                ["-m", "dump", "-t", "gameObject,monoBehaviour",
                 "--export-asset-list", "xml"],
            )
            self.assertEqual(len(calls), 1)
            self.assertIn("monoBehaviour", calls[0])
            self.assertNotIn("gameObject,monoBehaviour", calls[0])
            self.assertTrue((root / "work" / "alpha" / "1.txt").is_file())

    def test_unsupported_transform_type_dumps_by_pathid(self):
        # Transform files are read by overlay consumers, so the
        # fallback lists the source, then dumps matching PathIDs
        # without a type filter.
        with tempfile.TemporaryDirectory() as t:
            root = Path(t)
            calls = []
            bundles, cache = self.make(root, calls)
            cache.export(
                bundles / "alpha.prefab_abc.bundle",
                root / "work" / "alpha",
                ["-m", "dump", "--load-all", "-t",
                 "gameObject,transform,monoBehaviour",
                 "--export-asset-list", "xml"],
            )
            self.assertEqual(len(calls), 2)
            self.assertIn("info", calls[0])
            self.assertIn("--filter-by-pathid", calls[1])
            self.assertNotIn("gameObject,transform,monoBehaviour", calls[1])
            self.assertTrue((root / "work" / "alpha" / "1.txt").is_file())

    def test_pathid_chunks_merge_asset_lists(self):
        # Regression: chunks dumped into one folder left a single
        # chunk's filter-scoped assets.xml standing, truncating
        # the index consumers read (Aurora/overlay fresh-import
        # failures).  The merged list must name every chunk.
        with tempfile.TemporaryDirectory() as t:
            root = Path(t)
            bundles, cache = self.make(root, [])
            total = 1500

            def runner(command):
                destination = Path(command[command.index("-o") + 1])
                destination.mkdir(parents=True, exist_ok=True)
                if "info" in command:
                    ids = range(1, total + 1)
                else:
                    ids = [
                        int(value)
                        for value in command[
                            command.index("--filter-by-pathid") + 1
                        ].split(",")
                    ]
                document = ET.Element("Assets")
                for ident in ids:
                    entry = ET.SubElement(document, "Asset")
                    for tag, value in [
                        ("Name", f"asset{ident}"),
                        ("Type", "Transform"),
                        ("PathID", str(ident)),
                        ("Source", "CAB-alpha"),
                    ]:
                        ET.SubElement(entry, tag).text = value
                    if "info" not in command:
                        (destination / f"{ident}.txt").write_text(
                            str(ident), encoding="utf-8"
                        )
                ET.ElementTree(document).write(
                    destination / "assets.xml", encoding="utf-8"
                )

            cache.runner = runner
            cache.export(
                bundles / "alpha.prefab_abc.bundle",
                root / "work" / "alpha",
                ["-m", "dump", "--load-all", "-t", "transform",
                 "-g", "none", "-f", "pathID",
                 "--export-asset-list", "xml"],
            )
            listed = {
                entry.findtext("PathID")
                for entry in ET.parse(
                    root / "work" / "alpha" / "assets.xml"
                ).getroot()
            }
            self.assertEqual(listed, {str(i) for i in range(1, total + 1)})
            self.assertTrue((root / "work" / "alpha" / "1.txt").is_file())
            self.assertTrue(
                (root / "work" / "alpha" / f"{total}.txt").is_file()
            )

    def test_pathid_chunks_renumber_chunk_local_name_collisions(self):
        # Regression: fresh Aurora shape/hazards imports failed with
        # "PathID dump chunks produced conflicting Capsule.txt".
        # AssetStudio disambiguates same-named assets within one run
        # (Capsule.txt, Capsule (2).txt, ... with matching asset-list
        # names), but numbering restarts per 700-id chunk, so the
        # next chunk's Capsules collide with the previous chunk's.
        # The merge must renumber file and entry together so every
        # merged Name still resolves to its own PathID's file, the
        # contract extract_aurora_shape.load_scene asserts.
        import json

        with tempfile.TemporaryDirectory() as t:
            root = Path(t)
            bundles, cache = self.make(root, [])
            total = 702
            capsules = {1, 2, 701, 702}

            def authored(ident):
                return "Capsule" if ident in capsules else f"asset{ident}"

            def runner(command):
                destination = Path(command[command.index("-o") + 1])
                destination.mkdir(parents=True, exist_ok=True)
                if "info" in command:
                    ids = range(1, total + 1)
                else:
                    ids = [
                        int(value)
                        for value in command[
                            command.index("--filter-by-pathid") + 1
                        ].split(",")
                    ]
                document = ET.Element("Assets")
                counts = {}
                for ident in ids:
                    # Chunk-local disambiguation, as AssetStudio
                    # does within a single run.
                    counts[authored(ident)] = (
                        counts.get(authored(ident), 0) + 1
                    )
                    count = counts[authored(ident)]
                    name = authored(ident)
                    if count > 1:
                        name = f"{name} ({count})"
                    entry = ET.SubElement(document, "Asset")
                    for tag, value in [
                        ("Name", name),
                        ("Type", "Transform"),
                        ("PathID", str(ident)),
                        ("Source", "CAB-alpha"),
                    ]:
                        ET.SubElement(entry, tag).text = value
                    if "info" not in command:
                        (destination / f"{name}.txt").write_text(
                            json.dumps(
                                {"type": "Transform", "m_PathID": ident}
                            ),
                            encoding="utf-8",
                        )
                ET.ElementTree(document).write(
                    destination / "assets.xml", encoding="utf-8"
                )

            cache.runner = runner
            cache.export(
                bundles / "alpha.prefab_abc.bundle",
                root / "work" / "alpha",
                ["-m", "dump", "--load-all", "-t",
                 "gameObject,monoBehaviour,transform,meshFilter",
                 "--export-asset-list", "xml", "-g", "none"],
            )
            dump = root / "work" / "alpha"
            entries = list(ET.parse(dump / "assets.xml").getroot())
            self.assertEqual(len(entries), total)
            names = [entry.findtext("Name") for entry in entries]
            self.assertEqual(len(set(names)), total)
            for entry in entries:
                content = json.loads(
                    (dump / (entry.findtext("Name") + ".txt")).read_text(
                        encoding="utf-8"
                    )
                )
                self.assertEqual(
                    content["m_PathID"], int(entry.findtext("PathID"))
                )
            capsule_names = sorted(
                entry.findtext("Name")
                for entry in entries
                if int(entry.findtext("PathID")) in capsules
            )
            self.assertEqual(
                capsule_names,
                ["Capsule", "Capsule (2)", "Capsule (3)", "Capsule (4)"],
            )

    def test_pathid_chunk_duplicate_names_without_file_conflict(self):
        # Duplicate asset names across chunks must not alias even
        # when no file bytes conflict: a listed-but-unexported asset
        # still gets a unique merged name, identical bytes for a
        # distinct asset are copied under its renumbered name
        # instead of deduped away, and an unlisted conflicting file
        # (a MonoScript descriptor beside its component) is kept
        # under a suffixed name rather than failing the merge.
        with tempfile.TemporaryDirectory() as t:
            root = Path(t)
            bundles, cache = self.make(root, [])
            total = 702
            authored = {1: "Foo", 2: "Bar", 701: "Foo", 702: "Bar"}

            def runner(command):
                destination = Path(command[command.index("-o") + 1])
                destination.mkdir(parents=True, exist_ok=True)
                if "info" in command:
                    ids = range(1, total + 1)
                else:
                    ids = [
                        int(value)
                        for value in command[
                            command.index("--filter-by-pathid") + 1
                        ].split(",")
                    ]
                document = ET.Element("Assets")
                for ident in ids:
                    name = authored.get(ident, f"asset{ident}")
                    entry = ET.SubElement(document, "Asset")
                    for tag, value in [
                        ("Name", name),
                        ("Type", "Transform"),
                        ("PathID", str(ident)),
                        ("Source", "CAB-alpha"),
                    ]:
                        ET.SubElement(entry, tag).text = value
                    if "info" in command or ident == 701:
                        # 701 is listed but never exported.
                        continue
                    text = "identical" if name == "Bar" else str(ident)
                    (destination / f"{name}.txt").write_text(
                        text, encoding="utf-8"
                    )
                if "info" not in command:
                    (destination / "LeakingRadiation.txt").write_text(
                        "descriptor" if 1 in ids else "component",
                        encoding="utf-8",
                    )
                ET.ElementTree(document).write(
                    destination / "assets.xml", encoding="utf-8"
                )

            cache.runner = runner
            cache.export(
                bundles / "alpha.prefab_abc.bundle",
                root / "work" / "alpha",
                ["-m", "dump", "--load-all", "-t", "transform",
                 "--export-asset-list", "xml", "-g", "none"],
            )
            dump = root / "work" / "alpha"
            entries = {
                entry.findtext("PathID"): entry.findtext("Name")
                for entry in ET.parse(dump / "assets.xml").getroot()
            }
            self.assertEqual(len(entries), total)
            self.assertEqual(len(set(entries.values())), total)
            self.assertEqual(entries["1"], "Foo")
            self.assertEqual(entries["701"], "Foo (2)")
            self.assertEqual(entries["2"], "Bar")
            self.assertEqual(entries["702"], "Bar (2)")
            self.assertEqual(
                (dump / "Bar (2).txt").read_text(encoding="utf-8"),
                "identical",
            )
            self.assertEqual(
                {
                    path.read_text(encoding="utf-8")
                    for path in dump.glob("LeakingRadiation*.txt")
                },
                {"descriptor", "component"},
            )

    def _merge_chunks(self, root, chunks):
        """Merge synthetic PathID chunks; each chunk is a list of
        (Name, Type, PathID, Source, file text or None)."""
        produced = root / "produced"
        produced.mkdir(parents=True)
        merge = asset_export_cache._ChunkMerge(
            produced, ["-m", "dump"], "aurora.bundle"
        )
        for index, chunk in enumerate(chunks):
            folder = root / f"chunk{index}"
            folder.mkdir()
            document = ET.Element("Assets")
            for name, kind, path_id, source, text in chunk:
                entry = ET.SubElement(document, "Asset")
                for tag, value in [
                    ("Name", name),
                    ("Type", kind),
                    ("PathID", path_id),
                    ("Source", source),
                ]:
                    ET.SubElement(entry, tag).text = value
                if text is not None:
                    (folder / f"{name}.txt").write_text(
                        text, encoding="utf-8"
                    )
            ET.ElementTree(document).write(
                folder / "assets.xml", encoding="utf-8"
            )
            merge.merge(folder)
        return produced, merge.entries

    def test_chunk_merge_dedupes_same_asset_across_chunks(self):
        # Regression: Aurora Hazards failed on a real import whose
        # merged dump held two identical PrefabSpawn files.  The
        # same asset (Source/PathID/Type) is re-exported in several
        # PathID chunks under chunk-local names (PrefabSpawn,
        # PrefabSpawn (11), ...); keying identity on Name renumbered
        # each re-export instead of deduping it, so the merged list
        # and folder accumulated duplicates.  One asset must merge
        # to one entry and one file, with Name.txt resolving to it.
        with tempfile.TemporaryDirectory() as t:
            produced, entries = self._merge_chunks(
                Path(t),
                [
                    [
                        ("PrefabSpawn", "MonoBehaviour", "11202",
                         "CAB-aurora", "spawn"),
                        ("MonoScript", "MonoScript", "296",
                         "CAB-aurora", "script"),
                    ],
                    [
                        ("PrefabSpawn (11)", "MonoBehaviour", "11202",
                         "CAB-aurora", "spawn"),
                        ("MonoScript (2)", "MonoScript", "296",
                         "CAB-aurora", "script"),
                    ],
                    [
                        ("PrefabSpawn (40)", "MonoBehaviour", "11202",
                         "CAB-aurora", "spawn"),
                    ],
                ],
            )
            self.assertEqual(len(entries), 2)
            self.assertEqual(
                sorted(path.name for path in produced.iterdir()),
                ["MonoScript.txt", "PrefabSpawn.txt"],
            )
            for entry in entries:
                self.assertTrue(
                    (produced / (entry.findtext("Name") + ".txt")).is_file()
                )
            by_path_id = {
                entry.findtext("PathID"): entry.findtext("Name")
                for entry in entries
            }
            self.assertEqual(by_path_id["11202"], "PrefabSpawn")
            self.assertEqual(by_path_id["296"], "MonoScript")

    def test_chunk_merge_listed_then_exported_lands_under_merged_name(self):
        # The same asset listed but not exported in one chunk and
        # exported under a chunk-local name in a later chunk: the
        # file must land under the merged entry's name, not copy
        # beside it under the chunk-local stem.
        with tempfile.TemporaryDirectory() as t:
            produced, entries = self._merge_chunks(
                Path(t),
                [
                    [
                        ("Foo", "Transform", "5", "CAB-alpha", None),
                        ("Bar", "Transform", "6", "CAB-alpha", "bar"),
                    ],
                    [
                        ("Foo (11)", "Transform", "5",
                         "CAB-alpha", "foo"),
                    ],
                ],
            )
            self.assertEqual(len(entries), 2)
            self.assertEqual(
                sorted(path.name for path in produced.iterdir()),
                ["Bar.txt", "Foo.txt"],
            )
            self.assertEqual(
                (produced / "Foo.txt").read_text(encoding="utf-8"), "foo"
            )
            names = {
                entry.findtext("PathID"): entry.findtext("Name")
                for entry in entries
            }
            self.assertEqual(names["5"], "Foo")

    def test_chunk_merge_pathid_naming_conflict_still_raises(self):
        # Under pathID naming a conflicting file cannot be renamed
        # without breaking PathID resolution, so the merge still
        # raises instead of renumbering or deduping it away.
        with tempfile.TemporaryDirectory() as t:
            root = Path(t)
            produced = root / "produced"
            produced.mkdir()
            merge = asset_export_cache._ChunkMerge(
                produced, ["-m", "dump", "-f", "pathID"], "alpha.bundle"
            )
            for index, text in enumerate(["first", "second"]):
                folder = root / f"chunk{index}"
                folder.mkdir()
                document = ET.Element("Assets")
                entry = ET.SubElement(document, "Asset")
                for tag, value in [
                    ("Name", "Foo"),
                    ("Type", "Transform"),
                    ("PathID", "5"),
                    ("Source", f"CAB-{index}"),
                ]:
                    ET.SubElement(entry, tag).text = value
                (folder / "5.txt").write_text(text, encoding="utf-8")
                ET.ElementTree(document).write(
                    folder / "assets.xml", encoding="utf-8"
                )
                if index == 0:
                    merge.merge(folder)
                else:
                    with self.assertRaisesRegex(
                        RuntimeError, "conflicting 5.txt"
                    ):
                        merge.merge(folder)

    def test_empty_export_without_asset_list_keeps_listing(self):
        # Zero-file export with no --export-asset-list requested
        # still stores the info listing, so legitimately empty
        # results are listing-only, never a cached empty folder.
        with tempfile.TemporaryDirectory() as t:
            root = Path(t)
            calls = []
            bundles, cache = self.make(root, calls)
            def runner(command):
                calls.append(command)
                destination = Path(command[command.index("-o") + 1])
                destination.mkdir(parents=True, exist_ok=True)
                if "info" in command:
                    (destination / "assets.xml").write_text(
                        "<Assets />", encoding="utf-8"
                    )
            cache.runner = runner
            cache.export(
                bundles / "alpha.prefab_abc.bundle",
                root / "work" / "alpha",
                ["-m", "dump", "-t", "monoBehaviour"],
            )
            self.assertTrue(
                (root / "work" / "alpha" / "assets.xml").is_file()
            )

    def test_double_empty_export_raises_and_caches_nothing(self):
        with tempfile.TemporaryDirectory() as t:
            root = Path(t)
            bundles, cache = self.make(root, [])
            def runner(command):
                destination = Path(command[command.index("-o") + 1])
                destination.mkdir(parents=True, exist_ok=True)
            cache.runner = runner
            with self.assertRaises(RuntimeError):
                cache.export(
                    bundles / "alpha.prefab_abc.bundle",
                    root / "work" / "alpha",
                    ["-m", "dump", "-t", "monoBehaviour"],
                )
            self.assertFalse(
                cache.cached(
                    bundles / "alpha.prefab_abc.bundle",
                    ["-m", "dump", "-t", "monoBehaviour"],
                )
            )

    def test_poisoned_empty_entry_is_reexported(self):
        with tempfile.TemporaryDirectory() as t:
            root = Path(t)
            calls = []
            bundles, cache = self.make(root, calls)
            source = bundles / "alpha.prefab_abc.bundle"
            options = ["-m", "dump", "-t", "monoBehaviour"]
            key = cache._cache_key(source, options)
            entry = cache.root / key
            entry.mkdir(parents=True)
            (entry / asset_export_cache.MANIFEST).write_text(
                '{"files": {}}\n', encoding="utf-8"
            )
            cache.export(source, root / "work" / "alpha", options)
            self.assertEqual(len(calls), 1)
            self.assertTrue((root / "work" / "alpha" / "1.txt").is_file())

    def test_many_bundles_one_process_split_to_per_bundle_layout(self):
        with tempfile.TemporaryDirectory() as t:
            root = Path(t)
            calls = []
            bundles, cache = self.make(root, calls)
            identified = cache.export_many(self.jobs(root, bundles))
            self.assertEqual(len(calls), 1)
            self.assertIn("fileName", calls[0])
            for stem in ["alpha", "beta", "gamma"]:
                folder = root / "work" / stem
                self.assertEqual(
                    (folder / "1.txt").read_text(), "dump of " + stem
                )
                entries = list(ET.parse(folder / "assets.xml").getroot())
                self.assertEqual(len(entries), 1)
                self.assertEqual(entries[0].findtext("Source"), "CAB-" + stem)
                self.assertEqual(identified[folder], "CAB-" + stem)
            # A repeat request is served entirely from the cache.
            cache.export_many(self.jobs(root, bundles))
            self.assertEqual(len(calls), 1)

    def test_ambiguous_batch_falls_back_to_per_bundle_exports(self):
        with tempfile.TemporaryDirectory() as t:
            root = Path(t)
            calls = []
            bundles, cache = self.make(root, calls, ambiguous=True)
            cache.export_many(self.jobs(root, bundles))
            # One wasted batch, then one process per bundle.
            self.assertEqual(len(calls), 4)
            for stem in ["alpha", "beta", "gamma"]:
                self.assertEqual(
                    (root / "work" / stem / "1.txt").read_text(),
                    "dump of " + stem,
                )

    def test_single_export_reused_until_source_changes(self):
        with tempfile.TemporaryDirectory() as t:
            root = Path(t)
            calls = []
            bundles, cache = self.make(root, calls)
            source = bundles / "alpha.prefab_abc.bundle"
            options = ["-m", "dump", "-t", "monoBehaviour", "-g", "none"]
            cache.export(source, root / "one", options)
            cache.export(source, root / "two", options)
            self.assertEqual(len(calls), 1)
            source.write_bytes(b"alpha changed, different size")
            cache.export(source, root / "three", options)
            self.assertEqual(len(calls), 2)

    def test_hit_and_miss_are_logged(self):
        with tempfile.TemporaryDirectory() as t:
            root = Path(t)
            calls, messages = [], []
            bundles, cache = self.make(root, calls, messages=messages)
            source = bundles / "alpha.prefab_abc.bundle"
            options = ["-m", "dump", "-g", "none"]
            cache.export(source, root / "one", options)
            cache.export(source, root / "two", options)
            self.assertIn(
                "export cache miss: alpha.prefab_abc.bundle", messages
            )
            self.assertIn("export cache hit: alpha.prefab_abc.bundle", messages)
            messages.clear()
            cache.export_many(self.jobs(root, bundles))
            # The single export above used different options, so all
            # three batched jobs miss the first time.
            self.assertTrue(
                any("0 hit(s), 3 miss(es)" in m for m in messages), messages
            )
            messages.clear()
            cache.export_many(self.jobs(root, bundles))
            self.assertTrue(
                any("3 hit(s), 0 miss(es)" in m for m in messages), messages
            )

    def test_overwrite_and_task_cap_do_not_split_cache_entries(self):
        # Encyclopedia dumps pass -r, overlay/ion/drillable dumps do
        # not; the exports are identical and must share one entry.
        with tempfile.TemporaryDirectory() as t:
            root = Path(t)
            calls = []
            bundles, cache = self.make(root, calls)
            source = bundles / "alpha.prefab_abc.bundle"
            base = ["-m", "dump", "--load-all", "-g", "none", "-f", "pathID"]
            cache.export(source, root / "one", [*base, "-r"])
            cache.export(source, root / "two", base)
            cache.export(
                source, root / "three", [*base, "--max-export-tasks", "2"]
            )
            self.assertEqual(len(calls), 1)
            for folder in ["one", "two", "three"]:
                self.assertEqual(
                    (root / folder / "1.txt").read_text(), "dump of alpha"
                )

    def test_corrupt_cache_entry_is_reexported(self):
        with tempfile.TemporaryDirectory() as t:
            root = Path(t)
            calls = []
            bundles, cache = self.make(root, calls)
            source = bundles / "alpha.prefab_abc.bundle"
            options = ["-m", "dump", "-g", "none"]
            cache.export(source, root / "one", options)
            entry = next(p for p in (root / "cache").iterdir() if p.is_dir())
            (entry / "1.txt").write_text("tampered longer content")
            cache.export(source, root / "two", options)
            self.assertEqual(len(calls), 2)
            self.assertEqual((root / "two/1.txt").read_text(), "dump of alpha")




class ManifestWalkTests(unittest.TestCase):
    def test_manifest_and_fingerprint_cover_nested_files(self):
        import os

        with tempfile.TemporaryDirectory() as t:
            root = Path(t)
            (root / "sub/deep").mkdir(parents=True)
            (root / "a.txt").write_text("a", encoding="utf-8")
            (root / "sub/b.txt").write_text("bb", encoding="utf-8")
            (root / "sub/deep/c.txt").write_text("ccc", encoding="utf-8")
            (root / "atlas-export-cache.json").write_text(
                "{}", encoding="utf-8"
            )
            manifest = _manifest(root)
            self.assertEqual(
                {name: size for name, (size, _mtime) in manifest.items()},
                {
                    "a.txt": 1,
                    os.path.join("sub", "b.txt"): 2,
                    os.path.join("sub", "deep", "c.txt"): 3,
                },
            )
            fingerprint = _stat_fingerprint(root)
            self.assertEqual(
                [row[0] for row in fingerprint],
                sorted([*manifest, "atlas-export-cache.json"]),
            )


class BatchSplitSalvageTests(unittest.TestCase):
    def run_layout(self, layout):
        root = Path(tempfile.mkdtemp())
        self.addCleanup(lambda: __import__("shutil").rmtree(root, ignore_errors=True))
        calls, messages = [], []
        bundles, cache = ExportCacheTests().make(
            root, calls, layout=layout, messages=messages
        )
        jobs = ExportCacheTests().jobs(root, bundles)
        cache.export_many(jobs)
        return root, calls, messages, cache

    def test_listed_but_unexported_asset_falls_back_for_that_bundle_only(self):
        # A partial batched split must not be cached as canonical: the
        # affected bundle is verified with a single-bundle export
        # (which here has the same gap and is accepted), while the
        # other bundles are salvaged from the batch.
        root, calls, messages, cache = self.run_layout("missing-file")
        self.assertEqual(len(calls), 2)
        beta = root / "work/beta"
        self.assertEqual((beta / "1.txt").read_text(), "dump of beta")
        entries = list(ET.parse(beta / "assets.xml").getroot())
        self.assertEqual([e.findtext("PathID") for e in entries], ["1", "2"])
        self.assertTrue(
            any("1/2 listed" in m and "MonoBehaviour: 1" in m for m in messages),
            messages,
        )

    def test_unmapped_source_falls_back_for_that_bundle_only(self):
        root, calls, messages, cache = self.run_layout("unmapped")
        # One batch (alpha+beta salvaged) plus one single export (gamma).
        self.assertEqual(len(calls), 2)
        for stem in ["alpha", "beta", "gamma"]:
            self.assertEqual(
                (root / "work" / stem / "1.txt").read_text(), "dump of " + stem
            )
        self.assertTrue(
            any("gamma" in m and "maps to 0" in m for m in messages), messages
        )
        self.assertTrue(cache._batching)

    def test_second_source_claiming_prefab_falls_back_for_that_bundle(self):
        root, calls, messages, cache = self.run_layout("shared-source")
        self.assertEqual(len(calls), 2)
        for stem in ["alpha", "beta", "gamma"]:
            self.assertEqual(
                (root / "work" / stem / "1.txt").read_text(), "dump of " + stem
            )
        self.assertTrue(any("two sources claim" in m for m in messages), messages)

    def test_flat_source_folder_layout_also_splits(self):
        root, calls, messages, cache = self.run_layout("flat-source")
        self.assertEqual(len(calls), 1)
        for stem in ["alpha", "beta", "gamma"]:
            self.assertEqual(
                (root / "work" / stem / "1.txt").read_text(),
                "dump of " + stem,
            )

    def test_missing_source_folders_disable_batching_for_later_stages(self):
        # Regression shape from the import log: assets.xml maps every
        # prefab to a CAB source, but no source folder exists in the
        # batched output.  Later stage processes sharing the cache
        # root must not pay for another wasted batch.
        import shutil

        root, calls, messages, cache = self.run_layout("missing-folder")
        self.assertEqual(len(calls), 4)  # one batch + per-bundle fallback
        self.assertFalse(cache._batching)
        self.assertTrue(
            any("export folder for source" in m for m in messages), messages
        )
        # Drop the cached entries but keep the marker, then simulate
        # the next stage process with a fresh ExportCache.
        for entry in (root / "cache").iterdir():
            if entry.is_dir():
                shutil.rmtree(entry)
        calls.clear()
        messages.clear()
        later = ExportCache(
            root / "cache",
            "dotnet",
            root / "AssetStudioModCLI.dll",
            root / "game/Managed",
            runner=fake_assetstudio(calls, layout="missing-folder"),
            logger=messages.append,
        )
        later.export_many(
            ExportCacheTests().jobs(root, root / "bundles")
        )
        self.assertEqual(len(calls), 3)  # per-bundle only, no wasted batch
        self.assertTrue(
            any("disabled by an earlier stage" in m for m in messages),
            messages,
        )

    def test_missing_asset_list_falls_back_and_disables_batching(self):
        root, calls, messages, cache = self.run_layout("no-list")
        self.assertEqual(len(calls), 4)
        self.assertFalse(cache._batching)
        self.assertTrue(any("no assets.xml" in m for m in messages), messages)

class LoadAllKeyTests(unittest.TestCase):
    def test_load_all_keys_siblings_and_catalog_only_when_load_all(self):
        with tempfile.TemporaryDirectory() as t:
            root = Path(t)
            bundles = root / "aa/StandaloneWindows64"
            bundles.mkdir(parents=True)
            source = bundles / "alpha.prefab_abc.bundle"
            source.write_bytes(b"alpha")
            sibling = bundles / "beta.bundle"
            sibling.write_bytes(b"beta")
            (root / "aa/catalog.json").write_text("{}")
            load_all = ["-m", "dump", "--load-all"]
            plain = ["-m", "dump"]
            before = cache_key(source, load_all)
            plain_before = cache_key(source, plain)
            sibling.write_bytes(b"beta-updated")
            self.assertNotEqual(cache_key(source, load_all), before)
            self.assertEqual(cache_key(source, plain), plain_before)
            before = cache_key(source, load_all)
            (root / "aa/catalog.json").write_text('{"changed": true}')
            self.assertNotEqual(cache_key(source, load_all), before)
            # resources.assets beside a scene source is a sibling too.
            scene = root / "level1"
            scene.write_bytes(b"scene")
            (root / "resources.assets").write_bytes(b"res")
            scene_key = cache_key(scene, load_all)
            (root / "resources.assets").write_bytes(b"res-updated")
            self.assertNotEqual(cache_key(scene, load_all), scene_key)

    def test_managed_fingerprint_covers_every_dll(self):
        with tempfile.TemporaryDirectory() as t:
            managed = Path(t)
            (managed / "Assembly-CSharp.dll").write_bytes(b"a")
            (managed / "FMODUnity.dll").write_bytes(b"b")
            before = managed_fingerprint(managed)
            (managed / "FMODUnity.dll").write_bytes(b"b-updated")
            self.assertNotEqual(managed_fingerprint(managed), before)


class LoadAllMemoTests(unittest.TestCase):
    """The sibling scan behind --load-all keying runs once per folder.

    Regression: cache_key() rescanned (stat + sampled hash) every
    sibling bundle for every job, so a stage with hundreds of
    load-all jobs in one bundle folder paid the full folder scan
    hundreds of times.
    """

    def test_dependency_loader_once_per_folder_and_keys_unchanged(self):
        with tempfile.TemporaryDirectory() as t:
            root = Path(t)
            calls = []
            bundles, cache = ExportCacheTests().make(root, calls)
            jobs = ExportCacheTests().jobs(root, bundles)
            # Unmemoised keys, computed the old way, are the oracle:
            # memoising must not change any cache key.
            expected = {
                job["stem"]: cache_key(
                    job["source"], job["options"], cache.extra
                )
                for job in jobs
            }
            with mock.patch.object(
                asset_export_cache,
                "_load_all_dependencies",
                wraps=asset_export_cache._load_all_dependencies,
            ) as loader:
                cache.export_many(jobs)
                cache.export_many(jobs)
                # Per-bundle option variants in the same folder share
                # the scan too: raw exports each carry their own
                # --filter-by-pathid list, and -r / --max-export-tasks
                # do not affect dependencies.
                for index, job in enumerate(jobs):
                    cache.export(
                        job["source"],
                        root / f"raw-{index}",
                        [
                            "-m",
                            "exportRaw",
                            "--load-all",
                            "--filter-by-pathid",
                            str(index + 1),
                            "-r",
                            "--max-export-tasks",
                            "2",
                        ],
                    )
                self.assertEqual(loader.call_count, 1)
                for job in jobs:
                    key, entry = cache._entry_for(
                        job["source"], job["options"]
                    )
                    self.assertEqual(key, expected[job["stem"]])
                    self.assertIsNotNone(entry)
                # A different folder is a different scan, and dropping
                # --load-all is a different dependency identity.
                other = root / "other-bundles"
                other.mkdir()
                (other / "delta.prefab_abc.bundle").write_bytes(b"delta")
                cache.export(
                    other / "delta.prefab_abc.bundle",
                    root / "delta",
                    ["-m", "dump", "--load-all"],
                )
                self.assertEqual(loader.call_count, 2)
                cache.export(
                    jobs[0]["source"], root / "plain", ["-m", "dump"]
                )
                self.assertEqual(loader.call_count, 3)

    def test_concurrent_first_access_scans_once(self):
        import time

        with tempfile.TemporaryDirectory() as t:
            root = Path(t)
            calls = []
            bundles, cache = ExportCacheTests().make(root, calls)
            jobs = ExportCacheTests().jobs(root, bundles)
            expected = {
                job["stem"]: cache_key(
                    job["source"], job["options"], cache.extra
                )
                for job in jobs
            }
            real = asset_export_cache._load_all_dependencies

            def slow_loader(source, options):
                # Widen the race: without the per-folder lock every
                # worker would start its own scan here.
                time.sleep(0.05)
                return real(source, options)

            keys = {}
            barrier = threading.Barrier(len(jobs) * 4)

            def probe(index):
                job = jobs[index % len(jobs)]
                barrier.wait(timeout=10)
                keys[index] = cache._entry_for(
                    job["source"], job["options"]
                )[0]

            with mock.patch.object(
                asset_export_cache,
                "_load_all_dependencies",
                side_effect=slow_loader,
            ) as loader:
                threads = [
                    threading.Thread(target=probe, args=(index,))
                    for index in range(len(jobs) * 4)
                ]
                for thread in threads:
                    thread.start()
                for thread in threads:
                    thread.join(timeout=10)
            self.assertEqual(loader.call_count, 1)
            for index, key in keys.items():
                self.assertEqual(
                    key, expected[jobs[index % len(jobs)]["stem"]]
                )

    def test_memo_is_scoped_to_the_cache_instance(self):
        # A sibling changing mid-import does not rekey jobs already
        # keyed by this ExportCache, but the next stage's fresh
        # ExportCache rescans and rekeys.
        with tempfile.TemporaryDirectory() as t:
            root = Path(t)
            calls = []
            bundles, cache = ExportCacheTests().make(root, calls)
            source = bundles / "alpha.prefab_abc.bundle"
            options = ["-m", "dump", "--load-all"]
            before = cache._entry_for(source, options)[0]
            (bundles / "beta.prefab_abc.bundle").write_bytes(
                b"beta-updated, different size"
            )
            self.assertEqual(cache._entry_for(source, options)[0], before)
            fresh = ExportCache(
                root / "cache",
                "dotnet",
                root / "AssetStudioModCLI.dll",
                root / "game/Managed",
                runner=fake_assetstudio([]),
                logger=lambda message: None,
            )
            self.assertNotEqual(
                fresh._entry_for(source, options)[0], before
            )
            self.assertEqual(
                fresh._entry_for(source, options)[0],
                cache_key(source, options, fresh.extra),
            )

    def test_batch_fallback_reuses_the_computed_key(self):
        # The per-bundle fallback must not fingerprint the source (or
        # rescan siblings) a second time: export_many already keyed
        # every job.
        with tempfile.TemporaryDirectory() as t:
            root = Path(t)
            calls = []
            bundles, cache = ExportCacheTests().make(
                root, calls, ambiguous=True
            )
            jobs = ExportCacheTests().jobs(root, bundles)
            with mock.patch.object(
                asset_export_cache,
                "_load_all_dependencies",
                wraps=asset_export_cache._load_all_dependencies,
            ) as loader, mock.patch.object(
                asset_export_cache,
                "_stat_fingerprint",
                wraps=asset_export_cache._stat_fingerprint,
            ) as fingerprint:
                cache.export_many(jobs)
            self.assertEqual(len(calls), 4)  # batch + 3 fallbacks
            self.assertEqual(loader.call_count, 1)
            self.assertEqual(fingerprint.call_count, len(jobs))


if __name__ == "__main__":
    unittest.main()


class SharedExportTests(unittest.TestCase):
    def test_parallel_identical_exports_spawn_once_and_hardlink(self):
        import os
        import threading
        import time

        with tempfile.TemporaryDirectory() as t:
            root = Path(t)
            calls = []

            def runner(command):
                calls.append(command)
                time.sleep(0.05)
                destination = Path(command[command.index("-o") + 1])
                destination.mkdir(parents=True, exist_ok=True)
                (destination / "1.txt").write_text("dump", encoding="utf-8")

            bundles = root / "bundles"
            bundles.mkdir()
            source = bundles / "alpha.prefab_abc.bundle"
            source.write_bytes(b"alpha")
            cache = ExportCache(
                root / "cache", "dotnet", root / "tool.dll", root / "Managed",
                runner=runner, logger=lambda message: None,
            )
            options = ["-m", "dump", "-g", "none"]
            stats = [{}, {}]
            threads = [
                threading.Thread(
                    target=cache.export,
                    args=(source, root / name, options),
                    kwargs={"stats": stats[index]},
                )
                for index, name in enumerate(["one", "two"])
            ]
            for thread in threads:
                thread.start()
            for thread in threads:
                thread.join(timeout=10)
            self.assertEqual(len(calls), 1)
            self.assertEqual(sorted(s["hit"] for s in stats), [False, True])
            entry = next(p for p in (root / "cache").iterdir() if p.is_dir())
            self.assertEqual(
                os.stat(root / "one/1.txt").st_ino,
                os.stat(entry / "1.txt").st_ino,
            )
            self.assertEqual(cache.spawns, 1)
            self.assertIn("1 AssetStudio spawn(s)", cache.summary())


class UniqueDirTests(unittest.TestCase):
    def test_collision_retries_with_a_new_name(self):
        # Windows parallel sections sharing the cache through junctions
        # raised FileExistsError (WinError 183) creating the uuid temp
        # directory; an existing directory must never be reused.
        with tempfile.TemporaryDirectory() as tmp:
            # _unique_dir resolves the parent; macOS temp dirs live
            # under /var -> /private/var, so compare resolved paths.
            root = Path(os.path.realpath(tmp))
            taken = uuid_module.UUID(int=1)
            fresh = uuid_module.UUID(int=2)
            (root / (".tmp-" + taken.hex)).mkdir()
            with mock.patch(
                "asset_export_cache.uuid.uuid4", side_effect=[taken, fresh]
            ):
                made = _unique_dir(root, ".tmp-")
            self.assertEqual(made, root / (".tmp-" + fresh.hex))
            self.assertTrue(made.is_dir())

    def test_concurrent_creation_never_collides(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            made = []
            threads = [
                threading.Thread(
                    target=lambda: made.append(_unique_dir(root, ".tmp-"))
                )
                for _ in range(32)
            ]
            for thread in threads:
                thread.start()
            for thread in threads:
                thread.join()
            self.assertEqual(len(set(made)), 32)
            self.assertTrue(all(path.is_dir() for path in made))


class UniqueDirFallbackTests(unittest.TestCase):
    def test_non_collision_file_exists_uses_local_fallback(self):
        # WinError 183 for a candidate that does not exist is not a
        # name collision (seen creating through a Windows junction);
        # retrying uuid names cannot fix it.
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(os.path.realpath(tmp)) / "asset-export-cache"
            root.mkdir()
            calls = []
            real_mkdir = os.mkdir

            def flaky(path, *args):
                calls.append(Path(path))
                if Path(path).parent == root:
                    raise FileExistsError(183, "already exists", str(path))
                return real_mkdir(path, *args)

            made = _unique_dir(root, ".tmp-", mkdir=flaky)
            self.assertTrue(made.is_dir())
            self.assertIn(".atlas-local-", str(made))
            # One failed attempt in the shared root, not 100 retries.
            self.assertEqual(
                len([c for c in calls if c.parent == root]), 1
            )

    def test_symlinked_parent_resolves_to_target(self):
        with tempfile.TemporaryDirectory() as tmp:
            target = Path(tmp) / "real-cache"
            target.mkdir()
            link = Path(tmp) / "linked-cache"
            try:
                link.symlink_to(target, target_is_directory=True)
            except OSError:
                self.skipTest("symlinks unavailable")
            made = _unique_dir(link, ".tmp-")
            self.assertEqual(made.parent, Path(os.path.realpath(target)))
            self.assertTrue(made.is_dir())
