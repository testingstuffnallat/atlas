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
    blacklist_match = re.search(r"HashSet<TechType> (?:blacklist|exclusionList)\b(.*?);", source, re.S)
    blacklist = (
        set(re.findall(r"TechType\.(\w+)", blacklist_match[1]))
        if blacklist_match
        else set()
    )
    # Category metadata is not guaranteed to be one entry per line, nor
    # to precede the blacklist declaration, and its shape varies
    # between games and decompiler versions. A line-based scan drops
    # every entry after the first on a line (and everything after the
    # HashSet), misreading current recipes as legacy. Remove the
    # exclusion set, then read explicit
    # TechType/TechCategory pairs in either order, falling back to
    # category-section lists when no pairs are present.
    category_source = re.sub(
        r"HashSet<TechType> (?:blacklist|exclusionList)\b.*?;",
        "",
        source,
        flags=re.S,
    )

    def pretty_category(name):
        return re.sub(r"(?<=[a-z])(?=[A-Z])", " ", name)

    categories = {}
    for tech, category in re.findall(
        r"TechType\.(\w+)\s*(?:,|\]\s*=|=)\s*TechCategory\.(\w+)",
        category_source,
    ):
        categories[tech] = pretty_category(category)
    for category, tech in re.findall(
        r"TechCategory\.(\w+)\s*,\s*TechType\.(\w+)",
        category_source,
    ):
        categories.setdefault(tech, pretty_category(category))
    if not categories:
        category = "Crafted items"
        for kind, name in re.findall(
            r"Tech(Category|Type)\.(\w+)", category_source
        ):
            if kind == "Category":
                category = pretty_category(name)
            else:
                categories[name] = category
    if not categories:
        raise ValueError("CraftData category metadata missing")
    # Crafting-menu membership is separate evidence from the category
    # map: cut recipes keep their category after they are removed from
    # every crafting menu, while current station upgrades (which often
    # have no blueprint route of their own) remain listed in their
    # station's craft tree. Read each CraftTree.Type section of the
    # decompiled CraftData and record which menus list each TechType.
    # The section shape varies (switch cases, dictionary assignments,
    # builder calls), so membership is every TechType named between one
    # CraftTree.Type mention and the next. No menus found means the
    # shape was not recognised: omit the field entirely so reachability
    # treats menu evidence as unknown rather than absent.
    menus = {}
    # Blank strings and comments so brackets inside them cannot
    # unbalance a section scan.
    code_source = re.sub(r'"(?:\\.|[^"\\])*"', '""', source)
    code_source = re.sub(r"//[^\n]*", "", code_source)
    tree_mentions = list(re.finditer(r"CraftTree\.Type\.(\w+)", code_source))
    for index, mention in enumerate(tree_mentions):
        limit = (
            tree_mentions[index + 1].start()
            if index + 1 < len(tree_mentions)
            else len(code_source)
        )
        # A menu section is one statement: a dictionary entry or a
        # switch-case return. Stop at its closing semicolon or brace
        # so dictionaries declared later in the file (categories,
        # groups, blacklist) are never attributed to the last menu.
        depth = 0
        opened = False
        end = limit
        for position in range(mention.end(), limit):
            char = code_source[position]
            if char in "([{":
                depth += 1
                opened = True
            elif char in ")]}":
                depth -= 1
                if depth < 0:
                    end = position
                    break
            elif char == ";" and opened and depth <= 0:
                end = position
                break
        section = code_source[mention.end() : end]
        for tech in re.findall(r"TechType\.(\w+)", section):
            if tech != mention[1]:
                menus.setdefault(tech, [])
                if mention[1] not in menus[tech]:
                    menus[tech].append(mention[1])
    menus = {tech: sorted(names) for tech, names in menus.items() if names}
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
                **({"menus": menus.get(name, [])} if menus else {}),
            )
        )
    counts = Counter(item["name"].casefold() for item in result)
    # Keep meaningful current variants, but disambiguate duplicate deprecated forms.
    for item in result:
        if counts[item["name"].casefold()] > 1 and item["legacy"]:
            item["name"] += " (" + item["tech_type"] + ", legacy)"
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
