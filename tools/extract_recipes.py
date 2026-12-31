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
def extract(tech_data, enum_path, craft_data, language, craft_tree=None):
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
    # Authored group/category/order: CraftData's groups dictionary
    # is ordered group -> category -> tech list, and that order is
    # the game's presentation order. Scan the token stream in
    # source order; the first group/category a tech appears under
    # wins, so later dictionaries (categories, blacklist) cannot
    # reassign it.
    groups = {}
    authored_index = {}
    current_group = None
    current_category = None
    for kind, name in re.findall(
        r"Tech(Group|Category|Type)\.(\w+)", category_source
    ):
        if kind == "Group":
            current_group = pretty_category(name)
            current_category = None
        elif kind == "Category":
            current_category = pretty_category(name)
        elif current_group and name not in groups:
            groups[name] = current_group
            authored_index[name] = len(authored_index)
            categories.setdefault(name, current_category or categories.get(name, "Crafted items"))
    # Crafting-menu membership is separate evidence from the category
    # map: cut recipes keep their category after they are removed from
    # every crafting menu, while current station upgrades (which often
    # have no blueprint route of their own) remain listed in their
    # station's craft tree. The trees do not live in CraftData: they
    # are scheme methods in the decompiled CraftTree type, and only
    # the schemes its Initialize actually instantiates are menus the
    # game can open (a scheme method nothing instantiates is dead
    # code, however complete it looks). Membership is the TechTypes
    # on TreeAction.Craft nodes in each instantiated scheme. When no
    # instantiated scheme is recognised, fall back to CraftTree.Type
    # sections in either source, whose shape varies (switch cases,
    # dictionary assignments, builder calls): membership is every
    # TechType named in the section's statement. No menus found at
    # all means the shape was not recognised: omit the field entirely
    # so reachability treats menu evidence as unknown, not absent.
    tree_path = (
        Path(craft_tree)
        if craft_tree
        else Path(craft_data).with_name("CraftTree.cs")
    )
    tree_source = (
        tree_path.read_text(encoding="utf-8-sig") if tree_path.is_file() else ""
    )
    menus = {}
    menu_paths = {}
    menu_node_ids = {}
    menu_index = {}

    def add_menu(tech, menu):
        if tech and tech != menu:
            menus.setdefault(tech, [])
            if menu not in menus[tech]:
                menus[tech].append(menu)


    def split_args(text):
        args, depth, start, quoted, escaped = [], 0, 0, False, False
        for index, char in enumerate(text):
            if quoted:
                if escaped:
                    escaped = False
                elif char == "\\":
                    escaped = True
                elif char == '"':
                    quoted = False
            elif char == '"':
                quoted = True
            elif char in "([{":
                depth += 1
            elif char in ")]}":
                depth -= 1
            elif char == "," and depth == 0:
                args.append(text[start:index].strip())
                start = index + 1
        if text[start:].strip():
            args.append(text[start:].strip())
        return args

    def balanced_end(text, opening):
        depth, quoted, escaped = 0, False, False
        for index in range(opening, len(text)):
            char = text[index]
            if quoted:
                if escaped:
                    escaped = False
                elif char == "\\":
                    escaped = True
                elif char == '"':
                    quoted = False
            elif char == '"':
                quoted = True
            elif char in "([{":
                depth += 1
            elif char in ")]}":
                depth -= 1
                if depth == 0:
                    return index + 1
        return len(text)

    def parse_craft_node(text, position):
        match = re.match(r"new\s+CraftNode\s*\(", text[position:])
        if not match:
            return None, position
        opening = position + match.end() - 1
        end = balanced_end(text, opening)
        args = split_args(text[opening + 1 : end - 1])
        label = None
        action = None
        tech = None
        for arg in args:
            string = re.fullmatch(r'"((?:\\.|[^"\\])*)"', arg)
            if string and label is None:
                label = bytes(string[1], "utf-8").decode("unicode_escape")
            action_match = re.fullmatch(r"TreeAction\.(\w+)", arg)
            if action_match:
                action = action_match[1]
            tech_match = re.fullmatch(r"TechType\.(\w+)", arg)
            if tech_match:
                tech = tech_match[1]
        node = {"label": label, "action": action, "tech": tech, "children": []}
        position = end
        while True:
            add = re.match(r"\s*\.\s*AddNode\s*\(", text[position:])
            if not add:
                break
            opening = position + add.end() - 1
            end = balanced_end(text, opening)
            inner = text[opening + 1 : end - 1]
            for child_arg in split_args(inner):
                child, _ = parse_craft_node(child_arg, 0)
                if child:
                    node["children"].append(child)
            position = end
        return node, position

    def display_label(label):
        if not label:
            return None
        return lang.get(label, pretty_category(label))

    def record_menu_path(menu, root):
        menu_label = display_label(menu)
        def walk(node, ancestors):
            label = display_label(node["label"])
            if node["action"] == "Craft" and node["tech"]:
                path = [menu_label] + ancestors
                paths = menu_paths.setdefault(node["tech"], [])
                if path not in paths:
                    paths.append(path)
                # Node ids are the stable menu identity and can
                # differ from the TechType name; keep them, with
                # the authored menu order of first appearance.
                if node["label"]:
                    ids = menu_node_ids.setdefault(node["tech"], [])
                    if node["label"] not in ids:
                        ids.append(node["label"])
                menu_index.setdefault(node["tech"], len(menu_index))
            child_ancestors = ancestors
            if node["action"] == "Expand" and label and label != "Root":
                child_ancestors = ancestors + [label]
            for child in node["children"]:
                walk(child, child_ancestors)
        if root:
            walk(root, [])

    # Blank comments so brackets inside them cannot unbalance a scan.
    # Strings stay: the instantiated tree's id is a string literal.
    tree_code = re.sub(r"//[^\n]*", "", tree_source)
    schemes = {}
    for match in re.finditer(
        r"CraftNode\s+(\w+)\s*\([^)]*\)\s*\{", tree_code
    ):
        depth = 1
        position = match.end()
        while position < len(tree_code) and depth:
            if tree_code[position] == "{":
                depth += 1
            elif tree_code[position] == "}":
                depth -= 1
            position += 1
        schemes[match[1]] = tree_code[match.end() : position]
    for menu, scheme, argument in re.findall(
        r'new CraftTree\(\s*"([^"]+)"\s*,\s*(\w+)\s*\(\s*(?:TechType\.(\w+)\s*)?\)\s*\)',
        tree_code,
    ):
        body = schemes.get(scheme, "")
        # A scheme can delegate wholesale to another (Below
        # Zero's Seatruck fabricator returns the Fabricator
        # scheme): follow it, keeping this station's identity so
        # its items are not silently only Fabricator items.
        seen_schemes = {scheme}
        while True:
            delegate = re.fullmatch(
                r"\s*return\s+(\w+)\s*\(\s*\)\s*;\s*\}?\s*", body
            )
            if not delegate or delegate[1] in seen_schemes:
                break
            seen_schemes.add(delegate[1])
            body = schemes.get(delegate[1], "")
        if scheme == "SeaTruckFabricatorScheme":
            # The tree id is plain "Fabricator"; the station is
            # the Seatruck fabricator module.
            menu = "SeatruckFabricator"
        for tech in re.findall(r"TreeAction\.Craft\s*,\s*TechType\.(\w+)", body):
            add_menu(tech, menu)
        root_match = re.search(r"return\s+(new\s+CraftNode\s*\()", body)
        if root_match:
            root, _ = parse_craft_node(body, root_match.start(1))
            record_menu_path(menu, root)
        if argument:
            # Parameterised scheme (Below Zero's Precursor part
            # fabricators): the crafted TechType is the argument,
            # named nowhere in the scheme body as a literal.
            add_menu(argument, menu)
            paths = menu_paths.setdefault(argument, [])
            path = [display_label(menu)]
            if path not in paths:
                paths.append(path)
            menu_index.setdefault(argument, len(menu_index))
    if not menus:
        # Blank strings too: a section scan must not be unbalanced
        # by brackets inside a literal.
        code_source = re.sub(r'"(?:\\.|[^"\\])*"', '""', source + "\n" + tree_source)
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
            # Prefer explicit Craft nodes; only when a section has
            # none fall back to every TechType it names.
            craft_techs = re.findall(r"TreeAction\.Craft\s*,\s*TechType\.(\w+)", section)
            for tech in craft_techs or re.findall(r"TechType\.(\w+)", section):
                add_menu(tech, mention[1])
    menu_paths_approximate = bool(menus) and not menu_paths
    menus = {tech: sorted(names) for tech, names in menus.items() if names}
    if menus and not menu_paths:
        menu_paths = {
            tech: [[display_label(menu)] for menu in names]
            for tech, names in menus.items()
        }
        menu_node_ids = {
            tech: list(names) for tech, names in menus.items()
        }
    recipes = {}
    for entry in entries:
        ingredients = [
            i
            for i in entry.get("ingredients", [])
            if i.get("techType", 0) and i.get("amount", 0) > 0
        ]
        # TechData can outlive a TechType. A recipe naming a type
        # the enum no longer has cannot be catalogued at all, but a
        # known recipe with an unknown ingredient, or an authored
        # craftAmount below 1, is kept and flagged with the reason
        # instead of vanishing or aborting the whole import: the
        # game returns those values verbatim. A linked item naming
        # an unknown type is simply never spawned.
        if ingredients and entry["techType"] in enum:
            name = enum[entry["techType"]]
            issue = None
            unknown = [i["techType"] for i in ingredients if i["techType"] not in enum]
            if unknown:
                issue = "unknown-ingredient"
                print(f"WARNING recipe {name} has unknown ingredients {unknown}")
            elif entry.get("craftAmount", 1) < 1:
                issue = "invalid-output"
            recipes[name] = dict(
                output=entry.get("craftAmount", 1),
                ingredients=[
                    (enum[i["techType"]], i["amount"])
                    for i in ingredients
                    if i["techType"] in enum
                ],
                linked=[
                    enum[i]
                    for i in entry.get("linkedItems", [])
                    if i in enum and enum[i] != "None"
                ],
                craft_time=entry.get("craftTime"),
                issue=issue,
            )
        elif ingredients:
            print(f"WARNING recipe for unknown TechType {entry['techType']} skipped")

    # Cyclic legacy recipes cannot be expanded into raw materials. Derive exclusions
    # from this installation's graph rather than maintaining a game-data blacklist.
    # A recipe is excluded when it can reach a cycle: it is in a
    # strongly connected component of more than one recipe, depends
    # on itself, or (transitively) depends on such a recipe. Kosaraju
    # keeps this linear where a per-recipe path search re-walks every
    # shared ingredient subtree.
    graph = {
        name: [child for child, _ in recipe["ingredients"] if child in recipes]
        for name, recipe in recipes.items()
    }
    visited = set()
    finish_order = []
    for root in graph:
        if root in visited:
            continue
        stack = [(root, iter(graph[root]))]
        visited.add(root)
        while stack:
            node, children = stack[-1]
            child = next(children, None)
            if child is None:
                finish_order.append(node)
                stack.pop()
            elif child not in visited:
                visited.add(child)
                stack.append((child, iter(graph[child])))
    reverse = {name: [] for name in graph}
    for name, children in graph.items():
        for child in children:
            reverse[child].append(name)
    cyclic = set()
    assigned = set()
    for root in reversed(finish_order):
        if root in assigned:
            continue
        component = []
        stack = [root]
        assigned.add(root)
        while stack:
            node = stack.pop()
            component.append(node)
            for parent in reverse[node]:
                if parent not in assigned:
                    assigned.add(parent)
                    stack.append(parent)
        if len(component) > 1 or component[0] in graph[component[0]]:
            cyclic.update(component)
    # Everything that depends on a cyclic recipe reaches the cycle.
    stack = list(cyclic)
    while stack:
        node = stack.pop()
        for parent in reverse[node]:
            if parent not in cyclic:
                cyclic.add(parent)
                stack.append(parent)
    # Cyclic recipes stay in the catalogue, flagged: absence would
    # read as "no recipe exists". The crafting model treats a
    # flagged recipe as unexpandable rather than recursing.
    for name in cyclic:
        recipes[name]["issue"] = recipes[name].get("issue") or "cyclic"
    needed = set(recipes)
    for recipe in recipes.values():
        needed.update(name for name, _ in recipe["ingredients"])
        # Linked outputs are catalogue items too: a linked item
        # with no recipe and no other use must still exist for
        # spare/linked reuse to credit.
        needed.update(recipe["linked"])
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
    for name in sorted(
        needed,
        key=lambda n: (
            authored_index.get(n, menu_index.get(n, len(authored_index) + len(menu_index))),
            n.casefold(),
        ),
    ):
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
                # Legacy means no CraftData category, or on the
                # blacklist. A station-menu listing does not keep a
                # blacklisted recipe current: cut recipes stay in
                # CraftTree schemes after their unlock route is
                # removed, and treating them as current let them
                # rescue each other as ingredient uses. Grouped is
                # separate: most grouped techs are Builder pieces
                # with a category, and stay current.
                legacy=bool(
                    recipe and (name not in categories or name in blacklist)
                ),
                blacklisted=name in blacklist,
                grouped=name in groups,
                station_craftable=name in menus,
                **({"group": groups[name]} if name in groups else {}),
                **(
                    {"authored_index": authored_index[name]}
                    if name in authored_index
                    else {}
                ),
                **(
                    {"menu_index": menu_index[name]}
                    if name in menu_index
                    else {}
                ),
                **(
                    {"menu_node_ids": menu_node_ids[name]}
                    if name in menu_node_ids
                    else {}
                ),
                **(
                    {"craft_time": recipe["craft_time"]}
                    if recipe and recipe.get("craft_time") is not None
                    else {}
                ),
                **(
                    {"recipe_issue": recipe["issue"]}
                    if recipe and recipe.get("issue")
                    else {}
                ),
                **(
                    {
                        "menus": menus.get(name, []),
                        "menu_paths": menu_paths.get(name, []),
                        **(
                            {"menu_paths_approximate": True}
                            if menu_paths_approximate
                            else {}
                        ),
                    }
                    if menus
                    else {}
                ),
            )
        )
    counts = Counter(item["name"].casefold() for item in result)
    # Keep meaningful current variants, but disambiguate duplicate deprecated forms.
    for item in result:
        if counts[item["name"].casefold()] > 1:
            # Duplicate display names stay distinguishable even
            # when neither recipe is legacy under the current
            # blacklist/menu definition.
            suffix = ", legacy" if item["legacy"] else ""
            item["name"] += " (" + item["tech_type"] + suffix + ")"
    seen_ids = {}
    for item in result:
        if item["id"] in seen_ids:
            suffix = re.sub(r"(?<=[a-z0-9])(?=[A-Z])", "_", item["tech_type"]).lower()
            item["id"] = f"{item['id']}_{suffix}"
            print(f"WARNING recipe id collision disambiguated: {item['id']}")
        seen_ids[item["id"]] = item["tech_type"]
    if len(seen_ids) != len(result):
        raise ValueError("Colliding recipe IDs")
    # Output below 1 is flagged per recipe (recipe_issue), not a
    # whole-import failure.
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("tech-data", "enum", "craft-data", "language", "output"):
        parser.add_argument("--" + name, type=Path, required=True)
    parser.add_argument("--craft-tree", type=Path)
    args = parser.parse_args()
    result = extract(
        args.tech_data, args.enum, args.craft_data, args.language, args.craft_tree
    )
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
