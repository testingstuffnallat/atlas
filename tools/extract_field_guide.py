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


def code_text(folder, name):
    path = folder / (name + ".cs")
    return path.read_text(encoding="utf-8-sig") if path.is_file() else ""


def survival_rules(folder):
    text = code_text(folder, "Survival")
    result = {"food_per_second": None, "water_per_second": None, "decay_floor": None}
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


def extract(context, code, output, tech_data=None):
    prefab_data = read_json(context / "encyclopedia-prefab-data.json", {})
    prefabs = prefab_data.get("by_tech", {})
    if not prefabs:
        raise ValueError(
            "Import Encyclopedia game-reference data before food and replenishment rules."
        )
    planning = read_json(context / "planning.json", {})
    names = dict(planning.get("names", {}))
    enum = {
        int(n): name
        for name, n in re.findall(
            r"^\s*(\w+)\s*=\s*(\d+)", code_text(code, "TechType"), re.M
        )
    }
    enum.update({int(n): name for name, n in planning.get("tech_ids", {}).items()})
    # Existing recipes also provide localized item names when Planning is absent.
    recipes = read_json(context / "recipes.json", [])
    if isinstance(recipes, dict):
        recipes = recipes.get("items", [])
    for item in recipes:
        if isinstance(item, dict) and item.get("tech_type"):
            names.setdefault(item["tech_type"], item.get("name", item["tech_type"]))

    def title(tech):
        return names.get(tech, tech)

    def tech_id(value):
        parsed = number(value)
        return enum.get(int(parsed), "") if parsed is not None else ""

    def components(tech):
        return prefabs.get(tech, {}).get("scalars", {})

    growth_by_plant = defaultdict(list)
    for tech, record in prefabs.items():
        scalars = record.get("scalars", {})
        grow = scalars.get("GrowingPlant", {})
        if number(grow.get("growthDuration")) is not None:
            plant = tech_id(grow.get("plantTechType")) or tech_id(
                scalars.get("Plantable", {}).get("plantTechType")
            )
            if plant:
                growth_by_plant[plant].append(number(grow["growthDuration"]))
    # Harvest outputs and planting targets are authored identities. They connect
    # wild clusters and edible picked variants without relying on display names.
    metadata = read_json(context / "metadata.json", {})
    world_tech = {t.get("tech") for t in metadata.get("types", []) if t.get("tech")}
    harvest_sources = defaultdict(set)
    harvest_outputs = {}
    tech_entries = {}
    if tech_data is not None:
        from extract_recipes import jsonc

        for entry in jsonc(tech_data).get("entries", []):
            source = tech_id(entry.get("techType"))
            if source:
                tech_entries[source] = entry
            product = tech_id(entry.get("harvestOutput"))
            if source and product:
                harvest_outputs[source] = product
                if source in world_tech:
                    harvest_sources[product].add(source)
    # Knife damage is imported from the tool prefabs, never assumed.
    knife_damage = {}
    for tool in ("Knife", "HeatBlade"):
        damage = number(components(tool).get(tool, {}).get("damage"))
        if damage is not None:
            knife_damage[tool] = damage
    # Serialized prefab references (PPtr<GameObject> field -> m_PathID) join
    # to the tech whose prefab components carry that PathID. This validates
    # spawned-output identity (e.g. a tooth prefab) without name matching.
    pathid_tech = {}
    for tech, record in prefabs.items():
        for scalar in record.get("scalars", {}).values():
            if isinstance(scalar, dict) and isinstance(scalar.get("m_PathID"), int):
                pathid_tech.setdefault(scalar["m_PathID"], set()).add(tech)

    def prefab_reference(tech, component, field):
        for document in prefabs.get(tech, {}).get("documents", {}).get(component, []):
            found = re.search(
                r"PPtr<GameObject> " + re.escape(field) + r"\b.*?SInt64 m_PathID = (-?\d+)",
                document,
                re.S,
            )
            if found:
                owners = pathid_tech.get(int(found[1]), set()) - {tech}
                if len(owners) == 1:
                    return next(iter(owners))
        return None

    def health_variants(tech):
        values = set()
        for key, scalar in components(tech).items():
            if not isinstance(scalar, dict):
                continue
            if key == "LiveMixin" and number(scalar.get("health")) is not None:
                values.add(number(scalar["health"]))
            if key.endswith("_LiveMixinData") and number(scalar.get("maxHealth")) is not None:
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
        planted = components(seed).get("Plantable", {})
        parent = tech_id(planted.get("plantTechType"))
        if parent in world_tech:
            return parent
        return target or tech

    foods, resources = [], []
    breed_code = code_text(code, "WaterParkCreature")
    data_code = code_text(code, "WaterParkCreatureData")
    period = re.search(r"growingPeriod\s*=>\s*daysToGrow\s*\*\s*([\d.]+)f?", data_code)
    breed_factor = re.search(
        r"breedInterval\s*=\s*data\.growingPeriod\s*\*\s*([\d.]+)f?", breed_code
    )
    # Containment breeding space is counted in inventory-width units: a
    # creature whose TechData itemSize is 4x4 uses 4 slots, 3x3 uses 3,
    # and the default 1x1 uses 1. This is a general mechanic, not a
    # per-creature table: slots come from each tech's imported itemSize.x
    # (absent itemSize means the 1x1 default, as TechData only records
    # non-default properties). A serialized waterParkSize, where a game
    # provides one, still wins. Capacity is parsed from decompiled code
    # only; if no explicit constant/ternary is found it stays unknown.
    park_code = code_text(code, "WaterPark") + "\n" + breed_code
    containment_capacity = None
    large_capacity = None
    ternary = re.search(
        r"(?:maxCreature|creatureCapacity|containmentCapacity|capacity|count)"
        r"[^;]{0,120}?\?\s*(\d+)\s*:\s*(\d+)",
        park_code,
        re.I,
    )
    if ternary:
        large_capacity, containment_capacity = int(ternary[1]), int(ternary[2])
    else:
        found = re.search(
            r"(?:maxCreatures?|creatureCapacity|containmentCapacity|capacity)"
            r"\s*(?:=>|=)\s*(\d+)",
            park_code,
        )
        if found:
            containment_capacity = int(found[1])

    def containment_slots(tech, breeding):
        explicit = number(breeding.get("waterParkSize"))
        if explicit is not None:
            return explicit
        size = tech_entries.get(tech, {}).get("itemSize")
        if isinstance(size, dict) and number(size.get("x")) is not None:
            return number(size["x"])
        return 1.0
    day_seconds = float(period[1]) if period else None
    for tech, record in sorted(prefabs.items()):
        scalars = record.get("scalars", {})
        eat, plant, grow = (
            scalars.get(k, {}) for k in ("Eatable", "Plantable", "GrowingPlant")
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
            parent = tech_id(components(seed).get("Plantable", {}).get("plantTechType"))
            if parent and growth_by_plant.get(parent):
                target = parent
                break
            seed = harvest_outputs.get(seed)
        grown = components(target)
        fruit = scalars.get("FruitPlant", {}) or grown.get("FruitPlant", {})
        variants = sorted(set(growth_by_plant.get(target, [])))
        growth = number(grow.get("growthDuration"))
        if growth is None and len(variants) == 1:
            growth = variants[0]
        harvest = None
        fruit_docs = record.get("documents", {}).get("FruitPlant", []) or prefabs.get(
            target, {}
        ).get("documents", {}).get("FruitPlant", [])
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
            picks = mature.get("documents", {}).get("PickPrefab", [])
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
            resource(
                "regrow",
                "One missing fruit returns per interval while regrowth is enabled.",
                dict(
                    interval_seconds=number(fruit.get("fruitSpawnInterval")),
                    maximum_fruits=fruit_capacity,
                ),
                ["FruitPlant"],
            )
        breeding = next(
            (s for k, s in scalars.items() if k.endswith("WaterParkCreatureData")), {}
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
                ),
                ["WaterParkCreatureData", "WaterParkCreature"],
                inputs=[link(tech, quantity=2)],
                outputs=[link(tech, quantity=1)],
                trigger="Two mature creatures in containment with free space",
            )
        death = scalars.get("CreatureDeath", {})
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
        pick = scalars.get("PickPrefab", {})
        if pick.get("destroyOnPicked") is True and not fruit:
            resource(
                "consumed",
                "Picking removes this instance. A separate renewal source has not been established.",
                {},
                ["PickPrefab"],
            )
        egg = scalars.get("CreatureEgg", {})
        if egg:
            creature = tech_id(egg.get("creatureType"))
            days = number(egg.get("daysBeforeHatching"))
            hatch_seconds = days * day_seconds if days is not None and day_seconds else None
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
        entry = tech_entries.get(tech, {})
        harvest_type = entry.get("harvestType")
        product = harvest_outputs.get(tech)
        if harvest_type == 3 and product:
            health = health_variants(tech)
            cuts = {}
            for tool, damage in knife_damage.items():
                if health and damage > 0:
                    cuts[tool] = [math.ceil(h / damage) for h in health]
            resource(
                "harvest",
                "Cutting with a knife drops " + title(product)
                + ". The final cut gives the imported final-cut bonus.",
                dict(
                    harvest_output_tech=product,
                    final_cut_bonus=number(entry.get("harvestFinalCutBonus")),
                    plant_health=health or None,
                    knife_damage=knife_damage.get("Knife"),
                    thermoblade_damage=knife_damage.get("HeatBlade"),
                    knife_cuts=cuts.get("Knife"),
                    thermoblade_cuts=cuts.get("HeatBlade"),
                ),
                ["TechData", "LiveMixin", "Knife"],
                inputs=[link("Knife")] if "Knife" in prefabs else [],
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
            dict(tech=t, name=title(t), hardness=number(r["scalars"]["HardnessMixin"].get("hardness")))
            for t, r in sorted(prefabs.items())
            if number(r.get("scalars", {}).get("HardnessMixin", {}).get("hardness")) is not None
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
    treader = code_text(code, "SeaTreaderSounds")
    if (
        "SeaTreader" in prefabs
        and "SpawnChunks" in treader
        and "Physics.Raycast" in treader
    ):
        defaults = components("SeaTreader").get("SeaTreaderSounds", {})
        # The spawned chunk is a child breakable resource; the tech whose
        # own breakable-resource defaults match it is the output identity.
        child = components("SeaTreader").get("BreakableResource", {})
        chunk = None
        for tech, record in sorted(prefabs.items()):
            if tech == "SeaTreader":
                continue
            other = record.get("scalars", {}).get("BreakableResource", {})
            if other and child and all(
                other.get(k) == child.get(k)
                for k in ("prefabTechType", "chance", "defaultPrefabTechType", "hitsToBreak")
            ):
                chunk = tech
                break
        yields = []
        if child:
            for key, chance_key in (("prefabTechType", "chance"), ("defaultPrefabTechType", None)):
                yielded = tech_id(child.get(key))
                if yielded:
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
                hits_to_break=number(child.get("hitsToBreak")),
            ),
            ["SeaTreaderSounds", "BreakableResource"],
            [],
            chunk,
            "Leg reaches terrain while walking",
        )
    # Both games have edible items and growable crops. Empty coverage
    # means prefab component extraction failed upstream; publishing
    # it would silently empty the Food and Garden lists.
    if (
        not foods
        or not any(f["food"] is not None for f in foods)
        or not any(f["growth_seconds"] is not None for f in foods)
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
        survival=survival_rules(code),
        coverage=dict(
            prefabs=len(prefabs),
            foods=len(foods),
            food_values=sum(f["food"] is not None for f in foods),
            growth_times=sum(f["growth_seconds"] is not None for f in foods),
            resource_rules=sum(r["category"] != "unknown" for r in resources),
            unknown_resources=sum(r["category"] == "unknown" for r in resources),
        ),
    )
    ensure_dir(output.parent, parents=True, exist_ok=True)
    output.write_text(
        json.dumps(result, ensure_ascii=False, indent=2, allow_nan=False) + "\n",
        encoding="utf-8",
    )
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("context", "code", "output"):
        parser.add_argument("--" + name, type=Path, required=True)
    parser.add_argument("--tech-data", type=Path)
    args = parser.parse_args()
    result = extract(args.context, args.code, args.output, args.tech_data)
    print(json.dumps(dict(event="field-guide", **result["coverage"])))


if __name__ == "__main__":
    main()
