"""Synthetic save fixtures only; never include a player's save in source control."""

import math
import sys
import subprocess
import zipfile
import zlib
import hashlib
import json
import os
from pathlib import Path
import struct
import tempfile
import unittest
from unittest.mock import patch
import read_save as reader


class PrefabNameTests(unittest.TestCase):
    def test_inventory_only_prefabs_use_localized_game_names(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            unmanaged = root / "game/StreamingAssets/SNUnmanagedData"
            language = unmanaged / "LanguageFiles"
            language.mkdir(parents=True)
            (language / "English.json").write_text(
                '{// comment\n"NutrientBlock":"Nutrient block", "Flare":"Flare"}'
            )
            (unmanaged / "prefabs.db").write_bytes(
                struct.pack("<i", 2)
                + record(b"food-id")
                + record(b"WorldEntities/Natural/nutrientblock.prefab")
                + record(b"flare-id")
                + record(b"WorldEntities/Tools/Flare.prefab")
            )
            (root / "manifest.json").write_text(
                json.dumps({"source_game": str(root / "game")})
            )
            labels = reader.metadata_labels(root)
            self.assertEqual(labels["food-id"]["name"], "Nutrient block")
            self.assertEqual(labels["flare-id"]["name"], "Flare")
            # Match the app's embedded stdin invocation, with no repository
            # imports. The script must never travel on the command line:
            # Windows rejects command lines over its length limit
            # (WinError 206), and the embedded reader exceeds it.
            save = root / "save"
            save.mkdir()
            fixture(save)
            reader_path = Path(reader.__file__)
            script = (
                reader_path.with_name("save_base_plans.py").read_bytes()
                + b"\n"
                + reader_path.read_bytes()
            )
            command = [
                sys.executable,
                "-I",
                "-",
                "--save",
                str(save),
                "--data",
                str(root),
            ]
            self.assertTrue(all(len(argument) < 32767 for argument in command))
            result = subprocess.run(
                command,
                cwd=root,
                input=script,
                capture_output=True,
                timeout=30,
            )
            self.assertEqual(
                result.returncode, 0, result.stderr.decode(errors="replace")
            )
            self.assertEqual(json.loads(result.stdout)["snapshot_version"], 4)
            (unmanaged / "prefabs.db").unlink()
            self.assertEqual(reader.metadata_labels(root), {})


def var(n):
    result = bytearray()
    while n > 127:
        result.append((n & 127) | 128)
        n >>= 7
    return bytes(result + bytes([n]))


def field(n, v):
    if isinstance(v, str):
        v = v.encode()
    if isinstance(v, bytes):
        return var(n * 8 + 2) + var(len(v)) + v
    return var(n * 8) + var(v)


def float_field(n, v):
    return var(n * 8 + 5) + struct.pack("<f", v)


def double_field(n, v):
    return var(n * 8 + 1) + struct.pack("<d", v)


def record(v):
    return var(len(v)) + v


def component(name, value, enabled=True):
    return record(field(1, name) + field(2, 1 if enabled else 0)) + record(value)


def fixture(folder):
    player = field(1, 5) + field(8, field(1, "Scanner") + field(2, b""))
    obj = (
        record(field(2, 1) + field(6, "player"))
        + record(field(1, 2))
        + component("Player", player)
        + component("UnityEngine.Transform", field(1, b""))
    )
    scene = field(1, 2) + field(3, obj)
    dataset = field(1, 1) + field(2, field(1, "Player") + field(2, scene))
    (folder / "gameinfo.json").write_text(
        json.dumps({"protoBufVersion": 13, "gameTime": 60})
    )
    (folder / "scene-objects.bin").write_bytes(record(dataset))
    (folder / "global-objects.bin").write_bytes(
        record(field(1, 1369164567) + field(2, 4)) + record(field(1, 0))
    )


def saved_object(uid, class_id="", parent="", extra=None, active=True):
    extra = extra or {}
    descriptor = (
        field(2, 1 if active else 0)
        + field(6, uid)
        + field(7, class_id)
        + field(8, parent)
    )
    data = record(descriptor) + record(field(1, len(extra) + 1))
    data += component("UnityEngine.Transform", field(1, b""))
    return data + b"".join(component(name, value) for name, value in extra.items())


def write_cells(folder, payload, waiter=False):
    cells = folder / "CellsCache"
    cells.mkdir(exist_ok=True)
    raw = (
        record(field(1, 10) + field(2, 1))
        + record(field(5 if waiter else 3, len(payload)))
        + payload
    )
    with zipfile.ZipFile(cells / "synthetic.zip", "w") as archive:
        archive.writestr("cell.bin", b"CMP\x00" + zlib.compress(raw))


class ReaderTests(unittest.TestCase):
    def test_nested_rotations_and_missing_parents(self):
        def obj(uid, parent, pos, rotation=(0, 0, 0, 1)):
            return {
                "id": uid,
                "parent": parent,
                "local": {"position": pos, "rotation": rotation, "scale": [1, 1, 1]},
            }

        root = obj("root", "", [100, 0, 0], [0, 0, math.sqrt(0.5), math.sqrt(0.5)])
        middle = obj("middle", "root", [10, 0, 0])
        child = obj("child", "middle", [1, 0, 0])
        index = {o["id"]: o for o in (root, middle, child)}
        for a, b in zip(reader.world_position(child, index), [100, 11, 0]):
            self.assertAlmostEqual(a, b)
        self.assertIsNone(
            reader.world_position(obj("orphan", "missing", [1, 2, 3]), index)
        )
        root["parent"] = "child"
        self.assertIsNone(reader.world_position(child, index))

    def test_waiter_forest_and_cached_inventory_ownership(self):
        with tempfile.TemporaryDirectory() as tmp:
            folder = Path(tmp)
            fixture(folder)
            locker = record(field(1, 1)) + saved_object(
                "locker", "locker-class", extra={"StorageContainer": b""}
            )
            item = record(field(1, 1)) + saved_object(
                "item", "quartz-class", parent="locker", extra={"Pickupable": b""}
            )
            self.assertEqual(len(reader.forest(locker + item)), 2)
            with self.assertRaises(ValueError):
                reader.tree(locker + item)
            write_cells(folder, locker + item, waiter=True)
            data = folder / "data"
            data.mkdir()
            (data / "metadata.json").write_text(
                json.dumps({"types": [{"id": "quartz-class", "name": "Quartz"}]})
            )
            value = reader.read_save(folder, data)
            marker = next(o for o in value["map_objects"] if o["id"] == "locker")
            self.assertEqual(marker["inventory"], ["Quartz"])
            self.assertEqual(marker["object_kind"], "Storage")
            self.assertFalse(any(o["id"] == "item" for o in value["map_objects"]))
            self.assertEqual(value["coverage"]["skipped_records"], 0)

    def test_nonfinite_component_timer_does_not_skip_record(self):
        with tempfile.TemporaryDirectory() as tmp:
            folder = Path(tmp)
            fixture(folder)
            payload = record(field(1, 1)) + saved_object(
                "juvenile",
                "juvenile-class",
                extra={
                    "SeaEmperorJuvenile": float_field(2, math.inf)
                    + double_field(3, math.nan)
                },
            )
            write_cells(folder, payload)
            value = reader.read_save(folder)
            self.assertEqual(value["coverage"]["skipped_records"], 0)
            self.assertFalse(value["coverage"]["partial"])
            self.assertTrue(
                any(o["id"] == "juvenile" for o in value["map_objects"])
            )
            json.dumps(value, allow_nan=False)

    def test_nonfinite_transform_is_unresolved_not_skipped(self):
        with tempfile.TemporaryDirectory() as tmp:
            folder = Path(tmp)
            fixture(folder)
            descriptor = field(6, "juvenile") + field(7, "juvenile-class")
            transform = field(
                1,
                float_field(1, math.inf)
                + float_field(2, 0.0)
                + float_field(3, 0.0),
            )
            payload = (
                record(field(1, 1))
                + record(descriptor)
                + record(field(1, 1))
                + component("UnityEngine.Transform", transform)
            )
            write_cells(folder, payload)
            value = reader.read_save(folder)
            self.assertEqual(value["coverage"]["skipped_records"], 0)
            self.assertEqual(value["coverage"]["unresolved_positions"], 1)
            self.assertTrue(value["coverage"]["partial"])
            self.assertFalse(
                any(o["id"] == "juvenile" for o in value["map_objects"])
            )

    def test_truncated_component_float_still_skips_record(self):
        with tempfile.TemporaryDirectory() as tmp:
            folder = Path(tmp)
            fixture(folder)
            payload = record(field(1, 1)) + saved_object(
                "juvenile",
                "juvenile-class",
                extra={"SeaEmperorJuvenile": var(2 * 8 + 5) + b"\x00\x00"},
            )
            write_cells(folder, payload)
            value = reader.read_save(folder)
            self.assertEqual(value["coverage"]["skipped_records"], 1)
            self.assertTrue(value["coverage"]["partial"])

    def test_bounded_inner_decompression(self):
        data = b"CMP\x00" + zlib.compress(b"x" * 1000)
        with (
            patch.object(reader, "LIMIT", 100),
            self.assertRaisesRegex(ValueError, "Decompressed cell"),
        ):
            reader.unpack_cell(data)
        with self.assertRaisesRegex(ValueError, "Invalid compressed"):
            reader.unpack_cell(data[:-2])

    def test_entity_slot_fields_are_not_swapped(self):
        with tempfile.TemporaryDirectory() as tmp:
            folder = Path(tmp)
            fixture(folder)
            # EntitySlotData: 2=biome, 3=allowed flags, 4=density,
            # 5=local position. EntitySlot: 2=allowed list,
            # 4=biome, 7=density.
            slot_data = (
                field(2, 42) + field(3, 1 | 16) + float_field(4, 0.5)
                + field(5, float_field(1, 1.0) + float_field(2, -2.0)
                        + float_field(3, 3.0))
            )
            placeholder = record(field(1, 1)) + saved_object(
                "placeholder", "placeholder-class",
                extra={"EntitySlotsPlaceholder": field(2, slot_data)},
            )
            direct = record(field(1, 1)) + saved_object(
                "direct", "direct-class",
                extra={"EntitySlot": field(2, 0) + field(2, 4)
                       + field(4, 7) + float_field(7, 0.25)},
            )
            write_cells(folder, placeholder + direct, waiter=True)
            slots = {slot["id"]: slot
                     for slot in reader.read_save(folder)["slots"]}
            self.assertEqual(slots["placeholder:0"]["biome"], 42)
            self.assertEqual(slots["placeholder:0"]["allowed_types"],
                             ["Small", "Creature"])
            self.assertEqual(slots["placeholder:0"]["density"], 0.5)
            self.assertEqual(slots["placeholder:0"]["position"], [1.0, -2.0, 3.0])
            self.assertEqual(slots["direct"]["biome"], 7)
            self.assertEqual(slots["direct"]["allowed_types"],
                             ["Small", "Creature"])
            self.assertEqual(slots["direct"]["density"], 0.25)

    def test_partial_cache_read_is_reported(self):
        with tempfile.TemporaryDirectory() as tmp:
            folder = Path(tmp)
            fixture(folder)
            write_cells(folder, b"unsupported record")
            value = reader.read_save(folder)
            self.assertEqual(value["coverage"]["skipped_records"], 1)
            self.assertTrue(value["coverage"]["partial"])
            self.assertTrue(value["coverage"]["warnings"])

    def test_missing_cells_cache_batch_columns_report_interior_gaps_only(self):
        with tempfile.TemporaryDirectory() as tmp:
            folder = Path(tmp)
            fixture(folder)
            cells = folder / "CellsCache"
            cells.mkdir()
            for name in (
                "baked-batch-cells-0-grp0.zip",
                "baked-batch-cells-1-grp0.zip",
                "baked-batch-cells-3-grp0.zip",
                "baked-batch-cells-3-grp1.zip",
                "baked-batch-cells-6-grp0.zip",
                "unrelated.zip",
            ):
                with zipfile.ZipFile(cells / name, "w"):
                    pass
            value = reader.read_save(folder)
            self.assertEqual(
                value["coverage"]["cells_cache_missing_batch_columns"], [2, 4, 5]
            )
            self.assertTrue(value["coverage"]["partial"])

    def test_cells_cache_edge_columns_are_not_claimed_missing(self):
        with tempfile.TemporaryDirectory() as tmp:
            folder = Path(tmp)
            fixture(folder)
            cells = folder / "CellsCache"
            cells.mkdir()
            for column in (3, 4):
                with zipfile.ZipFile(
                    cells / f"baked-batch-cells-{column}-grp0.zip", "w"
                ):
                    pass
            value = reader.read_save(folder)
            self.assertEqual(
                value["coverage"]["cells_cache_missing_batch_columns"], []
            )

    def test_invalid_zip_is_an_actionable_reader_error(self):
        with tempfile.TemporaryDirectory() as tmp:
            folder = Path(tmp)
            fixture(folder)
            (folder / "CellsCache").mkdir()
            (folder / "CellsCache" / "bad.zip").write_bytes(b"broken")
            result = subprocess.run(
                [sys.executable, str(Path(reader.__file__)), "--save", str(folder)],
                capture_output=True,
                text=True,
            )
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("Cannot read save:", result.stderr)
            self.assertNotIn("Traceback", result.stderr)

    def test_read_is_read_only_and_parses_discoveries(self):
        with tempfile.TemporaryDirectory() as tmp:
            folder = Path(tmp)
            fixture(folder)

            def digest():
                return {
                    p.name: (
                        hashlib.sha256(p.read_bytes()).hexdigest(),
                        p.stat().st_mtime_ns,
                    )
                    for p in folder.iterdir()
                }

            before = digest()
            value = reader.read_save(folder)
            self.assertEqual(value["encyclopedia"], ["Scanner"])
            self.assertEqual(before, digest())

    def test_truncated_and_invalid_wire_rejected(self):
        for data in (b"\x80", b"\x0a\x05x", b"\x0d\x00", b"\x0b", b"\x00"):
            with self.subTest(data=data), self.assertRaises(ValueError):
                reader.fields(data)

    def test_packed_ids(self):
        self.assertEqual(reader.numbers([var(1119) + var(1132), 1119]), [1119, 1132])

    def test_unknown_components_can_be_skipped(self):
        obj = (
            record(field(6, "test"))
            + record(field(1, 1))
            + component("UnknownType", field(99, "unknown"))
        )
        self.assertEqual(reader.tree(obj, single=True)[0]["id"], "test")

    def test_rejects_trailing_tree_bytes(self):
        with self.assertRaises(ValueError):
            reader.tree(record(field(1, 0)) + b"extra")

    def test_rejects_version_and_corruption(self):
        for info, message in (
            ({"protoBufVersion": 999}, "newer game version"),
            ({"protoBufVersion": 5, "version": 3}, "Unsupported save format"),
            ({"protoBufVersion": 13, "corrupted": True}, "corrupted"),
            ({"protoBufVersion": 13, "isFallback": True}, "Damaged save"),
            ({"protoBufVersion": 13, "version": 99}, "newer game version"),
        ):
            with tempfile.TemporaryDirectory() as tmp:
                folder = Path(tmp)
                fixture(folder)
                (folder / "gameinfo.json").write_text(json.dumps(info))
                with self.assertRaisesRegex(ValueError, message):
                    reader.read_save(folder)

    def test_rejects_oversized_input(self):
        with tempfile.TemporaryDirectory() as tmp:
            folder = Path(tmp)
            fixture(folder)
            with patch.object(reader, "LIMIT", 10), self.assertRaises(ValueError):
                reader.read_save(folder)

    def test_changed_save_rejected(self):
        with tempfile.TemporaryDirectory() as tmp:
            folder = Path(tmp)
            fixture(folder)
            original = reader.tree

            def changing(*args, **kwargs):
                result = original(*args, **kwargs)
                (folder / "gameinfo.json").write_text('{"changed":true}')
                return result

            with (
                patch.object(reader, "tree", changing),
                self.assertRaisesRegex(ValueError, "changed while reading"),
            ):
                reader.read_save(folder)

    @unittest.skipUnless(os.environ.get("ATLAS_TEST_SAVE"), "Optional local save test")
    def test_real_save(self):
        value = reader.read_save(os.environ["ATLAS_TEST_SAVE"])
        self.assertTrue(value["locations"])
        self.assertTrue(value["encyclopedia"])


if __name__ == "__main__":
    unittest.main()


class ReaderSemanticsTests(unittest.TestCase):
    def test_duplicate_component_keeps_first(self):
        data = (
            record(field(1, 1))
            + record(field(6, "a"))
            + record(field(1, 2))
            + component("Beacon", field(2, "First"))
            + component("Beacon", field(2, "Second"))
        )
        obj = reader.tree(data)[0]
        self.assertEqual(obj["components"]["Beacon"][2], [b"First"])

    def test_loose_bin_overrides_zip_and_tombstone_suppresses(self):
        def payload(uid):
            return record(field(1, 1)) + saved_object(uid, uid + "-class")

        with tempfile.TemporaryDirectory() as tmp:
            folder = Path(tmp)
            fixture(folder)
            write_cells(folder, payload("zipped"))
            cells = folder / "CellsCache"
            raw = (
                record(field(1, 10) + field(2, 1))
                + record(field(3, len(payload("loose"))))
                + payload("loose")
            )
            (cells / "cell.bin").write_bytes(b"CMP\x00" + zlib.compress(raw))
            ids = {o["id"] for o in reader.read_save(folder)["map_objects"]}
            self.assertIn("loose", ids)
            self.assertNotIn("zipped", ids)
            (cells / "cell.bin").unlink()
            (cells / "cell.bin.deleted").write_bytes(b"")
            ids = {o["id"] for o in reader.read_save(folder)["map_objects"]}
            self.assertNotIn("zipped", ids)

    def test_cmp_wrapped_top_level_files(self):
        with tempfile.TemporaryDirectory() as tmp:
            folder = Path(tmp)
            fixture(folder)
            for name in ("scene-objects.bin", "global-objects.bin"):
                path = folder / name
                path.write_bytes(b"CMP\x00" + zlib.compress(path.read_bytes()))
            self.assertEqual(reader.read_save(folder)["encyclopedia"], ["Scanner"])

    def test_duplicate_cached_id_is_partial(self):
        with tempfile.TemporaryDirectory() as tmp:
            folder = Path(tmp)
            fixture(folder)
            one = record(field(1, 1)) + saved_object("dup", "dup-class")
            write_cells(folder, one + one, waiter=True)
            value = reader.read_save(folder)
            self.assertEqual(value["coverage"]["duplicate_records"], 1)
            self.assertTrue(value["coverage"]["partial"])

    def test_snapshot_omits_default_map_object_fields(self):
        with tempfile.TemporaryDirectory() as tmp:
            folder = Path(tmp)
            fixture(folder)
            locker = record(field(1, 1)) + saved_object(
                "locker", "locker-class", extra={"StorageContainer": b""}
            )
            write_cells(folder, locker)
            marker = next(
                o for o in reader.read_save(folder)["map_objects"]
                if o["id"] == "locker"
            )
            for absent in ("inventory", "inventory_status", "active",
                           "stored", "attached", "components", "tech",
                           "prefab", "parent_id", "owner_id"):
                self.assertNotIn(absent, marker)
            self.assertEqual(marker["object_kind"], "Storage")

    def test_base_ping_present_in_save_is_kept(self):
        base = _obj("base", components={
            "Base": {}, "PingInstance": _ping("base-guid"),
        }, pos=(5, -10, 5))
        signals = reader.extract_signals(
            {"base": base}, {}, set(),
            {"localisation": {"PingBase": "Base"}},
            {"warnings": []},
        )
        self.assertEqual([s["ping_type"] for s in signals], ["Base"])
        self.assertEqual(signals[0]["label"], "Base")


class InventoryLedgerTests(unittest.TestCase):
    def test_nearest_container_capsule_exclusion_and_player_deduplication(self):
        def obj(uid, parent="", pickup=False):
            return dict(
                id=uid,
                parent=parent,
                class_id="ore",
                components={"Pickupable": {}} if pickup else {},
            )

        objects = {
            o["id"]: o
            for o in [
                obj("vehicle"),
                obj("locker", "vehicle"),
                obj("ore", "locker", True),
                obj("capsule"),
                obj("hidden", "capsule", True),
                obj("player-item", "", True),
                obj("loose", "", True),
            ]
        }
        rows = reader.inventory_ledger(
            objects,
            {"vehicle": "Vehicle", "locker": "Storage", "capsule": "Time capsule"},
            {"ore": {"tech": "Ore", "name": "Ore"}},
            [objects["player-item"], objects["player-item"]],
        )
        self.assertEqual({r["id"] for r in rows}, {"ore", "player-item"})
        self.assertEqual(next(r["owner"] for r in rows if r["id"] == "ore"), "locker")

    def test_equipped_gear_is_not_stock(self):
        def obj(uid, parent="", pickup=False, components=None):
            comps = dict(components or {})
            if pickup:
                comps["Pickupable"] = {}
            return dict(id=uid, parent=parent, class_id="ore", components=comps)

        def slot_pair(slot, item):
            return field(1, slot) + field(2, item)

        objects = {
            o["id"]: o
            for o in [
                obj("vehicle", components={
                    "Vehicle": {5: [slot_pair("VehicleModule1", "module")]},
                }),
                obj("module", "vehicle", True),
                obj("locker", "vehicle"),
                obj("ore", "locker", True),
                obj("charger", components={
                    "Charger": {2: [slot_pair("Battery1", "battery")]},
                }),
                obj("battery", "charger", True),
                obj("spare", "charger", True),
            ]
        }
        kinds = {"vehicle": "Vehicle", "locker": "Storage",
                 "charger": "Storage"}
        rows = reader.inventory_ledger(objects, kinds, {}, [])
        self.assertEqual({r["id"] for r in rows}, {"ore", "spare"})
        contents, stored = reader.inventory_ownership(objects, kinds, {})
        self.assertNotIn("Ore", contents.get("vehicle", []))
        self.assertIn("module", stored)


class CoverageHonestyTests(unittest.TestCase):
    def test_duplicate_scene_object_id_is_partial(self):
        with tempfile.TemporaryDirectory() as tmp:
            folder = Path(tmp)
            fixture(folder)
            # Append a second global record reusing the player id.
            duplicate = record(field(1, 1)) + saved_object("player")
            (folder / "global-objects.bin").write_bytes(
                record(field(1, 1369164567) + field(2, 4)) + duplicate
            )
            value = reader.read_save(folder)
            self.assertEqual(value["coverage"]["duplicate_records"], 1)
            self.assertTrue(value["coverage"]["partial"])

    def test_incomplete_base_plan_is_partial(self):
        with tempfile.TemporaryDirectory() as tmp:
            folder = Path(tmp)
            fixture(folder)
            reader.extract_base_plans = lambda objects, labels: [
                {
                    "id": "base",
                    "name": "Base 1",
                    "plan": None,
                    "world_origin": None,
                    "warnings": ["could not read"],
                    "unsupported_count": 1,
                }
            ]
            try:
                value = reader.read_save(folder)
            finally:
                del reader.extract_base_plans
            self.assertTrue(value["coverage"]["partial"])
            self.assertTrue(
                any("saved base" in w for w in value["coverage"]["warnings"])
            )

    def test_save_labels_resolve_tech_and_entry_ids(self):
        with tempfile.TemporaryDirectory() as tmp:
            data = Path(tmp)
            (data / "blueprint-rules.json").write_text(json.dumps({
                "tech_ids": {"Fragment": 801, "Part": 7},
                "names": {"Fragment": "Fragment", "Part": "Part"},
                "blueprints": {"Part": [{"kind": "scan", "tech": "Fragment", "count": 3}]},
            }))
            (data / "encyclopedia.json").write_text(json.dumps({
                "entries": [{"id": "Fish", "title": "Peeper"}]
            }))
            (data / "events.json").write_text(json.dumps({
                "events": [{"id": "RadioA", "title": "Hello\nWorld"}]
            }))
            result = {
                "known_tech": [7, 999],
                "partial_scans": [{"tech": 801, "progress": 0, "unlocked": 0}],
                "encyclopedia": ["Fish"],
                "completed_goals": ["OnPlayRadioA"],
            }
            labels = reader.save_labels(data, result, {})
            self.assertEqual(labels["tech_labels"]["801"]["tech"], "Fragment")
            self.assertEqual(labels["tech_labels"]["801"]["required"], 3)
            self.assertEqual(labels["tech_labels"]["801"]["target"], "Part")
            self.assertNotIn("999", labels["tech_labels"])
            self.assertEqual(labels["entry_labels"]["Fish"], "Peeper")
            self.assertEqual(labels["entry_labels"]["OnPlayRadioA"], "Hello")


def _obj(uid, parent="", class_id="", components=None, pos=(0, 0, 0),
         rotation=(0, 0, 0, 1), scale=(1, 1, 1), active=True, enabled=None):
    components = components or {}
    return {
        "id": uid,
        "parent": parent,
        "class_id": class_id,
        "components": components,
        "component_enabled": {
            name: (enabled or {}).get(name, True) for name in components
        },
        "active": active,
        "create_empty": False,
        "override_prefab": False,
        "merge_object": False,
        "local": {
            "position": list(pos),
            "rotation": list(rotation),
            "scale": list(scale),
        },
    }


def _ping(guid="guid-1", visible=True, color=0):
    return {
        1: [2],
        2: [1 if visible else 0],
        3: [color],
        4: [guid.encode()],
    }


class SignalStructureTests(unittest.TestCase):
    def coverage(self):
        return {"warnings": []}

    def test_tree_retains_active_and_component_enabled(self):
        data = (
            record(field(1, 1))
            + record(field(1, 1) + field(2, 0) + field(6, "a") + field(9, 1) + field(10, 1))
            + record(field(1, 1))
            + component("PingInstance", b"", enabled=False)
        )
        obj = reader.tree(data)[0]
        self.assertFalse(obj["active"])
        self.assertTrue(obj["create_empty"])
        self.assertTrue(obj["override_prefab"])
        self.assertTrue(obj["merge_object"])
        self.assertFalse(obj["component_enabled"]["PingInstance"])

    def test_world_transform_composes_rotation_scale_and_docked_parent(self):
        yaw90 = [0, math.sqrt(0.5), 0, math.sqrt(0.5)]
        cyclops = _obj("cyclops", components={"SubRoot": {}, "CyclopsMotorMode": {}},
                       pos=(100, -50, 0), rotation=yaw90, scale=(2, 1, 1))
        seamoth = _obj("seamoth", parent="cyclops",
                       components={"SeaMoth": {}, "Vehicle": {2: [b"Zippy"]}},
                       pos=(10, 0, 0))
        objects = {o["id"]: o for o in (cyclops, seamoth)}
        transform = reader.world_transform(seamoth, objects)
        self.assertAlmostEqual(transform["position"][0], 100)
        self.assertAlmostEqual(transform["position"][2], -20)
        self.assertAlmostEqual(transform["rotation"][1], math.sqrt(0.5))
        structures = reader.extract_structures(objects, {}, {})
        kinds = {s["id"]: s["kind"] for s in structures}
        self.assertEqual(kinds, {"cyclops": "Cyclops", "seamoth": "Seamoth"})
        docked = next(s for s in structures if s["id"] == "seamoth")
        self.assertEqual(docked["owner_id"], "cyclops")
        self.assertEqual(docked["custom_name"], "Zippy")
        self.assertIsNone(reader.world_transform(_obj("x", parent="missing"), objects))

    def test_structure_modules_keep_slot_tech_and_name(self):
        pair = field(1, "ExosuitArmLeft") + field(2, "arm-1")
        prawn = _obj("prawn", components={
            "Exosuit": {},
            "Vehicle": {2: [b"Claws"], 5: [pair]},
        })
        arm = _obj("arm-1", class_id="drill-class")
        objects = {o["id"]: o for o in (prawn, arm)}
        labels = {"drill-class": {
            "tech": "ExosuitDrillArmModule", "name": "Prawn Suit Drill Arm",
        }}
        structures = reader.extract_structures(objects, labels, {})
        self.assertEqual(structures[0]["modules"], [{
            "slot": "ExosuitArmLeft",
            "id": "arm-1",
            "tech": "ExosuitDrillArmModule",
            "name": "Prawn Suit Drill Arm",
            "state": {},
        }])

    def test_beacon_deployed_attached_hidden_custom_and_duplicate_guid(self):
        def beacon(uid, guid, attached=False, visible=True, color=2):
            root = _obj(uid, components={
                "Beacon": {2: [b"Home"]},
                "Pickupable": {6: [1 if attached else 0]},
            }, pos=(1, 2, 3))
            ping = _obj(uid + "-ping", parent=uid,
                        components={"PingInstance": _ping(guid, visible, color)})
            return root, ping

        objects = {}
        for pair in (beacon("b1", "g1", visible=False),
                     beacon("b2", "g1"),
                     beacon("b3", "g3", attached=True)):
            for o in pair:
                objects[o["id"]] = o
        signals = reader.extract_signals(objects, {}, set(), {}, self.coverage())
        self.assertEqual(len(signals), 1)
        self.assertEqual(signals[0]["label"], "Home")
        self.assertFalse(signals[0]["visible"])
        self.assertEqual(signals[0]["color_index"], 2)
        self.assertEqual(signals[0]["ping_type"], "Beacon")

    def test_story_signal_disabled_inactive_and_unknown(self):
        story = _obj("story", components={
            "SignalPing": {2: [b"LifepodSignal"], 3: [b""]},
            "PingInstance": _ping("story-guid"),
        })
        # SignalPing pos vector encoded as nested float fields.
        pos = b"".join(
            var(i * 8 + 5) + struct.pack("<f", v)
            for i, v in enumerate((10.0, -20.0, 30.0), 1)
        )
        story["components"]["SignalPing"][3] = [pos]
        disabled = _obj("disabled", components={"PingInstance": _ping("d")},
                        enabled={"PingInstance": False})
        inactive = _obj("inactive", components={"Beacon": {}, "PingInstance": _ping("i")},
                        active=False)
        unknown = _obj("unknown", components={"PingInstance": _ping("u")})
        objects = {o["id"]: o for o in (story, disabled, inactive, unknown)}
        coverage = self.coverage()
        signals = reader.extract_signals(
            objects, {}, set(),
            {"localisation": {"LifepodSignal": "Lifepod 6 Signal"}},
            coverage,
        )
        self.assertEqual([s["id"] for s in signals], ["story"])
        self.assertEqual(signals[0]["position"], [10.0, -20.0, 30.0])
        self.assertEqual(signals[0]["label"], "Lifepod 6 Signal")
        self.assertEqual(coverage["unresolved_signals"], 1)

    def test_equipped_chip_only_and_sunbeam_active(self):
        pos = b"".join(
            var(i * 8 + 5) + struct.pack("<f", v)
            for i, v in enumerate((1.0, 2.0, 3.0), 1)
        )
        chip = _obj("chip", components={"Signal": {1: [pos], 2: [b"TargetKey"]}})
        spare = _obj("spare", components={"Signal": {1: [pos], 2: [b"SpareKey"]}})
        handler = _obj("handler", components={
            "StoryGoalCustomEventHandler": {1: [1]}
        })
        save_map = {
            "localisation": {"TargetKey": "Target", "SunbeamKey": "Rendezvous"},
            "sunbeam": {"position": [9, 8, 7], "label_key": "SunbeamKey",
                        "display_in_manager": False},
        }
        signals = reader.extract_signals(
            {"handler": handler}, {}, set(), save_map, self.coverage(),
            [chip, spare], {"Chip1": "chip"},
        )
        self.assertEqual([s["ping_type"] for s in signals], ["Signal", "Sunbeam"])
        self.assertEqual(signals[0]["label"], "Target")
        self.assertFalse(signals[1]["display_in_manager"])
        handler["components"]["StoryGoalCustomEventHandler"][1] = [0]
        signals = reader.extract_signals(
            {"handler": handler}, {}, set(), save_map, self.coverage(),
            [chip, spare], {},
        )
        self.assertEqual(signals, [])


class NestedStructureAndStorySignalTests(unittest.TestCase):
    def coverage(self):
        return {"unresolved_signals": 0}

    def test_cyclops_children_are_not_separate_cyclops(self):
        root = _obj("cyc", components={"SubRoot": {2: [b""]}}, pos=(0, 0, 0))
        helm = _obj("helm", parent="cyc",
                    components={"CyclopsHelmHUDManager": {}}, pos=(1, 0, 0))
        tube = _obj("tube", parent="cyc",
                    components={"CyclopsDecoyLoadingTube": {}}, pos=(2, 0, 0))
        moth = _obj("moth", parent="cyc",
                    components={"SeaMoth": {}}, pos=(3, 0, 0))
        objects = {o["id"]: o for o in (root, helm, tube, moth)}
        labels = {"cyc-class": {"tech": "Cyclops", "name": "Cyclops"}}
        root["class_id"] = "cyc-class"
        structures = reader.extract_structures(objects, labels, {})
        self.assertEqual([s["kind"] for s in structures],
                         ["Cyclops", "Seamoth"])

    def test_story_signal_is_signal_type_despite_beacon_metadata(self):
        story = _obj("story", components={
            "SignalPing": {2: [b"Lifepod7Signal"], 3: [b""]},
            "Beacon": {2: [b""]},
            "PingInstance": _ping("story-guid"),
        })
        pos = b"".join(
            var(i * 8 + 5) + struct.pack("<f", v)
            for i, v in enumerate((10.0, -20.0, 30.0), 1)
        )
        story["components"]["SignalPing"][3] = [pos]
        save_map = {
            "ping_components": {"Beacon": {"ping_type": "Beacon",
                                           "ping_type_value": 6}},
            "localisation": {"Lifepod7Signal": "Lifepod 7"},
        }
        signals = reader.extract_signals(
            {"story": story}, {}, set(), save_map, self.coverage())
        self.assertEqual(signals[0]["ping_type"], "Signal")
        self.assertEqual(signals[0]["label"], "Lifepod 7")


class InspectSnapshotTests(unittest.TestCase):
    def test_state_fields_and_energy_sentinel(self):
        obj = _obj("tool", components={
            "Battery": {2: [42.5], 3: [100.0]},
            "EnergyMixin": {1: [-1.0], 2: [200.0]},
            "LiveMixin": {1: [80.0]},
            "Eatable": {1: [123.0]},
            "Oxygen": {1: [30.0]},
            "ColoredLabel": {2: [b"Ore"]},
            "Sign": {2: [b"Base"]},
        })
        self.assertEqual(reader.extract_state(obj), {
            "charge": 42.5,
            "capacity": 100.0,
            "max_energy": 200.0,
            "health": 80.0,
            "decay_start": 123.0,
            "oxygen": 30.0,
            "label_text": "Ore",
            "sign_text": "Base",
        })
        obj["components"]["EnergyMixin"] = {1: [55.0], 2: [-1.0]}
        state = reader.extract_state(obj)
        self.assertEqual(state["energy"], 55.0)
        self.assertNotIn("max_energy", state)
        self.assertEqual(reader.custom_name(obj), "Ore")

    def _world(self):
        pair = field(1, "SeamothModule1") + field(2, "storage-module")
        objects = {o["id"]: o for o in [
            _obj("cyclops", class_id="cyclops-class",
                 components={"SubRoot": {2: [b"Nautilus"]},
                             "CyclopsMotorMode": {},
                             "LiveMixin": {1: [900.0]}}),
            _obj("cyclops-locker", parent="cyclops",
                 components={"StorageContainer": {}}),
            _obj("locker-root", parent="cyclops-locker"),
            _obj("ore", parent="locker-root", class_id="ore-class",
                 components={"Pickupable": {}}),
            _obj("tool", parent="locker-root", class_id="tool-class",
                 components={"Pickupable": {}}),
            _obj("battery", parent="tool", class_id="battery-class",
                 components={"Pickupable": {},
                             "Battery": {2: [10.0], 3: [100.0]}}),
            _obj("moth", class_id="moth-class", pos=(5, 0, 0),
                 components={"SeaMoth": {},
                             "Vehicle": {2: [b"Zippy"], 5: [pair]},
                             "LiveMixin": {1: [300.0]},
                             "EnergyMixin": {1: [150.0], 2: [200.0]}}),
            _obj("storage-module", parent="moth", class_id="module-class",
                 components={"Pickupable": {},
                             "SeamothStorageContainer": {}}),
            _obj("module-root", parent="storage-module"),
            _obj("fish", parent="module-root", class_id="fish-class",
                 components={"Pickupable": {}, "Eatable": {1: [7.0]}}),
            _obj("loose", class_id="ore-class",
                 components={"Pickupable": {}}),
            _obj("sign", class_id="sign-class",
                 components={"Sign": {2: [b"Welcome"]}}),
        ]}
        labels = {
            "cyclops-class": {"tech": "Cyclops", "name": "Cyclops"},
            "moth-class": {"tech": "Seamoth", "name": "Seamoth"},
            "ore-class": {"tech": "Titanium", "name": "Titanium"},
            "tool-class": {"tech": "Scanner", "name": "Scanner"},
            "battery-class": {"tech": "Battery", "name": "Battery"},
            "module-class": {"tech": "SeamothStorageModule",
                             "name": "Storage module"},
            "fish-class": {"tech": "Peeper", "name": "Peeper"},
            "sign-class": {"tech": "Sign", "name": "Sign"},
        }
        kinds = {uid: reader.object_kind(o, labels)
                 for uid, o in objects.items()}
        return objects, labels, kinds

    def test_containers_inspect_items_and_nested_parent_chain(self):
        objects, labels, kinds = self._world()
        _contents, stored = reader.inventory_ownership(objects, kinds, labels)
        player_tool = _obj("p-tool", parent="p-root", class_id="tool-class",
                           components={"Pickupable": {}})
        player_battery = _obj("p-battery", parent="p-tool",
                              class_id="battery-class",
                              components={"Pickupable": {},
                                          "Battery": {2: [5.0], 3: [100.0]}})
        tank = _obj("tank", class_id="tank-class",
                    components={"Pickupable": {}, "Oxygen": {1: [90.0]}})
        pending = _obj("pending-item", class_id="ore-class",
                       components={"Pickupable": {}})
        labels["tank-class"] = {"tech": "Tank", "name": "Tank"}
        items = reader.extract_inspect_items(
            objects, labels, kinds, stored,
            [("player", [player_tool, player_battery]),
             ("equipment", [tank]),
             ("pending", [pending])],
            "player-1",
        )
        by_id = {item["id"]: item for item in items}
        self.assertNotIn("loose", by_id)
        self.assertEqual(by_id["p-tool"]["scope"], "player")
        self.assertEqual(by_id["p-battery"]["parent_id"], "p-tool")
        self.assertEqual(by_id["p-battery"]["state"]["charge"], 5.0)
        self.assertEqual(by_id["tank"]["scope"], "equipment")
        self.assertEqual(by_id["tank"]["state"], {"oxygen": 90.0})
        self.assertEqual(by_id["pending-item"]["scope"], "pending")
        self.assertEqual(by_id["storage-module"]["scope"], "equipped")
        self.assertEqual(by_id["ore"]["container_id"], "cyclops-locker")
        self.assertEqual(by_id["ore"]["owner_id"], "cyclops")
        self.assertEqual(by_id["battery"]["parent_id"], "tool")
        self.assertEqual(by_id["battery"]["container_id"], "cyclops-locker")
        self.assertLess(by_id["ore"]["order"], by_id["tool"]["order"])
        self.assertEqual(by_id["fish"]["container_id"], "storage-module")
        self.assertEqual(by_id["fish"]["owner_id"], "moth")

        containers = reader.extract_containers(objects, labels, items)
        by_container = {c["id"]: c for c in containers}
        self.assertEqual(set(by_container),
                         {"cyclops-locker", "storage-module"})
        locker = by_container["cyclops-locker"]
        self.assertEqual(locker["host_id"], "cyclops-locker")
        self.assertEqual(locker["owner_id"], "cyclops")
        self.assertEqual(locker["component"], "StorageContainer")
        # Direct contents only: the nested battery is not listed.
        self.assertEqual(locker["item_ids"], ["ore", "tool"])
        module = by_container["storage-module"]
        self.assertEqual(module["tech"], "SeamothStorageModule")
        self.assertEqual(module["owner_id"], "moth")
        self.assertEqual(module["item_ids"], ["fish"])

    def test_nested_host_equipment_and_descendant_containers(self):
        # Battery under a slot node (not direct child), a loaded
        # item in a loose tool with no container route, charger
        # and reactor equipment slots, a scanner-room storage
        # container on a descendant functionality node, a
        # containment planter distinct from the creature list,
        # and Cyclops contents owned by the outermost Cyclops
        # node rather than an intermediate Cyclops-component node.
        pair = field(1, "BatteryCharger1") + field(2, "charging")
        objects = {o["id"]: o for o in [
            _obj("base", components={"Base": {}}),
            _obj("charger", parent="base",
                 components={"Charger": {2: [pair]}}),
            _obj("charging", parent="charger", class_id="battery-class",
                 components={"Pickupable": {},
                             "Battery": {2: [50.0], 3: [100.0]}}),
            _obj("scanner-piece", parent="base"),
            _obj("scanner-func", parent="scanner-piece",
                 components={"MapRoomFunctionality": {}}),
            _obj("scanner-storage", parent="scanner-func",
                 components={"StorageContainer": {}}),
            _obj("scan-module", parent="scanner-storage",
                 class_id="module-class",
                 components={"Pickupable": {}}),
            _obj("park", parent="base",
                 components={"LargeRoomWaterPark": {}}),
            # No Planter component: it never serializes, so the
            # planter is structural from the WaterPark ancestor.
            _obj("park-planter", parent="park",
                 components={"StorageContainer": {}}),
            _obj("seed", parent="park-planter", class_id="ore-class",
                 components={"Pickupable": {}}),
            _obj("loose-tool", class_id="tool-class",
                 components={"Pickupable": {}}),
            _obj("slot-node", parent="loose-tool"),
            _obj("loose-battery", parent="slot-node",
                 class_id="battery-class",
                 components={"Pickupable": {},
                             "Battery": {2: [10.0], 3: [100.0]}}),
            _obj("cyclops", class_id="cyclops-class",
                 components={"SubRoot": {}, "CyclopsMotorMode": {}}),
            _obj("cyclops-inner", parent="cyclops",
                 components={"CyclopsHelmHUDManager": {}}),
            _obj("builtin-locker", parent="cyclops-inner",
                 components={"StorageContainer": {}}),
            _obj("locker-ore", parent="builtin-locker",
                 class_id="ore-class",
                 components={"Pickupable": {}}),
        ]}
        labels = {
            "cyclops-class": {"tech": "Cyclops", "name": "Cyclops"},
            "ore-class": {"tech": "Titanium", "name": "Titanium"},
            "tool-class": {"tech": "Welder", "name": "Repair tool"},
            "battery-class": {"tech": "Battery", "name": "Battery"},
            "module-class": {"tech": "MapRoomUpgradeScanRange",
                             "name": "Scanner Room Range Upgrade"},
        }
        kinds = {uid: reader.object_kind(o, labels)
                 for uid, o in objects.items()}
        _contents, stored = reader.inventory_ownership(
            objects, kinds, labels)
        items = reader.extract_inspect_items(
            objects, labels, kinds, stored, [], None)
        by_id = {item["id"]: item for item in items}
        # Loose tool itself is loose world loot, but its nested
        # battery is included through the ancestor chain so the
        # tool's map-object Inspect can list it.
        self.assertNotIn("loose-tool", by_id)
        self.assertIn("loose-battery", by_id)
        self.assertEqual(by_id["loose-battery"]["scope"], "nested")
        self.assertEqual(
            by_id["scan-module"]["container_id"], "scanner-storage")
        self.assertEqual(by_id["seed"]["container_id"], "park-planter")
        self.assertEqual(by_id["locker-ore"]["owner_id"], "cyclops")
        self.assertIn("cyclops", by_id["locker-ore"]["ancestor_ids"])
        containers = {
            c["id"]: c
            for c in reader.extract_containers(objects, labels, items)
        }
        self.assertEqual(
            containers["scanner-storage"]["ancestor_ids"],
            ["scanner-func", "scanner-piece", "base"],
        )
        self.assertEqual(
            containers["scanner-storage"]["item_ids"], ["scan-module"])
        # Host techs from ancestors, matching the imported sizes.
        self.assertEqual(containers["scanner-storage"]["tech"],
                         "BaseMapRoom")
        self.assertTrue(containers["park-planter"]["planter"])
        self.assertEqual(containers["park-planter"]["tech"],
                         "BaseWaterPark")
        self.assertNotIn("planter", containers["park"])
        self.assertEqual(containers["builtin-locker"]["owner_id"],
                         "cyclops")
        self.assertEqual(containers["builtin-locker"]["tech"],
                         "CyclopsLocker")
        equipment = reader.extract_host_equipment(objects, labels)
        self.assertEqual(len(equipment), 1)
        self.assertEqual(equipment[0]["host_id"], "charger")
        self.assertEqual(equipment[0]["slot"], "BatteryCharger1")
        self.assertEqual(equipment[0]["id"], "charging")
        self.assertEqual(equipment[0]["state"]["charge"], 50.0)
        self.assertEqual(equipment[0]["ancestor_ids"], ["base"])

        # Stored tool: battery under the slot node is included
        # and its ancestor chain reaches the tool.
        objects["loose-tool"]["parent"] = "builtin-locker"
        items = reader.extract_inspect_items(
            objects, labels, kinds, stored, [], None)
        by_id = {item["id"]: item for item in items}
        self.assertIn("loose-battery", by_id)
        self.assertEqual(
            by_id["loose-battery"]["ancestor_ids"][:2],
            ["slot-node", "loose-tool"],
        )

    def test_ledger_enrichment_keeps_crafting_semantics(self):
        objects, labels, kinds = self._world()
        rows = reader.inventory_ledger(objects, kinds, labels, [])
        by_id = {row["id"]: row for row in rows}
        # Equipped storage module stays out of crafting stock;
        # its contents and the Cyclops locker contents are stock.
        self.assertNotIn("storage-module", by_id)
        self.assertNotIn("loose", by_id)
        self.assertEqual(by_id["ore"]["owner"], "cyclops-locker")
        self.assertEqual(by_id["ore"]["container_id"], "cyclops-locker")
        self.assertEqual(by_id["ore"]["class_id"], "ore-class")
        self.assertEqual(by_id["battery"]["parent_id"], "tool")
        self.assertEqual(by_id["battery"]["state"]["charge"], 10.0)
        self.assertEqual(by_id["fish"]["container_id"], "storage-module")

    def test_lifepod_filtration_waterpark_and_seed_labels(self):
        # Guardrail for the Inspect host fixes: the lifepod's
        # code-built storage exists even when empty, filtration
        # hosts carry the base-piece tech, containment contents
        # group under the park with stacked capacity, wild
        # creatures stay out, and seed/unknown items never show
        # a raw class id.
        objects = {o["id"]: o for o in [
            _obj("pod", components={"EscapePod": {}}),
            _obj("base", components={"Base": {}}),
            _obj("filtration", parent="base", pos=(1, 0, 0),
                 components={"FiltrationMachine": {},
                             "StorageContainer": {}}),
            _obj("salt", parent="filtration", class_id="salt-class",
                 components={"Pickupable": {}}),
            _obj("park-low", parent="base", pos=(10, 0, 0),
                 components={"LargeRoomWaterPark": {}}),
            _obj("park-high", parent="base", pos=(10, 3.5, 0),
                 components={"LargeRoomWaterPark": {}}),
            _obj("fish", parent="park-low", class_id="fish-class",
                 components={"Pickupable": {},
                             "WaterParkCreature": {}}),
            _obj("egg", parent="park-low", class_id="egg-class",
                 components={"Pickupable": {}}),
            _obj("wild", class_id="fish-class", pos=(50, 0, 0),
                 components={"Pickupable": {},
                             "WaterParkCreature": {}}),
            _obj("seed", parent="filtration", class_id="seed-class",
                 components={"Pickupable": {}}),
            _obj("mystery", parent="filtration",
                 class_id="12345678-1234-1234-1234-123456789abc",
                 components={"Pickupable": {}}),
        ]}
        labels = {
            "salt-class": {"tech": "Salt", "name": "Salt deposit"},
            "fish-class": {"tech": "Peeper", "name": "Peeper"},
            "egg-class": {"tech": "PeeperEgg", "name": "Peeper egg"},
            "seed-class": {"tech": "MelonSeed",
                           "name": "Marblemelon seed"},
        }
        names = {
            "EscapePod": "Escape pod",
            "BaseFiltrationMachine": "Water filtration machine",
            "BaseWaterPark": "Alien containment",
        }
        kinds = {uid: reader.object_kind(o, labels)
                 for uid, o in objects.items()}
        _contents, stored = reader.inventory_ownership(
            objects, kinds, labels)
        items = reader.extract_inspect_items(
            objects, labels, kinds, stored, [], None)
        by_id = {item["id"]: item for item in items}
        self.assertNotIn("wild", by_id)
        self.assertEqual(by_id["fish"]["container_id"], "park-low")
        self.assertEqual(by_id["egg"]["container_id"], "park-low")
        self.assertEqual(by_id["seed"]["name"], "Marblemelon seed")
        self.assertEqual(by_id["mystery"]["name"], "Unknown item")
        containers = {
            c["id"]: c
            for c in reader.extract_containers(
                objects, labels, items, names)
        }
        self.assertEqual(containers["pod"]["tech"], "EscapePod")
        self.assertEqual(containers["pod"]["name"], "Escape pod")
        self.assertEqual(containers["pod"]["item_ids"], [])
        self.assertEqual(
            containers["filtration"]["tech"], "BaseFiltrationMachine")
        self.assertEqual(
            containers["filtration"]["name"],
            "Water filtration machine",
        )
        self.assertEqual(
            containers["park-low"]["item_ids"], ["fish", "egg"])
        self.assertEqual(containers["park-low"]["capacity"], 20)
        self.assertEqual(containers["park-high"]["capacity"], 20)
        ledger = reader.inventory_ledger(objects, kinds, labels, [])
        self.assertNotIn("fish", {row["id"] for row in ledger})

    def test_container_host_techs_from_ancestors(self):
        # Guardrail: the lifepod's serialized child locker takes
        # the EscapePod host tech from its ancestor (its imported
        # 4x8 size), while a locker the player built inside a
        # Cyclops keeps its Locker tech and size.
        objects = {o["id"]: o for o in [
            _obj("pod", components={"EscapePod": {}}),
            _obj("pod-locker", parent="pod",
                 components={"StorageContainer": {}}),
            _obj("pod-ore", parent="pod-locker", class_id="ore-class",
                 components={"Pickupable": {}}),
            _obj("cyclops", class_id="cyclops-class",
                 components={"SubRoot": {}, "CyclopsMotorMode": {}}),
            _obj("built-locker", parent="cyclops",
                 class_id="locker-class",
                 components={"StorageContainer": {},
                             "Constructable": {}}),
            _obj("built-ore", parent="built-locker",
                 class_id="ore-class",
                 components={"Pickupable": {}}),
        ]}
        labels = {
            "ore-class": {"tech": "Titanium", "name": "Titanium"},
            "cyclops-class": {"tech": "Cyclops", "name": "Cyclops"},
            "locker-class": {"tech": "Locker", "name": "Locker"},
        }
        kinds = {uid: reader.object_kind(o, labels)
                 for uid, o in objects.items()}
        _contents, stored = reader.inventory_ownership(
            objects, kinds, labels)
        items = reader.extract_inspect_items(
            objects, labels, kinds, stored, [], None)
        containers = {
            c["id"]: c
            for c in reader.extract_containers(
                objects, labels, items, {"EscapePod": "Escape pod"})
        }
        self.assertNotIn("pod", containers)
        self.assertEqual(containers["pod-locker"]["tech"], "EscapePod")
        self.assertEqual(containers["pod-locker"]["name"], "Escape pod")
        self.assertEqual(containers["pod-locker"]["owner_id"], "pod")
        self.assertEqual(containers["built-locker"]["tech"], "Locker")
        self.assertEqual(containers["built-locker"]["owner_id"],
                         "cyclops")

    def test_cyclops_root_from_subroot_and_descendants_empty_labels(self):
        # Guardrail: a Cyclops root whose class id resolves no
        # label is still the Cyclops structure (SubRoot, no Base,
        # Cyclops descendants), owner collapse reaches the root,
        # and a docked vehicle's contents stay owned by it.
        objects = {o["id"]: o for o in [
            _obj("cyclops-root",
                 components={"SubRoot": {2: [b"Nautilus"]},
                             "LiveMixin": {1: [1500.0]}}),
            _obj("cyclops-inner", parent="cyclops-root",
                 components={"CyclopsHelmHUDManager": {}}),
            _obj("cyclops-motor", parent="cyclops-root",
                 components={"CyclopsMotorMode": {}}),
            _obj("builtin-locker", parent="cyclops-inner",
                 components={"StorageContainer": {}}),
            _obj("locker-ore", parent="builtin-locker",
                 class_id="ore-class",
                 components={"Pickupable": {}}),
            _obj("docked", parent="cyclops-root",
                 components={"SeaMoth": {}, "Vehicle": {}}),
            _obj("docked-module", parent="docked",
                 class_id="module-class",
                 components={"Pickupable": {},
                             "SeamothStorageContainer": {}}),
            _obj("docked-fish", parent="docked-module",
                 class_id="fish-class",
                 components={"Pickupable": {}}),
            _obj("base-root",
                 components={"Base": {}, "SubRoot": {}}),
            _obj("base-console", parent="base-root",
                 components={"UpgradeConsole": {}}),
        ]}
        labels = {
            "ore-class": {"tech": "Titanium", "name": "Titanium"},
            "module-class": {"tech": "VehicleStorageModule",
                             "name": "Storage module"},
            "fish-class": {"tech": "Peeper", "name": "Peeper"},
        }
        structures = {
            s["id"]: s
            for s in reader.extract_structures(objects, {}, {})
        }
        self.assertEqual(
            {uid: s["kind"] for uid, s in structures.items()},
            {"cyclops-root": "Cyclops", "docked": "Seamoth"},
        )
        self.assertEqual(structures["cyclops-root"]["tech"], "Cyclops")
        self.assertEqual(structures["cyclops-root"]["name"], "Nautilus")
        self.assertEqual(structures["cyclops-root"]["health"], 1500.0)
        self.assertEqual(structures["docked"]["owner_id"], "cyclops-root")
        kinds = {uid: reader.object_kind(o, labels)
                 for uid, o in objects.items()}
        _contents, stored = reader.inventory_ownership(
            objects, kinds, labels)
        items = reader.extract_inspect_items(
            objects, labels, kinds, stored, [], None)
        by_id = {item["id"]: item for item in items}
        self.assertEqual(by_id["locker-ore"]["owner_id"], "cyclops-root")
        self.assertEqual(by_id["docked-fish"]["owner_id"], "docked")
        containers = {
            c["id"]: c
            for c in reader.extract_containers(objects, labels, items)
        }
        self.assertEqual(containers["builtin-locker"]["owner_id"],
                         "cyclops-root")
        self.assertEqual(containers["builtin-locker"]["tech"],
                         "CyclopsLocker")
        self.assertEqual(containers["docked-module"]["owner_id"],
                         "docked")

    def test_structure_health_energy_class_and_signal_custom(self):
        objects, labels, _kinds = self._world()
        structures = {s["id"]: s
                      for s in reader.extract_structures(objects, labels, {})}
        self.assertEqual(structures["cyclops"]["class_id"], "cyclops-class")
        self.assertEqual(structures["cyclops"]["health"], 900.0)
        self.assertNotIn("energy", structures["cyclops"])
        self.assertEqual(structures["moth"]["health"], 300.0)
        self.assertEqual(structures["moth"]["energy"],
                         {"energy": 150.0, "max_energy": 200.0})
        beacon = _obj("beacon", components={
            "Beacon": {2: [b"Home"]}, "Pickupable": {6: [0]},
        })
        ping = _obj("beacon-ping", parent="beacon",
                    components={"PingInstance": _ping("g1")})
        signals = reader.extract_signals(
            {"beacon": beacon, "beacon-ping": ping}, {}, set(), {},
            {"warnings": []},
        )
        self.assertEqual(signals[0]["parent_id"], "beacon")
        self.assertEqual(signals[0]["custom_name"], "Home")


class InspectIntegrationTests(unittest.TestCase):
    def test_snapshot_v4_player_containers_and_map_custom_name(self):
        with tempfile.TemporaryDirectory() as tmp:
            folder = Path(tmp)
            fixture(folder)
            locker = record(field(1, 1)) + saved_object(
                "locker", "locker-class", extra={"StorageContainer": b""}
            )
            item = record(field(1, 1)) + saved_object(
                "item", "quartz-class", parent="locker",
                extra={"Pickupable": b""},
            )
            sign = record(field(1, 1)) + saved_object(
                "sign", "sign-class",
                extra={"Sign": field(2, "Welcome"),
                       "LiveMixin": float_field(1, 50.0)},
            )
            write_cells(folder, locker + item + sign, waiter=True)
            value = reader.read_save(folder)
            self.assertEqual(value["snapshot_version"], 4)
            self.assertEqual(value["player"]["id"], "player")
            self.assertEqual(value["player"]["position"], [0.0, 0.0, 0.0])
            self.assertIn("condition", value["player"])
            containers = {c["id"]: c for c in value["containers"]}
            self.assertEqual(containers["locker"]["item_ids"], ["item"])
            inspect = {i["id"]: i for i in value["inspect_items"]}
            self.assertEqual(inspect["item"]["container_id"], "locker")
            self.assertEqual(inspect["item"]["scope"], "storage")
            marker = next(o for o in value["map_objects"] if o["id"] == "sign")
            self.assertEqual(marker["custom_name"], "Welcome")
            self.assertEqual(marker["state"]["sign_text"], "Welcome")
            self.assertEqual(marker["state"]["health"], 50.0)
            locker_marker = next(
                o for o in value["map_objects"] if o["id"] == "locker")
            self.assertNotIn("custom_name", locker_marker)
            self.assertNotIn("state", locker_marker)
