"""Extract numeric Habitat Builder rules from the selected installation's evidence.

This authored adapter ships no copied game tables. Its output is a private,
versioned import. Prefab values take precedence over class initializer defaults;
notably the shipped solar depth and charger rates differ from code defaults.
Unknown data stays null so the planner can identify incomplete calculations.
"""

from __future__ import annotations
import argparse
import ast
import hashlib
import json
import operator
import re
from pathlib import Path
from fs_utils import ensure_dir

_OPERATORS = {
    ast.Add: operator.add,
    ast.Sub: operator.sub,
    ast.Mult: operator.mul,
    ast.Div: operator.truediv,
    ast.USub: operator.neg,
    ast.UAdd: operator.pos,
}


def numeric(expression):
    """Evaluate a numeric C# constant without evaluating arbitrary evidence text."""
    expression = re.sub(r"(?<=[\d.])[fFdD]\b", "", expression.strip())

    def visit(node):
        if isinstance(node, ast.Constant) and type(node.value) in (int, float):
            return float(node.value)
        if isinstance(node, ast.BinOp) and type(node.op) in _OPERATORS:
            return _OPERATORS[type(node.op)](visit(node.left), visit(node.right))
        if isinstance(node, ast.UnaryOp) and type(node.op) in _OPERATORS:
            return _OPERATORS[type(node.op)](visit(node.operand))
        raise ValueError("Not a numeric constant expression")

    return visit(ast.parse(expression, mode="eval").body)


def constant(text, name):
    match = re.search(
        r"\b(?:const\s+)?float\s+" + re.escape(name) + r"\s*=\s*([^;]+);", text
    )
    return numeric(match[1]) if match else None


def enum_values(text, name):
    match = re.search(
        r"\benum\s+" + re.escape(name) + r"(?:\s*:\s*\w+)?\s*\{([^}]+)\}", text, re.S
    )
    result = {}
    value = -1
    for token in match[1].split(",") if match else []:
        token = token.strip()
        if not token:
            continue
        parts = token.split("=", 1)
        value = int(numeric(parts[1])) if len(parts) == 2 else value + 1
        result[value] = parts[0].strip()
    return result


def table(text, name, enum):
    match = re.search(
        r"\b" + re.escape(name) + r"\s*=\s*new\s+float\[\d+\]\s*\{([^}]+)\}", text, re.S
    )
    if not match:
        return {}
    values = [numeric(v) for v in match[1].split(",") if v.strip()]
    return {enum[i]: value for i, value in enumerate(values) if i in enum}


def depth_curve(documents):
    """Retain Unity Hermite keyframes, rejecting unsupported weighted tangents."""
    text = "\n".join(documents)
    match = re.search(r"AnimationCurve depthCurve\n(.*?)(?=\n\t[^\t]|\Z)", text, re.S)
    result = []
    if match:
        for block in re.split(r"\[\d+\]\n", match[1])[1:]:
            record = {}
            for field in ("time", "value", "inSlope", "outSlope", "weightedMode"):
                found = re.search(r"\b" + field + r" = ([-+\d.eE]+)", block)
                if found:
                    record[field] = float(found[1])
            if all(k in record for k in ("time", "value", "inSlope", "outSlope")):
                if record.get("weightedMode", 0):
                    raise ValueError("Weighted solar curve is not supported")
                result.append(record)
    return result


def extract_rules(evidence_dir, prefab_data, built_components=None, base_source=None):
    evidence_dir = Path(evidence_dir)
    prefabs = prefab_data.get("by_tech", prefab_data)
    built_components = built_components or {}

    code_cache = {}
    raw_cache = {}

    def code(name):
        if name == "Base" and base_source is not None:
            return base_source
        if name not in code_cache:
            file = evidence_dir / (name + ".cs")
            if file.is_file():
                raw = file.read_bytes()
                raw_cache[file.name] = raw
                code_cache[name] = raw.decode("utf-8-sig")
            else:
                code_cache[name] = ""
        return code_cache[name]

    def scalar(tech, component, field):
        value = prefabs.get(tech, {}).get("scalars", {}).get(component, {}).get(field)
        if isinstance(value, (int, float)) and not isinstance(value, bool):
            return value
        value = built_components.get(tech, {}).get(component, {}).get(field)
        return (
            value
            if isinstance(value, (int, float)) and not isinstance(value, bool)
            else None
        )

    # Standard dockable-vehicle battery capacity, from game data:
    # prefabs carrying EnergyMixin plus a docking component
    # (Dockable in Below Zero, VehicleUpgradeConsoleInput in
    # Subnautica) name their default battery TechType; capacity is
    # that battery prefab's Battery._capacity. Uniform across the
    # game's dockable vehicles in both games; if they ever differ,
    # no single standard exists and the planner asks the user.
    # Fallback is the PowerCell prefab capacity, the cell every
    # dockable vehicle ships with.
    tech_by_id = {}
    for tech, record in prefabs.items():
        tag = (record.get("scalars") or {}).get("TechTag") or {}
        if isinstance(tag.get("type"), int):
            tech_by_id[tag["type"]] = tech
    vehicle_capacities = set()
    for tech, record in prefabs.items():
        scalars = record.get("scalars") or {}
        if "EnergyMixin" not in scalars:
            continue
        if "Dockable" not in scalars and "VehicleUpgradeConsoleInput" not in scalars:
            continue
        battery_tech = tech_by_id.get(scalars["EnergyMixin"].get("defaultBattery"))
        capacity = scalar(battery_tech, "Battery", "_capacity") if battery_tech else None
        if capacity:
            vehicle_capacities.add(capacity)
    standard_vehicle_capacity = (
        vehicle_capacities.pop()
        if len(vehicle_capacities) == 1
        else scalar("PowerCell", "Battery", "_capacity")
        if not vehicle_capacities
        else None
    )

    base = code("Base")
    solar = code("SolarPanel")
    thermal = code("ThermalPlant")
    depth = re.search(r"\(num\s*-\s*([\d.]+)f\)\s*/\s*([\d.]+)f", base)
    multiplier = re.search(
        r"GetRechargeScalar\(\)\s*\*\s*DayNightCycle.main.deltaTime\s*\*\s*([^;]+);",
        solar,
    )
    temperatures = re.search(
        r"InverseLerp\(([-\d.]+)f,\s*([-\d.]+)f,\s*temperature\)", thermal
    )
    # Reactor fuel storage is code, not a serialized StorageContainer:
    # the bioreactor builds an ItemsContainer grid in its container
    # getter, and the nuclear reactor unlocks named Equipment slots
    # (one fuel item per slot, whatever its inventory size). Prefab
    # StorageContainer scalars are only a fallback for a game whose
    # reactor code does not carry the grid.
    bio_grid = re.search(
        r"new ItemsContainer\(\s*(\d+)\s*,\s*(\d+)\s*,", code("BaseBioReactor")
    )
    nuclear_slots = re.search(
        r"slotIDs\s*=\s*new string\[(\d+)\]", code("BaseNuclearReactor")
    )
    energy = {
        "solar": {
            "rate": numeric(multiplier[1]) if multiplier else None,
            "max_depth": scalar("SolarPanel", "SolarPanel", "maxDepth"),
            "capacity": scalar("SolarPanel", "PowerSource", "maxPower"),
            "curve": depth_curve(
                prefabs.get("SolarPanel", {}).get("documents", {}).get("SolarPanel", [])
            ),
            "source": "SolarPanel.GetDepthScalar/GetSunScalar/Update and prefab depthCurve",
        },
        "thermal": {
            "rate": constant(thermal, "maxEnergyPerSec"),
            "min_temperature": float(temperatures[1]) if temperatures else None,
            "max_temperature": float(temperatures[2]) if temperatures else None,
            "capacity": scalar("ThermalPlant", "PowerSource", "maxPower"),
            "source": "ThermalPlant.AddPower and prefab PowerSource",
        },
        "bioreactor": {
            "rate": constant(code("BaseBioReactor"), "powerPerSecond"),
            "capacity": scalar("BaseBioReactor", "PowerSource", "maxPower"),
            "storage_width": int(bio_grid[1])
            if bio_grid
            else scalar("BaseBioReactor", "StorageContainer", "width"),
            "storage_height": int(bio_grid[2])
            if bio_grid
            else scalar("BaseBioReactor", "StorageContainer", "height"),
            "source": "BaseBioReactor.Update/container; actual built module PowerSource",
        },
        "nuclear": {
            "rate": constant(code("BaseNuclearReactor"), "powerPerSecond"),
            "capacity": scalar("BaseNuclearReactor", "PowerSource", "maxPower"),
            "storage_width": None
            if nuclear_slots
            else scalar("BaseNuclearReactor", "StorageContainer", "width"),
            "storage_height": None
            if nuclear_slots
            else scalar("BaseNuclearReactor", "StorageContainer", "height"),
            "equipment_slots": int(nuclear_slots[1]) if nuclear_slots else None,
            "source": "BaseNuclearReactor.Update/equipment slots; actual built module PowerSource",
        },
        "filtration": {
            "rate": constant(code("FiltrationMachine"), "powerPerSecond"),
            "source": "FiltrationMachine.UpdateFiltering; running water or salt cycle",
        },
        "scanner": {
            "rate": constant(code("MapRoomFunctionality"), "idlePowerPerSecond"),
            "active_rate": constant(code("MapRoomFunctionality"), "powerPerSecond"),
            "source": "MapRoomFunctionality.Update: idle or active scan",
        },
        "moonpool": {
            "rate_fraction": constant(
                code("Dockable") or code("Vehicle"), "maxRechargeFraction"
            ),
            "standard_vehicle_capacity": standard_vehicle_capacity,
            "source": "Dockable.Recharge / VehicleDockingBay (one-second tick), standard dockable vehicle battery capacity; supply total vehicle battery capacity to override"
            if code("BaseControlRoom")
            else "Vehicle.UpdateEnergyRecharge (one-second tick), standard dockable vehicle battery capacity",
        },
        "spotlight": {
            "rate": constant(code("BaseSpotLight"), "powerPerSecond"),
            "source": "BaseSpotLight.UpdatePower; constructed and powered",
        },
        "floodlight": {
            "rate": constant(code("TechLight"), "powerPerSecond"),
            "source": "TechLight.UpdatePower; constructed and connected to a valid base relay",
        },
        "crafting": {
            "energy_per_action": None,
            "source": "GhostCrafter.Craft; charged per crafting action, not per second",
        },
        "chargers": {},
        "room_power_control": bool(code("BaseControlRoom") and "SetPowered(" in base),
        "recharge_platform": {
            "rate_fraction": None,
            "standard_vehicle_capacity": standard_vehicle_capacity,
            "source": "BaseRechargePlatform.Update; one-second tick, standard dockable vehicle battery capacity",
        },
    }
    platform = re.search(r"capacity \* ([\d.]+)f", code("BaseRechargePlatform"))
    if platform:
        energy["recharge_platform"]["rate_fraction"] = float(platform[1])
    # This platform targets a Vehicle with an EnergyMixin; the
    # standard capacity above is the dockable vehicles' own
    # default battery, and the planner can override it.

    craft_energy = re.search(
        r"CrafterLogic\.ConsumeEnergy\(powerRelay,\s*([\d.]+)f\)", code("GhostCrafter")
    )
    if craft_energy:
        energy["crafting"]["energy_per_action"] = float(craft_energy[1])
    for tech, cell in [
        ("BatteryCharger", "Battery"),
        ("PowerCellCharger", "PowerCell"),
    ]:
        documents = prefabs.get(tech, {}).get("documents", {}).get(tech, [])
        slots = re.search(
            r"List`1 slotDefinitions\n\s*Array Array\n\s*int size = (\d+)",
            "\n".join(documents),
        )
        energy["chargers"][tech] = {
            "rate_fraction": scalar(tech, tech, "chargeSpeed"),
            "slots": int(slots[1]) if slots else None,
            "standard_cell_capacity": scalar(cell, "Battery", "_capacity"),
            "source": "Charger.Update; prefab chargeSpeed/slotDefinitions; standard cell prefab capacity",
        }
    rules = {
        "schema_version": 1,
        "integrity": {
            "initial_strength": constant(code("BaseHullStrength"), "InitialStrength"),
            "depth_start_m": float(depth[1]) if depth else None,
            "depth_scale_m": float(depth[2]) if depth else None,
            "cell": table(base, "CellHullStrength", enum_values(base, "CellType")),
            "face": table(base, "FaceHullStrength", enum_values(base, "FaceType")),
            "source": "BaseHullStrength.OnPostRebuildGeometry; Base.GetHullStrength/ApplyDepthScaling",
        },
        "energy": energy,
        "evidence_sha256": {
            p.name: hashlib.sha256(
                raw_cache[p.name] if p.name in raw_cache else p.read_bytes()
            ).hexdigest()
            for p in sorted(evidence_dir.glob("*.cs"))
        },
    }
    validate_rules(rules)
    return rules


def validate_rules(rules):
    """Refuse empty placement/power rules instead of shipping them.

    Individual unknown values stay null (see module docstring), but the
    hull-strength tables and the energy section are the core of the
    planner totals: if they could not be read from the game evidence,
    every total would silently be wrong, so extraction must fail.
    """
    integrity = rules.get("integrity") if isinstance(rules, dict) else None
    energy = rules.get("energy") if isinstance(rules, dict) else None
    if (
        not isinstance(rules, dict)
        or rules.get("schema_version") != 1
        or not isinstance(integrity, dict)
        or not integrity.get("cell")
        or not integrity.get("face")
        or not isinstance(energy, dict)
        or not energy
    ):
        raise ValueError(
            "Base planner rules are empty or incomplete; refusing to "
            "publish a catalog without placement/power rules"
        )
    return rules


def partition_door_offsets(base):
    """Read optional door offsets from the selected Base.GetPartition body."""
    start = base.find("private static Partition GetPartition(")
    if start < 0:
        return {}
    text = base[start : base.find("private bool ExteriorToInteriorPiece", start)]
    switch = text.find("switch (num)")
    if switch < 0:
        return {}
    offsets = {}
    for kind, section in re.findall(
        r"^\t\tcase ([0-3]):\n(.*?)(?=^\t\tcase |^\t\t})", text[switch:], re.M | re.S
    ):
        rows = {}
        for mask, block in re.findall(
            r"^\t\t\tcase (3|12):\n(.*?)(?=^\t\t\tcase |^\t\t\t})", section, re.M | re.S
        ):
            vector = re.search(r"vector = new Vector3\(([^)]+)\)", block)
            rows[mask] = (
                [numeric(v) for v in vector[1].split(",")]
                if vector
                else [0.0, 0.0, 0.0]
            )
        offsets[["Central", "Side", "SideShort", "Corner"][int(kind)]] = rows
    return offsets


def apply_rules(
    pieces, base_source, prefab_by_tech, evidence, args=None, built_components=None
):
    """Attach imported contributions to catalog records and return shared rules.

    `pieces` is mutated in place. The importer owns paths/tool execution; this
    adapter only evaluates previously extracted text and serialized fields.
    `args` is accepted for the importer's uniform extractor interface.
    """
    rules = extract_rules(evidence, prefab_by_tech, built_components, base_source)
    face_names = enum_values(base_source, "FaceType")
    cell_names = enum_values(base_source, "CellType")
    partition_offsets = partition_door_offsets(base_source)
    energy_kinds = {
        "SolarPanel": "solar",
        "ThermalPlant": "thermal",
        "BaseBioReactor": "bioreactor",
        "BaseNuclearReactor": "nuclear",
        "BaseFiltrationMachine": "filtration",
        "FiltrationMachine": "filtration",
        "BaseMoonpool": "moonpool",
        "BaseMoonpoolRotated": "moonpool",
        "BaseMapRoom": "scanner",
        "BaseRechargePlatform": "recharge_platform",
        "BatteryCharger": "battery_charger",
        "PowerCellCharger": "power_cell_charger",
        "Spotlight": "spotlight",
        "Techlight": "floodlight",
        "Fabricator": "crafting",
        "Workbench": "crafting",
    }
    source_code_cache = {}
    for piece in pieces:
        cell = piece.get("cell_type")
        if isinstance(cell, int):
            cell = cell_names.get(cell, "")
        # Construction ghosts do not consistently expose faceType (notably
        # bulkheads and partitions); resolve their actual authored TechTypes to
        # the Base face enum before reading the numeric hull table.
        tech = piece.get("tech", piece.get("id", ""))
        face = piece.get("face_type") or {
            "BaseBulkhead": "BulkheadClosed",
            "BasePartition": "Partition",
            "BasePartitionDoor": "PartitionDoor",
            "BaseWaterPark": "WaterPark",
        }.get(tech, "")
        if isinstance(face, int):
            face = face_names.get(face, "")
        if tech in ("BasePartition", "BasePartitionDoor"):
            piece["partition_door_offsets"] = partition_offsets
            piece["kind"] = "module"
            piece["occupancy"] = (
                "partition_door" if tech == "BasePartitionDoor" else "partition"
            )
            piece["allowed_on"] = ["LargeRoom", "LargeRoomRotated"]
        if cell:
            piece["cell_type"] = cell
        if face:
            piece["face_type"] = face
        value = (
            rules["integrity"]["cell"].get(cell)
            if cell
            else rules["integrity"]["face"].get(face)
        )
        if value is not None:
            # Base.GetHullStrength: glass subtracts the cell value's
            # magnitude (num -= Abs(num)), doubling a negative cell
            # and cancelling a positive one.
            piece["integrity"] = (
                value - abs(value) if piece.get("glass") and cell else value
            )
            piece["integrity_known"] = True
        else:
            piece["integrity"] = 0
            piece["integrity_known"] = not bool(cell or face)
        tech = piece.get("tech", piece.get("id", ""))
        kind = energy_kinds.get(tech)
        if kind:
            values = (
                rules["energy"]["chargers"][tech]
                if tech in ("BatteryCharger", "PowerCellCharger")
                else rules["energy"][kind]
            )
            source_type = {
                "filtration": "FiltrationMachine",
                "scanner": "MapRoomFunctionality",
                "spotlight": "BaseSpotLight",
                "floodlight": "TechLight",
                "battery_charger": "Charger",
                "power_cell_charger": "Charger",
                "crafting": "GhostCrafter",
            }.get(kind)
            source_file = (
                Path(evidence) / (source_type + ".cs") if source_type else None
            )
            if source_type not in source_code_cache:
                source_code_cache[source_type] = (
                    source_file.read_text(encoding="utf-8-sig")
                    if source_file and source_file.is_file()
                    else ""
                )
            source_code = source_code_cache[source_type]
            piece["power"] = dict(
                values,
                kind=kind,
                room_power_controlled=bool(
                    rules["energy"]["room_power_control"]
                    and (
                        "powerConsumer.IsPowered()" in source_code
                        or "baseComp.IsPowered(" in source_code
                    )
                ),
            )
        else:
            piece["power"] = {}
    return rules


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--evidence", type=Path, required=True)
    parser.add_argument("--prefabs", type=Path, required=True)
    parser.add_argument("--built-components", type=Path)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    rules = extract_rules(
        args.evidence,
        json.loads(args.prefabs.read_text(encoding="utf-8-sig")),
        json.loads(args.built_components.read_text(encoding="utf-8-sig"))
        if args.built_components
        else None,
    )
    ensure_dir(args.output.parent, parents=True, exist_ok=True)
    args.output.write_text(
        json.dumps(rules, indent=2, allow_nan=False) + "\n", encoding="utf-8"
    )


if __name__ == "__main__":
    main()
