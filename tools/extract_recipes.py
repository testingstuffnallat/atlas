#!/usr/bin/env python3
"""Build crafting catalog from selected game's TechData and decompiled CraftData metadata."""

import argparse
from collections import Counter
import json
from pathlib import Path
import re
from dump_parse import jsonc
from fs_utils import ensure_dir



# Join numeric TechTypes, recipe ingredients, crafting menus, and localized names from the same game version.
def extract(tech_data, enum_path, craft_data, language):
    enum = {
        int(n): name
        for name, n in re.findall(
            r"^\s*(\w+)\s*=\s*(\d+)",
            Path(enum_path).read_text(encoding="utf-8-sig"),
            re.M,
        )
    }
    lang = jsonc(language)
    entries = jsonc(tech_data)["entries"]
    if len({e["techType"] for e in entries}) != len(entries):
        raise ValueError("Duplicate TechData entry")
    source = Path(craft_data).read_text(encoding="utf-8-sig")
    category_source = source.split("private static readonly HashSet")[0]
    category = "Crafted items"
    categories = {}
    for line in category_source.splitlines():
        found = re.search(r"TechCategory\.(\w+)", line)
        if found:
            category = re.sub(r"(?<=[a-z])(?=[A-Z])", " ", found[1])
        found = re.search(r"TechType\.(\w+)", line)
        if found:
            categories[found[1]] = category
    if not categories:
        raise ValueError("CraftData category metadata missing")
    blacklist_match = re.search(r"HashSet<TechType> (?:blacklist|exclusionList)\b(.*?);", source, re.S)
    blacklist = (
        set(re.findall(r"TechType\.(\w+)", blacklist_match[1]))
        if blacklist_match
        else set()
    )
    recipes = {}
    for entry in entries:
        ingredients = [
            i
            for i in entry.get("ingredients", [])
            if i.get("techType", 0) and i.get("amount", 0) > 0
        ]
        if ingredients:
            name = enum[entry["techType"]]
            recipes[name] = dict(
                output=entry.get("craftAmount", 1),
                ingredients=[(enum[i["techType"]], i["amount"]) for i in ingredients],
                linked=[enum[i] for i in entry.get("linkedItems", [])],
            )

    # Cyclic legacy recipes cannot be expanded into raw materials. Derive exclusions
    # from this installation's graph rather than maintaining a game-data blacklist.
    def cycle(name, path):
        if name in path:
            return True
        return any(
            cycle(child, path | {name})
            for child, _ in recipes.get(name, {}).get("ingredients", [])
        )

    cyclic = {name for name in recipes if cycle(name, set())}
    recipes = {name: recipe for name, recipe in recipes.items() if name not in cyclic}
    needed = set(recipes)
    for recipe in recipes.values():
        needed.update(name for name, _ in recipe["ingredients"])
    aliases = {
        "Copper": "copper_ore",
        "Silicone": "silicone_rubber",
        "CreepvinePiece": "creepvine_sample",
        "JeweledDiskPiece": "table_coral_sample",
        "CrashPowder": "cave_sulfur",
        "Welder": "repair_tool",
        "Builder": "habitat_builder",
    }

    def ident(name):
        return aliases.get(name, re.sub(r"(?<=[a-z0-9])(?=[A-Z])", "_", name).lower())

    result = []
    for name in sorted(needed):
        recipe = recipes.get(name)
        result.append(
            dict(
                id=ident(name),
                tech_type=name,
                name=lang.get(name, name),
                category=categories.get(name, "Crafted items")
                if recipe
                else "Raw materials",
                output=recipe["output"] if recipe else 1,
                ingredients=[
                    dict(item=ident(child), quantity=amount)
                    for child, amount in recipe["ingredients"]
                ]
                if recipe
                else [],
                linked_items=[lang.get(child, child) for child in recipe["linked"]]
                if recipe
                else [],
                linked_item_ids=[ident(child) for child in recipe["linked"]]
                if recipe
                else [],
                legacy=bool(recipe and (name not in categories or name in blacklist)),
            )
        )
    counts = Counter(item["name"].casefold() for item in result)
    # Keep meaningful current variants, but disambiguate duplicate deprecated forms.
    for item in result:
        if counts[item["name"].casefold()] > 1 and item["legacy"]:
            item["name"] += " (" + item["tech_type"] + " · legacy)"
    if len({item["id"] for item in result}) != len(result):
        raise ValueError("Colliding recipe IDs")
    if any(item["output"] < 1 for item in result):
        raise ValueError("Invalid crafting output")
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("tech-data", "enum", "craft-data", "language", "output"):
        parser.add_argument("--" + name, type=Path, required=True)
    args = parser.parse_args()
    result = extract(args.tech_data, args.enum, args.craft_data, args.language)
    ensure_dir(args.output.parent, parents=True, exist_ok=True)
    args.output.write_text(
        json.dumps(result, ensure_ascii=False, indent=2) + "\n", encoding="utf-8"
    )
    print(
        json.dumps(
            dict(items=len(result), recipes=sum(bool(i["ingredients"]) for i in result))
        )
    )


if __name__ == "__main__":
    main()
