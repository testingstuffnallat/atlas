"""Synthetic user-authored layouts; never distribute a real player's save."""

import unittest
import save_base_plans
from save_base_plans import extract_base_plans, _sb_bytes_ordered, _sb_ordered, _sb_wall_slot


def var(value):
    if value < 0:
        value &= (1 << 64) - 1
    result = bytearray()
    while value > 127:
        result.append((value & 127) | 128)
        value >>= 7
    return bytes(result + bytes([value]))


def field(key, value):
    return (
        var(key * 8 + 2) + var(len(value)) + value
        if isinstance(value, bytes)
        else var(key * 8) + var(value)
    )


def fixture(shape=(3, 1, 3), kind=1, offset=(0, 0, 0)):
    n = shape[0] * shape[1] * shape[2]
    cells = [3] * n
    cells[0] = kind
    links = bytes(
        (((i % shape[0]) & 7) << 5)
        | ((((i // shape[0]) % shape[1]) & 3) << 3)
        | ((i // (shape[0] * shape[1])) & 7)
        for i in range(n)
    )
    payload = {
        1: [
            b"".join(field(i + 1, v) for i, v in enumerate(shape))
            + field(4, shape[0] * shape[1])
        ],
        2: [bytes([1] * (n * 6))],
        3: [bytes(cells)],
        4: [links],
        5: [b"".join(field(i + 1, v) for i, v in enumerate(offset))],
        7: [bytes(n)],
    }
    obj = dict(
        id="base",
        parent="",
        class_id="base-class",
        components={"Base": payload},
        local={
            "position": [100.0, -42.0, 300.0],
            "rotation": [0.0, 0.0, 0.0, 1.0],
            "scale": [1.0, 1.0, 1.0],
        },
    )
    return obj


def set_face(obj, shape, cell, direction, face):
    i = cell[0] + cell[1] * shape[0] + cell[2] * shape[0] * shape[1]
    data = bytearray(obj["components"]["Base"][2][0])
    data[i * 6 + direction] = face
    obj["components"]["Base"][2] = [bytes(data)]


class SavedBasePlansTests(unittest.TestCase):
    def test_partition_faces_decode_to_planner_slots(self):
        obj = fixture(shape=(6, 1, 3), kind=17)
        set_face(obj, (6, 1, 3), (2, 0, 1), 0, 16)
        set_face(obj, (6, 1, 3), (2, 0, 1), 1, 16)
        set_face(obj, (6, 1, 3), (2, 0, 1), 2, 17)
        result = extract_base_plans([obj], {})[0]
        attachments = {
            (a["tech"], a["wall_slot"]) for a in result["plan"]["attachments"]
        }
        cell = 2 * 3 + 1
        self.assertIn(("BasePartition", cell * 4 + 0), attachments)
        self.assertIn(("BasePartition", cell * 4 + 1), attachments)
        self.assertIn(("BasePartitionDoor", cell * 4 + 2), attachments)
        self.assertEqual(result["unsupported_count"], 0)

    def test_below_zero_cell_types_reconstruct(self):
        # RechargePlatform, ControlRoom (both rotations) and
        # WallFoundationN/W/S/E were previously dropped as
        # unsupported, taking their faces with them.
        expected = {
            10: ("BaseRechargePlatform", 0),
            11: ("BaseControlRoom", 0),
            12: ("BaseControlRoom", 1),
            13: ("BaseWallFoundation", 0),
            14: ("BaseWallFoundation", 3),
            15: ("BaseWallFoundation", 2),
            16: ("BaseWallFoundation", 1),
        }
        for kind, (tech, yaw) in expected.items():
            result = extract_base_plans([fixture(kind=kind)], {})[0]
            placements = result["plan"]["placements"]
            self.assertEqual(len(placements), 1, kind)
            self.assertEqual(placements[0]["tech"], tech, kind)
            self.assertEqual(placements[0]["yaw"], yaw, kind)
            self.assertEqual(result["unsupported_count"], 0, kind)

    def test_control_room_faces_decode_to_wall_slots(self):
        # West face of the west cell and East face of the east cell,
        # mirroring the scanner room slots.
        obj = fixture(kind=11)
        set_face(obj, (3, 1, 3), (0, 0, 1), 3, 2)
        set_face(obj, (3, 1, 3), (2, 0, 1), 2, 2)
        result = extract_base_plans([obj], {})[0]
        attachments = {
            (a["tech"], a["wall_slot"]) for a in result["plan"]["attachments"]
        }
        self.assertIn(("BaseWindow", 0), attachments)
        self.assertIn(("BaseWindow", 1), attachments)
        self.assertEqual(result["unsupported_count"], 0)

    def test_corridor_side_top_bottom_wall_slots(self):
        # Directions: North 0, South 1, East 2, West 3, Above 4, Below 5.
        self.assertEqual(_sb_wall_slot("BaseCorridorI", (0, 0, 0), 2), 2)
        self.assertEqual(_sb_wall_slot("BaseCorridorI", (0, 0, 0), 4), 4)
        self.assertEqual(_sb_wall_slot("BaseCorridorI", (0, 0, 0), 5), 5)
        self.assertEqual(_sb_wall_slot("BaseCorridorT", (0, 0, 0), 1), 3)
        self.assertEqual(_sb_wall_slot("BaseCorridorX", (0, 0, 0), 4), 4)
        self.assertIsNone(_sb_wall_slot("BaseCorridorL", (0, 0, 0), 3))
        self.assertEqual(_sb_wall_slot("BaseCorridorGlassI", (0, 0, 0), 5), 2)
        self.assertIsNone(_sb_wall_slot("BaseCorridorGlassI", (0, 0, 0), 2))

    def test_ordered_arrays_preserve_empty_and_repeated_values(self):
        self.assertEqual(
            _sb_ordered([b"\x01\x01\x00", 1], 4),
            ([1, 1, 0, 1], 4, frozenset(), False),
        )
        with self.assertRaises(ValueError):
            _sb_ordered([b"\x80"], 4)

    def test_ordered_arrays_count_huge_trailing_capacity_without_expanding_it(self):
        values, total, flags, trailing = _sb_ordered([bytes(2_000_000)], 3)
        self.assertEqual(values, [0, 0, 0])
        self.assertEqual(total, 2_000_000)
        self.assertEqual(flags, frozenset())
        self.assertTrue(trailing)

    def test_multibyte_benign_trailing_entries_are_empty_at_any_size(self):
        # Zero, one and nine in padded multi-byte encodings are still empty,
        # including past the old million-entry classification threshold.
        small = _sb_ordered(
            [b"\x01\x80\x00\x81\x80\x00\x89\x00"], 1, benign=(0, 1, 9)
        )
        self.assertEqual(small, ([1], 4, frozenset(), True))
        huge = _sb_ordered([b"\x01" + b"\x80\x00" * 1_100_000], 1)
        self.assertEqual(huge, ([1], 1_100_001, frozenset(), True))
        active = _sb_ordered([b"\x01\x80\x00\x82\x00"], 1, benign=(0, 1, 9))
        self.assertEqual(active[2], frozenset({"active"}))

    def test_malformed_trailing_data_is_flagged_not_rejected_at_any_size(self):
        for remainder in (b"\x80", b"\x80" * 2_000_000, b"\x80" * 10 + b"\x00"):
            values, total, flags, trailing = _sb_ordered([b"\x01" + remainder], 1)
            self.assertEqual(values, [1])
            self.assertEqual(flags, frozenset({"malformed"}))
            self.assertTrue(trailing)
        # An incomplete trailing entry adds no complete entry to the total.
        self.assertEqual(_sb_ordered([b"\x01\x80"], 1)[1], 1)

    def test_trailing_scan_budget_reports_could_not_tell(self):
        original = save_base_plans._SB_TRAILING_SCAN_BUDGET
        save_base_plans._SB_TRAILING_SCAN_BUDGET = 4
        try:
            self.assertEqual(
                _sb_ordered([b"\x01" + bytes(100)], 1)[2], frozenset({"capped"})
            )
            self.assertEqual(
                _sb_ordered([b"\x01\x02" + bytes(100)], 1)[2],
                frozenset({"active"}),
            )
            self.assertEqual(
                _sb_ordered([b"\x01" + bytes(100) + b"\x02"], 1)[2],
                frozenset({"capped"}),
            )
            self.assertEqual(
                _sb_ordered([1] + [0] * 100, 1)[2], frozenset({"capped"})
            )
            self.assertEqual(_sb_ordered([1, 0, 0], 1)[2], frozenset())
            self.assertEqual(_sb_ordered([1, 2], 1)[2], frozenset({"active"}))
        finally:
            save_base_plans._SB_TRAILING_SCAN_BUDGET = original

    def test_room_subcells_are_not_duplicated_and_fixed_fittings_are_restored(self):
        obj = fixture(offset=(-2, 0, 3))
        set_face(obj, (3, 1, 3), (1, 0, 0), 1, 3)
        set_face(obj, (3, 1, 3), (2, 0, 0), 1, 2)
        set_face(obj, (3, 1, 3), (1, 0, 1), 5, 13)
        set_face(obj, (3, 1, 3), (0, 0, 0), 4, 18)
        result = extract_base_plans({"base": obj}, {})[0]
        plan = result["plan"]
        self.assertEqual(len(plan["placements"]), 1)
        self.assertEqual(plan["placements"][0]["position"], [-10.0, 0.0, 15.0])
        self.assertEqual(plan["depth"], 42.0)
        fittings = {a["tech"]: a["wall_slot"] for a in plan["attachments"]}
        self.assertEqual(
            fittings,
            {"BaseHatch": 2, "BaseWindow": 1, "BaseWaterPark": 0, "BaseGlassDome": 0},
        )
        self.assertEqual(result["unsupported_count"], 0)

    def test_each_corridor_shape_and_glass_uses_saved_link_orientation(self):
        links = [3, 12, 5, 6, 10, 9, 13, 7, 14, 11, 15]
        n = len(links)
        obj = fixture((n, 1, 1), 4)
        p = obj["components"]["Base"]
        p[3] = [bytes([4] * n)]
        p[4] = [bytes(links)]
        p[7] = [bytes([1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0])]
        placements = extract_base_plans([obj], {})[0]["plan"]["placements"]
        self.assertEqual(len(placements), 11)
        self.assertEqual(
            [(p["tech"], p["yaw"]) for p in placements[:3]],
            [
                ("BaseCorridorGlassI", 0),
                ("BaseCorridorGlassI", 1),
                ("BaseCorridorL", 0),
            ],
        )
        self.assertEqual(
            [p["yaw"] for p in placements], [0, 1, 0, 1, 2, 3, 0, 1, 2, 3, 0]
        )

    def test_large_room_containment_spans_two_saved_centre_cells(self):
        # The save marks both centre cells of each tank, on both the
        # floor and ceiling faces. Two tanks fill all four centre cells;
        # importing one attachment per marked cell would stack four
        # overlapping tanks offset by one cell each.
        obj = fixture((6, 1, 3), 17)
        for x in range(1, 5):
            for direction in (4, 5):
                set_face(obj, (6, 1, 3), (x, 0, 1), direction, 13)
        result = extract_base_plans([obj], {})[0]
        tanks = [
            a for a in result["plan"]["attachments"] if a["tech"] == "BaseWaterPark"
        ]
        self.assertEqual([a["wall_slot"] for a in tanks], [0, 2])
        self.assertEqual(result["unsupported_count"], 0)

        # A single tank may also start in the second centre cell.
        obj = fixture((6, 1, 3), 17)
        for x in (2, 3):
            set_face(obj, (6, 1, 3), (x, 0, 1), 4, 13)
        result = extract_base_plans([obj], {})[0]
        tanks = [
            a for a in result["plan"]["attachments"] if a["tech"] == "BaseWaterPark"
        ]
        self.assertEqual([a["wall_slot"] for a in tanks], [1])
        self.assertEqual(result["unsupported_count"], 0)

    def test_rotated_large_room_matches_game_centered_negative_rotation(self):
        obj = fixture((3, 1, 6), 18)
        set_face(obj, (3, 1, 6), (0, 0, 1), 3, 2)
        result = extract_base_plans([obj], {})[0]
        piece = result["plan"]["placements"][0]
        self.assertEqual(
            (piece["tech"], piece["position"], piece["yaw"]),
            ("BaseLargeRoom", [10.0, 0.0, 0.0], 3),
        )
        self.assertEqual(result["plan"]["attachments"][0]["wall_slot"], 6)

    def test_rotated_moonpool_and_scanner_use_their_different_rotation_signs(self):
        moon = fixture((3, 1, 4), 19)
        set_face(moon, (3, 1, 4), (1, 0, 3), 0, 10)
        result = extract_base_plans([moon], {})[0]
        self.assertEqual(result["plan"]["placements"][0]["yaw"], 3)
        self.assertEqual(result["plan"]["attachments"][0]["wall_slot"], 4)
        scanner = fixture((3, 1, 3), 9)
        set_face(scanner, (3, 1, 3), (1, 0, 0), 1, 3)
        result = extract_base_plans([scanner], {})[0]
        self.assertEqual(result["plan"]["placements"][0]["position"], [0.0, 0.0, 10.0])
        self.assertEqual(result["plan"]["placements"][0]["yaw"], 1)
        self.assertEqual(result["plan"]["attachments"][0]["wall_slot"], 1)

    def test_unsupported_partitions_and_free_furniture_are_explicit(self):
        obj = fixture()
        set_face(obj, (3, 1, 3), (1, 0, 1), 2, 16)
        chair = dict(
            id="chair",
            parent="base",
            class_id="chair",
            components={"Constructable": {}},
            local=None,
        )
        result = extract_base_plans([obj, chair], {"chair": {"tech": "Chair"}})[0]
        self.assertEqual(result["unsupported_count"], 2)
        self.assertEqual(len(result["warnings"]), 2)
        self.assertEqual(result["plan"]["attachments"], [])

    def test_trailing_grid_capacity_does_not_reject_the_declared_base(self):
        obj = fixture()
        payload = obj["components"]["Base"]
        payload[2] = [payload[2][0] + bytes([1] * 12)]
        payload[3] = [payload[3][0] + bytes(2)]
        payload[4] = [payload[4][0] + bytes(2)]
        payload[6] = [bytes([64] * 9 + [0, 0])]
        payload[7] = [payload[7][0] + bytes(2)]
        result = extract_base_plans([obj], {})[0]
        self.assertEqual(len(result["plan"]["placements"]), 1)
        self.assertEqual(result["unsupported_count"], 0)
        # Empty trailing capacity is normal game serialization
        # (arrays only grow), so it must not warn.
        self.assertFalse(
            any("trailing" in warning for warning in result["warnings"])
        )

    def test_active_trailing_entries_are_reported_not_silently_imported(self):
        obj = fixture()
        payload = obj["components"]["Base"]
        payload[3] = [payload[3][0] + b"\x01"]
        result = extract_base_plans([obj], {})[0]
        self.assertEqual(len(result["plan"]["placements"]), 1)
        self.assertEqual(result["unsupported_count"], 1)
        self.assertTrue(
            any(
                "Some ignored entries were not empty" in warning
                for warning in result["warnings"]
            )
        )

    def test_malformed_trailing_entries_keep_the_declared_base(self):
        obj = fixture()
        payload = obj["components"]["Base"]
        payload[3] = [payload[3][0] + b"\x80"]
        result = extract_base_plans([obj], {})[0]
        self.assertEqual(len(result["plan"]["placements"]), 1)
        self.assertEqual(result["unsupported_count"], 1)
        self.assertTrue(
            any(
                "cell array contained extra data" in warning
                and "could not tell whether the ignored entries were empty"
                in warning
                and "incomplete or invalid" in warning
                for warning in result["warnings"]
            )
        )

    def test_capped_trailing_entries_say_atlas_could_not_tell(self):
        obj = fixture()
        payload = obj["components"]["Base"]
        payload[3] = [payload[3][0] + bytes(100)]
        original = save_base_plans._SB_TRAILING_SCAN_BUDGET
        save_base_plans._SB_TRAILING_SCAN_BUDGET = 4
        try:
            result = extract_base_plans([obj], {})[0]
        finally:
            save_base_plans._SB_TRAILING_SCAN_BUDGET = original
        self.assertEqual(len(result["plan"]["placements"]), 1)
        self.assertEqual(result["unsupported_count"], 1)
        self.assertTrue(
            any(
                "could not tell whether the ignored entries were empty" in warning
                and "too much of it to check" in warning
                for warning in result["warnings"]
            )
        )

    def test_repeated_link_and_mask_chunks_count_in_order(self):
        self.assertEqual(
            _sb_bytes_ordered([b"\x01\x02", b"\x03\x00\x00"], 3, "link"),
            (b"\x01\x02\x03", 5, frozenset(), True),
        )
        self.assertEqual(
            _sb_bytes_ordered([b"\x01", b"\x02"], 1, "mask")[2],
            frozenset({"active"}),
        )
        with self.assertRaisesRegex(ValueError, "link array is not"):
            _sb_bytes_ordered([9], 9, "link")

        obj = fixture()
        payload = obj["components"]["Base"]
        payload[4] = [payload[4][0][:4], payload[4][0][4:]]
        payload[6] = [bytes([64] * 4), bytes([64] * 5), b"\x00"]
        result = extract_base_plans([obj], {})[0]
        self.assertEqual(len(result["plan"]["placements"]), 1)
        self.assertEqual(result["unsupported_count"], 0)
        self.assertFalse(
            any("trailing" in w for w in result["warnings"])
        )

    def test_repeated_trailing_link_chunk_is_reported_not_used(self):
        obj = fixture()
        payload = obj["components"]["Base"]
        payload[4] = [payload[4][0], b"\x01"]
        result = extract_base_plans([obj], {})[0]
        self.assertEqual(len(result["plan"]["placements"]), 1)
        self.assertEqual(result["unsupported_count"], 1)
        self.assertTrue(
            any(
                "link array contained 10 entries" in warning
                and "Some ignored entries were not empty" in warning
                for warning in result["warnings"]
            )
        )

    def test_link_and_mask_in_the_wrong_format_are_rejected_by_name(self):
        for key, label in ((4, "link"), (6, "mask")):
            obj = fixture()
            obj["components"]["Base"][key] = [9]
            result = extract_base_plans([obj], {})[0]
            self.assertIsNone(result["plan"])
            self.assertIn(
                f"{label} array is not in the expected byte format",
                result["warnings"][0],
            )

    def test_rejects_incomplete_and_oversized_grid_with_exact_counts(self):
        obj = fixture()
        obj["components"]["Base"][3] = [b"\x01"]
        result = extract_base_plans([obj], {})[0]
        self.assertIsNone(result["plan"])
        self.assertIsNone(result["world_origin"])
        self.assertIn("cell array has 1 entries", result["warnings"][0])
        self.assertIn("your save was not changed", result["warnings"][0])

        obj = fixture()
        obj["components"]["Base"][1] = [
            field(1, 1000) + field(2, 1000) + field(3, 1000) + field(4, 1000000)
        ]
        result = extract_base_plans([obj], {})[0]
        self.assertIsNone(result["plan"])
        self.assertIn("1,000,000,000 cells", result["warnings"][0])
        self.assertIn("500,000-cell safety limit", result["warnings"][0])

    def test_no_player_base_is_valid_empty_result(self):
        self.assertEqual(
            extract_base_plans([{"id": "player", "components": {"Player": {}}}], {}), []
        )


if __name__ == "__main__":
    unittest.main()


class FreePlacementTests(unittest.TestCase):
    def test_free_placement_relative_to_rotated_base_and_dedupe(self):
        import math

        obj = fixture(offset=(-2, 0, 3))
        yaw90 = [0.0, math.sqrt(0.5), 0.0, math.sqrt(0.5)]
        obj["local"]["rotation"] = yaw90
        chair = dict(
            id="chair", parent="base", class_id="chair-class",
            components={"Constructable": {}},
            local={"position": [1.0, 0.5, 2.0], "rotation": yaw90,
                   "scale": [1.0, 1.0, 1.0]},
        )
        duplicate = dict(chair, id="chair-copy")
        unknown = dict(
            id="mystery", parent="base", class_id="mystery-class",
            components={"Constructable": {}},
            local={"position": [0.0, 0.0, 0.0], "rotation": [0, 0, 0, 1],
                   "scale": [1, 1, 1]},
        )
        result = extract_base_plans(
            [obj, chair, duplicate, unknown],
            {"chair-class": {"tech": "Chair"}},
        )[0]
        free = result["plan"]["free_placements"]
        self.assertEqual(len(free), 1)
        self.assertEqual(free[0]["tech"], "Chair")
        self.assertEqual(free[0]["position"], [1.0, 0.5, 2.0])
        self.assertAlmostEqual(free[0]["rotation"][1], math.sqrt(0.5))
        self.assertNotIn("source_id", free[0])
        self.assertAlmostEqual(result["world_rotation"][1], math.sqrt(0.5))
        self.assertEqual(result["world_scale"], [1.0, 1.0, 1.0])
        self.assertEqual(result["unsupported_count"], 1)
        self.assertTrue(any("could not be identified" in w for w in result["warnings"]))
        self.assertFalse(any("not reconstructed" in w for w in result["warnings"]))
