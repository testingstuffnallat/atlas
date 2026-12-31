#!/usr/bin/env python3
"""Build food and replenishment tables from imported prefab defaults and game code.

The output is private game-derived data. Missing components/rules stay unknown;
absence of a regrowth component never proves that a resource is globally finite.
"""

import argparse
import json
import math
import re
from collections import defaultdict
from pathlib import Path
from breakable_resource import (
    breakable_signature,
    breakable_yield_ids,
    parse_breakable_resource,
)
from fs_utils import ensure_dir


def read_json(path, default):
    return (
        json.loads(path.read_text(encoding="utf-8-sig")) if path.is_file() else default
    )


def number(value):
    """Booleans are not numeric statistics; reject non-finite imported values."""
    return (
        float(value)
        if isinstance(value, (float, int))
        and not isinstance(value, bool)
        and math.isfinite(value)
        else None
    )


def boolean(value):
    return value if isinstance(value, bool) else None


def as_dict(value):
    return value if isinstance(value, dict) else {}


def containment_capacity_from_code(text):
    """(normal, large) capacity from an anchored declaration, else unknown.

    Only a capacity-named assignment/property or a large/small
    ternary returned/assigned as capacity counts; unrelated ternaries
    (account counts, creature counts) never qualify. Polarity comes
    from the condition, the match must be unique, and
    ``0 < normal <= large`` must hold.
    """
    candidates = set()
    for statement in re.split(r"[;{}]", text):
        ternary = re.search(r"(.+?)\?\s*(\d+)\s*:\s*(\d+)\s*$", statement.strip(), re.S)
        if not ternary:
            continue
        condition, first, second = ternary[1], int(ternary[2]), int(ternary[3])
        anchored = re.search(
            r"\b(?:maxCreatures?|creatureCapacity|containmentCapacity|capacity|GetMaxCreatureCount|MaxCreatureCount)\b",
            statement,
        )
        large_condition = re.search(r"\b(?:isLarge|large|isBig|big)\b", condition)
        small_condition = re.search(r"\b(?:isSmall|small)\b", condition)
        negated = bool(re.search(r"!\s*\(?\s*(?:isLarge|large|isBig|big)\b", condition)) or bool(
            re.search(r"\b(?:isLarge|large)\s*==\s*false\b", condition)
        )
        if not anchored and not (large_condition or small_condition):
            continue
        if large_condition and not negated:
            large, normal = first, second
        elif small_condition or negated:
            normal, large = first, second
        else:
            continue
        if 0 < normal <= large:
            candidates.add((normal, large))
    if len(candidates) == 1:
        return next(iter(candidates))
    if candidates:
        return None, None
    constants = {
        int(value)
        for value in re.findall(
            r"\b(?:maxCreatures?|creatureCapacity|containmentCapacity|capacity)\s*(?:=>|=)\s*(\d+)\b",
            text,
        )
        if int(value) > 0
    }
    if len(constants) == 1:
        return next(iter(constants)), None
    return None, None


def code_text(folder, name):
    path = folder / (name + ".cs")
    return path.read_text(encoding="utf-8-sig") if path.is_file() else ""


def survival_rules(folder):
    text = code_text(folder, "Survival")
    result = {
        "food_per_second": None,
        "water_per_second": None,
        "decay_floor": None,
        "food_cap": None,
        "water_cap": None,
    }
    # Survival clamps food/water to [0, cap] on every change;
    # the cap is the unique upper clamp bound for that stat.
    for stat in ("food", "water"):
        caps = {
            float(cap)
            for cap in re.findall(
                r"Mathf\.Clamp\(\s*" + stat + r"\b[^,]*,\s*0f?,\s*([\d.]+)f?\s*\)",
                text,
            )
        }
        if len(caps) == 1:
            result[stat + "_cap"] = next(iter(caps))
    # Associate each temporary with the actual food/water subtraction. This
    # intentionally does not depend on the decompiler's temporary-variable names.
    formulas = list(
        re.finditer(
            r"float\s+(\w+)\s*=\s*timePassed\s*/\s*([\d.]+)f?\s*\*\s*([\d.]+)f?\s*;",
            text,
        )
    )
    for index, match in enumerate(formulas):
        variable, divisor, multiplier = match.groups()
        if float(divisor) <= 0:
            continue
        # A decompiler can reuse the same temporary name in separate methods.
        # Associate its subtraction only until the next independent rate formula.
        body = text[
            match.end() : formulas[index + 1].start()
            if index + 1 < len(formulas)
            else len(text)
        ]
        for stat in ("food", "water"):
            if re.search(
                r"\b"
                + stat
                + r"\s*=\s*Mathf\.Clamp\(\s*"
                + stat
                + r"\s*-\s*"
                + re.escape(variable)
                + r"\b",
                body,
            ):
                result[stat + "_per_second"] = float(multiplier) / float(divisor)
    floors = re.findall(
        r"Mathf\.Max\((?:foodValue|waterValue)\s*-.*?,\s*(-?[\d.]+)f?\s*\)",
        code_text(folder, "Eatable"),
    )
    if floors and len(set(floors)) == 1:
        result["decay_floor"] = float(floors[0])
    return result


_FOOD_FIELDS = (
    "tech", "name", "food", "water", "stomach_volume", "charges",
    "max_charges", "health_value", "cold_meter_value", "remove_on_use",
    "decay_rate", "decomposes", "plant_tech", "map_tech",
)
_GARDEN_FIELDS = (
    "tech", "name", "growth_seconds", "plant_tech", "map_tech", "land",
    "water_crop", "seedling", "seed_size", "height_factor",
    "fruit_interval", "harvest_count", "fruit_capacity", "growth_variants",
)
FIELD_GUIDE_PARTS = ("food-rules", "garden-rules", "renewable-rules")


def split_document(result, only):
    """Partition the field guide into its format-v2 section shape."""
    foods = result.get("foods", [])
    resources = result.get("resources", [])
    coverage = result.get("coverage", {})
    if only == "food-rules":
        return {
            "schema_version": result.get("schema_version", 1),
            "foods": [
                {f: food[f] for f in _FOOD_FIELDS if food.get(f) is not None}
                for food in foods
            ],
            **(
                {"survival": result["survival"]}
                if isinstance(result.get("survival"), dict)
                else {}
            ),
            "coverage": coverage,
        }
    if only == "garden-rules":
        return {
            "schema_version": result.get("schema_version", 1),
            "foods": [
                {f: food[f] for f in _GARDEN_FIELDS if food.get(f) is not None}
                for food in foods
            ],
            "resources": [
                r
                for r in resources
                if r.get("category") in ("grow", "regrow", "harvest")
            ],
            "coverage": coverage,
        }
    if only == "renewable-rules":
        return {
            "schema_version": result.get("schema_version", 1),
            "resources": resources,
            "coverage": coverage,
        }
    return result


def extract(context, code, output, tech_data=None, only=None):
    if only not in (None, *FIELD_GUIDE_PARTS):
        raise ValueError("Unknown field-guide split: " + str(only))
    prefab_data = as_dict(read_json(context / "encyclopedia-prefab-data.json", {}))
    prefabs = {
        tech: record
        for tech, record in as_dict(prefab_data.get("by_tech")).items()
        if isinstance(record, dict)
    }
    if not prefabs:
        raise ValueError(
            "Import Encyclopedia Object Reference data before Food/Water and Resource Renewal."
        )
    # Blueprint names/tech_ids now live in the split
    # blueprint-rules.json; planning.json is only a legacy
    # fallback when that file is absent (split values win).
    planning = as_dict(read_json(context / "planning.json", {}))
    blueprint = as_dict(read_json(context / "blueprint-rules.json", {}))
    names = {
        **as_dict(planning.get("names")),
        **as_dict(blueprint.get("names")),
    }
    enum = {
        int(n): name
        for name, n in re.findall(
            r"^\s*(\w+)\s*=\s*(\d+)", code_text(code, "TechType"), re.M
        )
    }
    tech_ids = {
        **as_dict(planning.get("tech_ids")),
        **as_dict(blueprint.get("tech_ids")),
    }
    for name, n in tech_ids.items():
        if isinstance(n, int) and not isinstance(n, bool):
            enum[n] = name
    # Existing recipes also provide localized item names when Planning is absent.
    recipes = read_json(context / "recipes.json", [])
    if isinstance(recipes, dict):
        recipes = recipes.get("items", [])
    if not isinstance(recipes, list):
        recipes = []
    for item in recipes:
        if isinstance(item, dict) and item.get("tech_type"):
            names.setdefault(item["tech_type"], item.get("name", item["tech_type"]))

    def title(tech):
        return names.get(tech, tech)

    def tech_id(value):
        parsed = number(value)
        return enum.get(int(parsed), "") if parsed is not None else ""

    def components(tech):
        return as_dict(as_dict(prefabs.get(tech)).get("scalars"))

    def scalar(tech, component):
        return as_dict(components(tech).get(component))

    growth_by_plant = defaultdict(list)
    for tech, record in prefabs.items():
        scalars = as_dict(record.get("scalars"))
        grow = as_dict(scalars.get("GrowingPlant"))
        if number(grow.get("growthDuration")) is not None:
            plant = tech_id(grow.get("plantTechType")) or tech_id(
                as_dict(scalars.get("Plantable")).get("plantTechType")
            )
            if plant:
                growth_by_plant[plant].append(number(grow["growthDuration"]))
    # Harvest outputs and planting targets are authored identities. They connect
    # wild clusters and edible picked variants without relying on display names.
    metadata = as_dict(read_json(context / "metadata.json", {}))
    world_tech = {
        t.get("tech")
        for t in metadata.get("types", [])
        if isinstance(t, dict) and isinstance(t.get("tech"), str) and t.get("tech")
    } if isinstance(metadata.get("types"), list) else set()
    harvest_sources = defaultdict(set)
    harvest_outputs = {}
    tech_entries = {}
    if tech_data is not None:
        from extract_recipes import jsonc

        entries = as_dict(jsonc(tech_data)).get("entries", [])
        conflicting = set()
        for entry in entries if isinstance(entries, list) else []:
            if not isinstance(entry, dict):
                continue
            source = tech_id(entry.get("techType"))
            if not source or source in conflicting:
                continue
            if source in tech_entries and tech_entries[source] != entry:
                # Duplicate TechData for one tech with different
                # values is ambiguous; drop it rather than last-wins.
                conflicting.add(source)
                tech_entries.pop(source, None)
                product = harvest_outputs.pop(source, None)
                if product and source in harvest_sources.get(product, set()):
                    harvest_sources[product].discard(source)
                continue
            tech_entries[source] = entry
            product = tech_id(entry.get("harvestOutput"))
            if product:
                harvest_outputs[source] = product
                if source in world_tech:
                    harvest_sources[product].add(source)
    # Knife damage is imported from the tool prefabs, never assumed.
    knife_damage = {}
    for tool in sorted(prefabs) if only != "food-rules" else []:
        for component, values in components(tool).items():
            if not re.search(r"knife|blade", component, re.I):
                continue
            damage = number(as_dict(values).get("damage"))
            if damage is not None and damage > 0:
                knife_damage[tool] = damage
                break
    # Serialized prefab references (PPtr<GameObject> field -> m_PathID) join
    # to the tech whose prefab components carry that PathID. This validates
    # spawned-output identity (e.g. a tooth prefab) without name matching.
    pathid_tech = {}
    for tech, record in prefabs.items():
        for values in as_dict(record.get("scalars")).values():
            if isinstance(values, dict) and isinstance(values.get("m_PathID"), int):
                pathid_tech.setdefault(values["m_PathID"], set()).add(tech)

    def prefab_reference(tech, component, field):
        documents = as_dict(as_dict(prefabs.get(tech)).get("documents")).get(component, [])
        for document in documents if isinstance(documents, list) else []:
            if not isinstance(document, str):
                continue
            # Bound to the PPtr block itself: an optional m_FileID
            # line, then m_PathID. A nonzero file id points into
            # another serialized source, where a bare PathID join
            # against this dataset would be unsound.
            found = re.search(
                r"PPtr<GameObject> "
                + re.escape(field)
                + r"\b[^\n]*\n(?:\s*int m_FileID = (-?\d+)\n)?\s*SInt64 m_PathID = (-?\d+)",
                document,
            )
            if found and (found[1] is None or int(found[1]) == 0):
                owners = pathid_tech.get(int(found[2]), set()) - {tech}
                if len(owners) == 1:
                    return next(iter(owners))
        return None

    def health_variants(tech):
        values = set()
        for key, scalar in components(tech).items():
            if not isinstance(scalar, dict):
                continue
            if key == "LiveMixin" and number(scalar.get("health")) is not None and number(scalar["health"]) > 0:
                values.add(number(scalar["health"]))
            if key.endswith("_LiveMixinData") and number(scalar.get("maxHealth")) is not None and number(scalar["maxHealth"]) > 0:
                values.add(number(scalar["maxHealth"]))
        return sorted(values)

    def map_tech(tech, target):
        if target in world_tech:
            return target
        if tech in world_tech:
            return tech
        sources = harvest_sources.get(tech, set())
        if len(sources) == 1:
            return next(iter(sources))
        # Edible variants can be cut into a seed whose Plantable points to the
        # wild plant, e.g. both melon sizes -> melon seed -> melon plant.
        seed = harvest_outputs.get(tech)
        planted = scalar(seed, "Plantable")
        parent = tech_id(planted.get("plantTechType"))
        if parent in world_tech:
            return parent
        return target or tech

    foods, resources = [], []
    # Breeding/hatching statistics belong only to renewable-rules
    # (coverage counts categories, not these values), so sibling
    # modes skip the code derivations and carry unknowns.
    renewable = only in (None, "renewable-rules")
    breed_code = code_text(code, "WaterParkCreature") if renewable else ""
    data_code = code_text(code, "WaterParkCreatureData") if renewable else ""
    period = (
        re.search(r"growingPeriod\s*=>\s*daysToGrow\s*\*\s*([\d.]+)f?", data_code)
        if renewable
        else None
    )
    breed_factor = (
        re.search(
            r"breedInterval\s*=\s*data\.growingPeriod\s*\*\s*([\d.]+)f?",
            breed_code,
        )
        if renewable
        else None
    )
    # Containment breeding space is counted in inventory-width units: a
    # creature whose TechData itemSize is 4x4 uses 4 slots, 3x3 uses 3,
    # and the default 1x1 uses 1. This is a general mechanic, not a
    # per-creature table: slots come from each tech's imported itemSize.x
    # (absent itemSize means the 1x1 default, as TechData only records
    # non-default properties). Inventories prove no waterParkSize field
    # exists in either game. Capacity: serialized WaterPark
    # wpPieceCapacity is not in current prefab data, so capacity is
    # parsed from decompiled code only and stays unknown if unproven.
    park_code = (code_text(code, "WaterPark") + "\n" + breed_code) if renewable else ""
    containment_capacity, large_capacity = (
        containment_capacity_from_code(park_code) if renewable else (None, None)
    )

    def containment_slots(tech, breeding):
        size = tech_entries.get(tech, {}).get("itemSize")
        if isinstance(size, dict) and number(size.get("x")) is not None:
            return number(size["x"])
        return 1.0
    day_seconds = float(period[1]) if period else None
    # Egg hatching has its own duration factor in CreatureEgg code;
    # do not borrow the breeding growing-period factor for it.
    egg_period = (
        re.search(
            r"([\d.]+)f?\s*\*\s*daysBeforeHatching",
            code_text(code, "CreatureEgg"),
        )
        if renewable
        else None
    )
    egg_day_seconds = float(egg_period[1]) if egg_period else None
    for tech, record in sorted(prefabs.items()):
        scalars = as_dict(record.get("scalars"))
        eat, plant, grow = (
            as_dict(scalars.get(k)) for k in ("Eatable", "Plantable", "GrowingPlant")
        )
        target = tech_id(plant.get("plantTechType")) or tech_id(
            grow.get("plantTechType")
        )
        # Picked edible variants may plant only through their harvested seed.
        # Follow authored harvestOutput -> Plantable identities, not item names.
        visited = {tech}
        seed = harvest_outputs.get(tech)
        while seed and seed not in visited and not growth_by_plant.get(target):
            visited.add(seed)
            parent = tech_id(scalar(seed, "Plantable").get("plantTechType"))
            if parent and growth_by_plant.get(parent):
                target = parent
                break
            seed = harvest_outputs.get(seed)
        grown = components(target)
        fruit = as_dict(scalars.get("FruitPlant")) or as_dict(grown.get("FruitPlant"))
        variants = sorted(set(growth_by_plant.get(target, [])))
        growth = number(grow.get("growthDuration"))
        if growth is None and len(variants) == 1:
            growth = variants[0]
        harvest = None
        fruit_docs = as_dict(record.get("documents")).get("FruitPlant", []) or as_dict(
            as_dict(prefabs.get(target)).get("documents")
        ).get("FruitPlant", [])
        if not isinstance(fruit_docs, list):
            fruit_docs = []
        for document in fruit_docs:
            found = re.search(
                r"PickPrefab\[\] fruits\s+Array Array\s+int size = (\d+)", document
            )
            if found:
                harvest = int(found[1])
                break
        if harvest is None:
            # Each PickPrefab instantiates one pickTech. Multiple prefab variants
            # must not be added together as if they were one mature plant.
            mature = prefabs.get(target, {})
            picks = as_dict(mature.get("documents")).get("PickPrefab", [])
            if not isinstance(picks, list):
                picks = []
            matching = sum(
                bool(re.search(r"SInt32 pickTech = " + str(enum_id) + r"\b", text))
                for enum_id in [next((n for n, t in enum.items() if t == tech), -1)]
                for text in picks
            )
            if matching == 1 or (matching and mature.get("prefab_count") == 1):
                harvest = matching
        fruit_capacity = harvest if fruit else None
        # OnGrown starts with all fruit picked and schedules one immediate fruit;
        # fruits.Length is capacity, not the number returned every interval.
        fruit_code = code_text(code, "FruitPlant")
        staggered_fruit = bool(
            fruit
            and re.search(r"SetPickedState\(\s*newPickedState:\s*true\s*\)", fruit_code)
            and "timeNextFruit = DayNightCycle.main.timePassedAsFloat;" in fruit_code
        )
        if staggered_fruit:
            harvest = 1
        if eat or plant or grow:
            foods.append(
                dict(
                    tech=tech,
                    name=title(tech),
                    food=number(eat.get("foodValue")),
                    water=number(eat.get("waterValue")),
                    stomach_volume=number(eat.get("stomachVolume")),
                    charges=number(eat.get("charges")),
                    max_charges=number(eat.get("maxCharges")),
                    health_value=number(eat.get("healthValue")),
                    cold_meter_value=number(eat.get("coldMeterValue")),
                    remove_on_use=boolean(eat.get("removeOnUse")),
                    decay_rate=number(eat.get("kDecayRate")),
                    decomposes=boolean(eat.get("decomposes")),
                    growth_seconds=growth,
                    plant_tech=target or None,
                    map_tech=map_tech(tech, target),
                    land=boolean(plant.get("aboveWater")),
                    water_crop=boolean(plant.get("underwater")),
                    seedling=boolean(plant.get("isSeedling")),
                    seed_size=number(plant.get("size")),
                    height_factor=number(grow.get("heightProgressFactor")),
                    fruit_interval=number(fruit.get("fruitSpawnInterval")),
                    harvest_count=harvest,
                    fruit_capacity=fruit_capacity,
                    growth_variants=variants,
                )
            )

        def resource(category, rule, statistics, sources, inputs=None, outputs=None, trigger=None):
            resources.append(
                dict(
                    tech=tech,
                    name=title(tech),
                    category=category,
                    rule=rule,
                    statistics=statistics,
                    source=sources,
                    inputs=inputs or [],
                    outputs=outputs or [],
                    trigger=trigger,
                )
            )

        def link(linked, **extra):
            return dict(tech=linked, name=title(linked), **extra) if linked else None

        if plant:
            resource(
                "grow",
                "Can be replanted. Keep planting material for the next crop.",
                dict(
                    growth_seconds=growth,
                    land=boolean(plant.get("aboveWater")),
                    water_crop=boolean(plant.get("underwater")),
                    plant_tech=target or None,
                ),
                ["Plantable", "GrowingPlant"],
                inputs=[link(tech)],
                outputs=[link(target)] if target else [],
                trigger="Plant in a planter or growbed",
            )
        if fruit:
            enabled = boolean(fruit.get("defaultFruitSpawnEnabled"))
            if enabled is None:
                enabled = boolean(fruit.get("allowFruitSpawnByDefault"))
            resource(
                "regrow",
                "One missing fruit returns per interval while regrowth is enabled."
                if enabled is not False
                else "Fruit regrowth is disabled by default for this plant.",
                dict(
                    interval_seconds=number(fruit.get("fruitSpawnInterval")),
                    maximum_fruits=fruit_capacity,
                    regrowth_enabled_by_default=enabled,
                ),
                ["FruitPlant"],
            )
        breeding = next(
            (
                as_dict(s)
                for k, s in scalars.items()
                if k.endswith("WaterParkCreatureData") and isinstance(s, dict)
            ),
            {},
        )
        if breeding.get("canBreed") is True:
            growing = number(breeding.get("growingPeriod"))
            if (
                growing is None
                and period
                and number(breeding.get("daysToGrow")) is not None
            ):
                growing = number(breeding["daysToGrow"]) * float(period[1])
            interval = (
                growing * float(breed_factor[1])
                if growing is not None and breed_factor
                else None
            )
            breeding_output = (
                prefab_reference(tech, "WaterParkCreatureData", "eggOrChildPrefab")
                or prefab_reference(tech, "WaterParkCreature", "eggOrChildPrefab")
                or tech
            )
            resource(
                "breeding",
                "Two mature creatures of the same kind can breed when containment has free space.",
                dict(
                    maturity_seconds=growing,
                    breeding_interval_seconds=interval,
                    days_to_grow=number(breeding.get("daysToGrow")),
                    initial_size=number(breeding.get("initialSize")),
                    maximum_size=number(breeding.get("maxSize")),
                    outside_size=number(breeding.get("outsideSize")),
                    containment_slots=containment_slots(tech, breeding),
                    containment_capacity=containment_capacity,
                    containment_capacity_large=large_capacity,
                    pickupable_outside=breeding.get("isPickupableOutside"),
                ),
                ["WaterParkCreatureData", "WaterParkCreature"],
                inputs=[link(tech, quantity=2)],
                outputs=[link(breeding_output, quantity=1)],
                trigger="Two mature creatures in containment with free space",
            )
        death = as_dict(scalars.get("CreatureDeath"))
        if death.get("respawn") is True:
            conditional = death.get("respawnOnlyIfKilledByCreature") is True
            resource(
                "regrow",
                "A replacement may spawn after death caused by another creature."
                if conditional
                else "A replacement is scheduled after pickup or death, where the creature respawn rule remains enabled.",
                dict(
                    interval_seconds=number(death.get("respawnInterval")),
                    requires_creature_kill=conditional,
                ),
                ["CreatureDeath"],
            )
        elif death.get("respawn") is False:
            resource(
                "consumed",
                "This creature has respawning disabled in its imported defaults.",
                {},
                ["CreatureDeath"],
            )
        pick = as_dict(scalars.get("PickPrefab"))
        if pick.get("destroyOnPicked") is True and not fruit:
            resource(
                "consumed",
                "Picking removes this instance. A separate renewal source has not been established.",
                {},
                ["PickPrefab"],
            )
        egg = as_dict(scalars.get("CreatureEgg"))
        if egg:
            creature = tech_id(egg.get("creatureType"))
            days = number(egg.get("daysBeforeHatching"))
            if days is not None and days < 0:
                days = None
            hatch_seconds = (
                days * egg_day_seconds if days is not None and egg_day_seconds else None
            )
            stats = dict(
                hatch_days=days,
                hatch_seconds=hatch_seconds,
                creature_tech=creature or None,
                undiscovered_egg_tech=tech_id(egg.get("overrideEggType")) or None,
            )
            resource(
                "hatching",
                "Hatches into " + (title(creature) if creature else "an unknown creature")
                + " when placed in containment.",
                stats,
                ["CreatureEgg"],
                inputs=[link(tech, quantity=1)],
                outputs=[link(creature, quantity=1)] if creature else [],
                trigger="Place in alien containment",
            )
            if creature and creature != tech:
                resources.append(
                    dict(
                        tech=creature,
                        name=title(creature),
                        category="hatching",
                        rule="Hatches from " + title(tech) + " in containment.",
                        statistics=dict(stats, egg_tech=tech),
                        source=["CreatureEgg"],
                        inputs=[link(tech, quantity=1)],
                        outputs=[link(creature, quantity=1)],
                        trigger="Place egg in alien containment",
                    )
                )
        entry = as_dict(tech_entries.get(tech))
        harvest_type = entry.get("harvestType")
        # Derive the damage-while-alive ordinal from a HarvestType
        # enum when the evidence carries one; otherwise use the
        # established ordinal (3) shared with tech-info.
        damage_alive = 3
        harvest_enum = code_text(code, "HarvestType")
        enum_match = re.search(r"\bDamageAlive\s*=\s*(\d+)", harvest_enum)
        if enum_match:
            damage_alive = int(enum_match[1])
        product = harvest_outputs.get(tech)
        if harvest_type == damage_alive and product:
            health = health_variants(tech)
            cuts = {}
            for tool, damage in knife_damage.items():
                if health and damage > 0:
                    cuts[tool] = [math.ceil(h / damage) for h in health]
            # TechData's default final-cut bonus is 0, so an entry
            # without the field proves no bonus, not an unknown one.
            bonus = number(entry.get("harvestFinalCutBonus", 0))
            resource(
                "harvest",
                "Cutting with a knife drops " + title(product) + "."
                + (
                    " The final cut gives the imported final-cut bonus."
                    if bonus is not None and bonus > 0
                    else ""
                ),
                dict(
                    harvest_output_tech=product,
                    final_cut_bonus=bonus,
                    plant_health=health or None,
                    knife_damage=knife_damage.get("Knife"),
                    thermoblade_damage=knife_damage.get("HeatBlade"),
                    knife_cuts=cuts.get("Knife"),
                    thermoblade_cuts=cuts.get("HeatBlade"),
                ),
                ["TechData", "LiveMixin", "Knife"],
                inputs=[link(tool, role="tool") for tool in sorted(cuts)],
                outputs=[link(product)],
                trigger="Damage while alive with a knife",
            )
        if not any(r["tech"] == tech for r in resources):
            resource(
                "unknown",
                "No replenishment rule was recovered for this object.",
                {},
                [],
            )
    # Seed/cutting identity is joined through serialized plantTechType, never
    # spelling. A mature resource can be growable even when it has no own Plantable.
    for food in foods:
        target = food.get("plant_tech")
        if not target or target == food["tech"] or food.get("growth_seconds") is None:
            continue
        if any(r["tech"] == target and r["category"] == "grow" for r in resources):
            continue
        resources = [
            r
            for r in resources
            if not (r["tech"] == target and r["category"] == "unknown")
        ]
        resources.append(
            dict(
                tech=target,
                name=title(target),
                category="grow",
                rule="Can be grown from "
                + food["name"]
                + ". Harvest yield is not assumed.",
                statistics=dict(
                    planting_material=food["name"],
                    growth_seconds=food["growth_seconds"],
                    land=food.get("land"),
                    water_crop=food.get("water_crop"),
                ),
                source=["Plantable.plantTechType", "GrowingPlant"],
                inputs=[dict(tech=food["tech"], name=food["name"])],
                outputs=[dict(tech=target, name=title(target))],
                trigger="Plant in a planter or growbed",
            )
        )
    # Creature production: output identity is validated through serialized
    # prefab references or matching breakable-resource data, never spelling.
    def production(subject, rule, statistics, sources, inputs, output, trigger):
        record = dict(
            tech=subject,
            name=title(subject),
            category="creature-produced",
            rule=rule,
            statistics=statistics,
            source=sources,
            inputs=inputs,
            outputs=[dict(tech=output, name=title(output), quantity=1)] if output else [],
            trigger=trigger,
        )
        resources.append(record)
        # The output item owns the same method, so searching or opening it
        # shows how it is produced instead of "unknown".
        if output and output != subject:
            resources[:] = [
                r for r in resources
                if not (r["tech"] == output and r["category"] == "unknown")
            ]
            resources.append(dict(record, tech=output, name=title(output)))

    stalker = code_text(code, "Stalker")
    if (
        "Stalker" in prefabs
        and "LoseTooth()" in stalker
        and "OnShinyPickedUp" in stalker
        and "HardnessMixin.GetHardness" in stalker
    ):
        chance = re.search(
            r"Random\.value\s*<\s*hardness\s*&&\s*Random\.value\s*<\s*([\d.]+)f?",
            stalker,
        )
        named = re.search(r"TechType\.(StalkerTooth)\b", stalker)
        tooth = (named[1] if named else None) or prefab_reference(
            "Stalker", "Stalker", "toothPrefab"
        )
        shiny = [
            dict(
                tech=t,
                name=title(t),
                hardness=number(as_dict(as_dict(r.get("scalars")).get("HardnessMixin")).get("hardness")),
                role="target",
            )
            for t, r in sorted(prefabs.items())
            if t != "Stalker"
            and number(as_dict(as_dict(r.get("scalars")).get("HardnessMixin")).get("hardness")) is not None
            and 0 < number(as_dict(as_dict(r.get("scalars")).get("HardnessMixin")).get("hardness")) <= 1
        ]
        production(
            "Stalker",
            "Sheds a tooth when biting or picking up a shiny object. "
            "Chance rises with the target hardness.",
            dict(
                chance_multiplier=float(chance[1]) if chance else None,
                output_tech=tooth,
                shiny_targets=[t["tech"] for t in shiny],
            ),
            ["Stalker", "HardnessMixin"],
            shiny,
            tooth,
            "Biting metal or picking up a shiny object",
        )
    for tech in sorted(prefabs):
        gas = scalar(tech, "GasoPod")
        if not gas:
            continue
        # Not `output`: that is the destination path for the whole
        # extraction, and shadowing it here broke the final write.
        gas_output = prefab_reference(
            tech, "GasoPod", "podPrefab"
        ) or prefab_reference(tech, "GasoPod", "podPrefabReference")
        production(
            tech,
            "Drops gas pods when startled.",
            dict(
                output_tech=gas_output,
                minimum_interval_seconds=number(gas.get("minTimeBetweenPayloads")),
                scared_trigger_value=number(gas.get("scaredTriggerValue")),
            ),
            ["GasoPod"],
            [],
            gas_output,
            "Startled",
        )
    treader = code_text(code, "SeaTreaderSounds")
    if (
        "SeaTreader" in prefabs
        and "SpawnChunks" in treader
        and "Physics.Raycast" in treader
    ):
        defaults = scalar("SeaTreader", "SeaTreaderSounds")
        # The spawned chunk is a child breakable resource; the tech whose
        # own breakable-resource defaults match it is the output identity.
        # Parse the full document: flattened scalars keep only the first
        # prefabList entry plus the default, dropping later entries.
        child = scalar("SeaTreader", "BreakableResource")

        def breakable_documents(tech):
            documents = as_dict(as_dict(prefabs.get(tech)).get("documents")).get(
                "BreakableResource", []
            )
            parsed = [
                parse_breakable_resource(document)
                for document in documents
                if isinstance(document, str)
            ]
            return [entry for entry in parsed if entry]

        child_documents = breakable_documents("SeaTreader")
        # One child chunk is expected; distinct documents would be
        # ambiguous evidence, so only a unique signature is trusted.
        child_signatures = {
            breakable_signature(entry) for entry in child_documents
        }
        child_parsed = (
            child_documents[0] if len(child_signatures) == 1 else None
        )
        chunk = None
        if child_parsed:
            matches = [
                tech
                for tech in sorted(prefabs)
                if tech != "SeaTreader"
                and breakable_signature(child_parsed)
                in {
                    breakable_signature(entry)
                    for entry in breakable_documents(tech)
                }
            ]
            if len(matches) == 1:
                chunk = matches[0]
        chunk_keys = ("prefabTechType", "chance", "defaultPrefabTechType", "hitsToBreak")
        if chunk is None and child and all(
            child.get(k) not in (None, 0) for k in chunk_keys
        ):
            matches = [
                tech
                for tech, record in sorted(prefabs.items())
                if tech != "SeaTreader"
                and all(
                    as_dict(as_dict(record.get("scalars")).get("BreakableResource")).get(k)
                    == child.get(k)
                    for k in chunk_keys
                )
            ]
            if len(matches) == 1:
                chunk = matches[0]
        yields = []
        if child_parsed:
            chances = dict(child_parsed["drops"])
            for yield_id in breakable_yield_ids(child_parsed):
                yielded = tech_id(yield_id)
                if yielded:
                    yields.append(
                        dict(
                            tech=yielded,
                            name=title(yielded),
                            chance=number(chances.get(yield_id)),
                        )
                    )
        elif child:
            # Older prefab data without documents: first list entry and
            # default only, which is all the flattened scalars retain.
            for key, chance_key in (("prefabTechType", "chance"), ("defaultPrefabTechType", None)):
                yielded = tech_id(child.get(key))
                if yielded and yielded not in [y["tech"] for y in yields]:
                    yields.append(
                        dict(
                            tech=yielded,
                            name=title(yielded),
                            chance=number(child.get(chance_key)) if chance_key else None,
                        )
                    )
        production(
            "SeaTreader",
            "Footsteps kick up chunks when a leg reaches terrain. "
            "Breaking a chunk yields the listed resources.",
            dict(
                minimum_chunks=number(defaults.get("minChunksNum")),
                maximum_chunks=number(defaults.get("maxChunksNum")),
                output_tech=chunk,
                chunk_yields=[y["tech"] for y in yields],
                drop_rolls=number(
                    child_parsed.get("num_chances")
                    if child_parsed
                    else child.get("numChances")
                ),
                hits_to_break=number(
                    child_parsed.get("hits_to_break")
                    if child_parsed
                    else child.get("hitsToBreak")
                ),
            ),
            ["SeaTreaderSounds", "BreakableResource"],
            [],
            chunk,
            "Leg reaches terrain while walking",
        )
    # Both games have edible items and growable crops. Empty coverage
    # means prefab component extraction failed upstream; publishing
    # it would silently empty the Food and Garden lists.
    # Each split validates only its own coverage: food-rules must
    # not fail on missing growth times (and vice versa), and
    # renewable-rules on either. Combined keeps the full check.
    if (
        (only != "renewable-rules" and not foods)
        or (
            only in (None, "food-rules")
            and not any(f["food"] is not None for f in foods)
        )
        or (
            only in (None, "garden-rules")
            and not any(f["growth_seconds"] is not None for f in foods)
        )
    ):
        unresolved = sum(
            len(record.get("unresolved_prefabs", []))
            for record in prefabs.values()
            if isinstance(record, dict)
        )
        raise ValueError(
            "Field guide extraction found no food or garden items in "
            "the Encyclopedia prefab data "
            f"(extraction_version={prefab_data.get('extraction_version')}, "
            f"prefabs={len(prefabs)}, unresolved_prefabs={unresolved}, "
            f"foods={len(foods)}, "
            f"food_values={sum(f['food'] is not None for f in foods)}, "
            "growth_times="
            f"{sum(f['growth_seconds'] is not None for f in foods)}). "
            "Reimport Encyclopedia game data, then import the field "
            "guide again."
        )
    result = dict(
        schema_version=1,
        foods=foods,
        resources=resources,
        # Survival rates are food-rules only in the split shape.
        survival=survival_rules(code) if only in (None, "food-rules") else {},
        coverage=dict(
            prefabs=len(prefabs),
            foods=len(foods),
            food_values=sum(f["food"] is not None for f in foods),
            growth_times=sum(f["growth_seconds"] is not None for f in foods),
            resource_rules=sum(r["category"] != "unknown" for r in resources),
            unknown_resources=sum(r["category"] == "unknown" for r in resources),
        ),
    )
    document = split_document(result, only)
    ensure_dir(output.parent, parents=True, exist_ok=True)
    output.write_text(
        json.dumps(document, ensure_ascii=False, indent=2, allow_nan=False) + "\n",
        encoding="utf-8",
    )
    return document


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("context", "code", "output"):
        parser.add_argument("--" + name, type=Path, required=False)
    parser.add_argument("--tech-data", type=Path)
    parser.add_argument("--only", choices=FIELD_GUIDE_PARTS)
    parser.add_argument("--split-from", type=Path)
    args = parser.parse_args()
    if args.split_from:
        if not args.only or not args.output:
            parser.error("--split-from needs --only and --output")
        result = json.loads(args.split_from.read_text(encoding="utf-8-sig"))
        args.output.parent.mkdir(parents=True, exist_ok=True)
        args.output.write_text(json.dumps(split_document(result, args.only), ensure_ascii=False, indent=2, allow_nan=False) + "\n", encoding="utf-8")
        return
    if not all((args.context, args.code, args.output)):
        parser.error("--context, --code and --output are required")
    result = extract(
        args.context, args.code, args.output, args.tech_data, only=args.only
    )
    print(json.dumps(dict(event="field-guide", **result["coverage"])))


if __name__ == "__main__":
    main()
