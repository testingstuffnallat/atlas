#!/usr/bin/env python3
"""Export the game's Items and Pings SpriteAtlases exactly as SpriteManager resolves them.

AssetStudio handles SpriteAtlas render-data lookup, atlas crop, packing rotation and
Unity's bottom-left texture coordinates. No texture-name guessing is used.
"""

import argparse
import base64
import hashlib
import io
import json
import os
import re
from pathlib import Path
import shutil
import struct
import xml.etree.ElementTree as ET
from PIL import Image
from addressables_catalog import load as load_catalog
from asset_export_cache import ExportCache
from fs_utils import ensure_dir


def atlas_dependencies(catalog, atlas="Items"):
    """Resolve bundled atlas dependencies from Unity Addressables' serialized tables."""
    ids = catalog["m_InternalIds"]
    entries = base64.b64decode(catalog["m_EntryDataString"])
    buckets = base64.b64decode(catalog["m_BucketDataString"])
    count = struct.unpack_from("<i", entries)[0]
    if count < 0 or len(entries) != 4 + count * 28:
        raise ValueError("Invalid Addressables entry table")
    rows = [struct.unpack_from("<7i", entries, 4 + i * 28) for i in range(count)]
    bucket_count = struct.unpack_from("<i", buckets)[0]
    links, offset = [], 4
    for _ in range(bucket_count):
        _, length = struct.unpack_from("<2i", buckets, offset)
        if length < 0 or offset + 8 + 4 * length > len(buckets):
            raise ValueError("Invalid Addressables bucket")
        links.append(struct.unpack_from("<" + str(length) + "i", buckets, offset + 8))
        offset += 8 + 4 * length
    matches = [
        row
        for row in rows
        if ids[row[0]].lower().endswith("/" + atlas.lower() + ".spriteatlas")
    ]
    if len(matches) != 1:
        raise ValueError(f"Expected one {atlas} SpriteAtlas catalog entry")
    dep = matches[0][2]
    if not 0 <= dep < len(links):
        raise ValueError(f"{atlas} atlas has no dependency bucket")
    result = []
    for index in links[dep]:
        name = Path(ids[rows[index][0]]).name
        if not name.endswith(".bundle") or name in (".", ".."):
            raise ValueError("Atlas dependency is not a bundle")
        result.append(name)
    return sorted(set(result))


def sprite_index(folder, dumps=None, atlas="Items"):
    result = {}
    for asset in ET.parse(folder / "assets.xml").getroot().findall("Asset"):
        if asset.findtext("Type") != "Sprite":
            continue
        # Match the atlas identity used by SpriteManager, never a same-name
        # decoration or encyclopedia Sprite from a different atlas.
        name, path_id = asset.findtext("Name"), asset.findtext("PathID")
        if dumps is None:
            belongs = asset.findtext("Container", "").lower().endswith(
                "/" + atlas.lower() + ".spriteatlas"
            )
        else:
            sprite = json.loads(
                (dumps / f"{name} @{path_id}.txt").read_text(encoding="utf-8-sig")
            )
            belongs = [str(tag).casefold() for tag in sprite.get("m_AtlasTags") or []] == [atlas.casefold()]
        if not belongs:
            continue
        if not name or not path_id or "/" in name or "\\" in name:
            raise ValueError("Invalid Sprite identity")
        key = name.casefold()
        if key in result:
            raise ValueError(f"Ambiguous {atlas} Sprite: " + name)
        result[key] = folder / f"{name} @{path_id}.png"
    if not result:
        raise ValueError(f"No {atlas} SpriteAtlas sprites exported")
    return result


def missing_recipe_icons(recipes, index):
    """Recipe TechTypes absent from the owned icon index.

    Recipes are an immutable input: icon links live only in
    crafting-icons.json and are joined by consumers at load time.
    """
    return [
        item["tech_type"]
        for item in recipes
        if item["tech_type"].casefold() not in index
    ]

def export_atlas_icons(exported, output, dumps=None, atlas="Items", folder_name="crafting-icons", index_name="crafting-icons.json"):
    """Keep every exact Items sprite, including raw food, seeds and cuttings.

    Recipe membership is not an icon inventory: most uncooked foods and planting
    materials are never crafted. The same game atlas serves those items too.
    """
    index = sprite_index(exported, dumps, atlas)
    destination = output / folder_name
    ensure_dir(destination, parents=True, exist_ok=True)
    result = {}
    for source in index.values():
        if not source.is_file():
            raise ValueError("Sprite PNG missing: " + str(source))
        with Image.open(source) as image:
            if image.format != "PNG" or max(image.size) > 2048 or min(image.size) < 1:
                raise ValueError("Invalid exported icon")
            pixels = image.convert("RGBA")
            if pixels.getbbox() is None:
                continue
            name = hashlib.sha256(source.read_bytes()).hexdigest() + ".png"
            pixels.save(destination / name)
        tech = source.stem.rsplit(" @", 1)[0]
        result[tech.casefold()] = folder_name + "/" + name
    (output / index_name).write_text(
        json.dumps(result, ensure_ascii=False, indent=2) + "\n", encoding="utf-8"
    )
    return result


# PingType enum values are save data; the 11-19 gap is part of the
# format. SpriteManager looks up the exact enum name in the Pings
# atlas (case-insensitive dictionary), so no other sprite name is
# ever substituted. Base, Sunbeam and ControlRoom are included only
# when the shipped atlas actually contains their sprite:
# SpriteManager returns null for a missing ping sprite, so those
# types are optional rather than import failures.
PING_TYPES = {
    "Lifepod": 1,
    "Seamoth": 2,
    "Cyclops": 3,
    "Exosuit": 4,
    "Rocket": 5,
    "Beacon": 6,
    "Signal": 7,
    "MapRoomCamera": 8,
    "Sunbeam": 9,
    "Base": 10,
    "ControlRoom": 20,
}
REQUIRED_PING_TYPES = (
    "Lifepod", "Seamoth", "Cyclops", "Exosuit", "Rocket", "Beacon",
    "Signal", "MapRoomCamera",
)
OPTIONAL_PING_TYPES = ("Sunbeam", "Base", "ControlRoom")


def export_ping_icons(exported, output, dumps=None):
    """Export exact Pings-atlas sprites, full rect and alpha preserved.

    No colour is baked in: the map tints by the saved PDA colour.
    Missing, ambiguous or fully transparent required sprites fail
    loudly; optional types are reported in ``missing_optional``.
    """
    index = sprite_index(exported, dumps, "Pings")
    destination = output / "ping-icons"
    ensure_dir(destination, parents=True, exist_ok=True)
    icons = {}
    missing_optional = []
    for ping_type, value in PING_TYPES.items():
        source = index.get(ping_type.casefold())
        if source is None:
            if ping_type in OPTIONAL_PING_TYPES:
                missing_optional.append(ping_type)
                continue
            raise ValueError("Missing Pings SpriteAtlas sprite: " + ping_type)
        if not source.is_file():
            raise ValueError("Sprite PNG missing: " + str(source))
        with Image.open(source) as image:
            if image.format != "PNG" or max(image.size) > 2048 or min(image.size) < 1:
                raise ValueError("Invalid exported ping icon: " + ping_type)
            pixels = image.convert("RGBA")
            if pixels.getbbox() is None:
                raise ValueError("Transparent Pings SpriteAtlas sprite: " + ping_type)
            buffer = io.BytesIO()
            pixels.save(buffer, format="PNG")
            data = buffer.getvalue()
            width, height = pixels.size
        name = hashlib.sha256(data).hexdigest() + ".png"
        (destination / name).write_bytes(data)
        icons[ping_type] = {
            "value": value,
            "file": "ping-icons/" + name,
            "width": width,
            "height": height,
            "sprite": source.stem.rsplit(" @", 1)[0],
        }
    document = {"version": 1, "icons": icons, "missing_optional": missing_optional}
    (output / "ping-icons.json").write_text(
        json.dumps(document, ensure_ascii=False, indent=2) + "\n", encoding="utf-8"
    )
    return document


def atlas_names(catalog):
    """Every Addressables SpriteAtlas, discovered from the catalog itself."""
    names = []
    for value in catalog["m_InternalIds"]:
        name = Path(value).name
        if name.lower().endswith(".spriteatlas"):
            names.append(name[: -len(".spriteatlas")])
    return sorted(set(names), key=str.casefold)


def _normalised(name):
    return re.sub(r"[^a-z0-9]+", "", name.casefold())


# Exact authored sprite names, verified against SN/BZ inventories:
# PDA/Databox/Scanner/Fragment/Radio are TechTypes (Items atlas),
# unknown is the Default atlas sprite, Hand matches IconType.Hand.
# No generic Blueprint sprite exists in either catalog, so compound
# intentionally has no entry: the UI shows each required blueprint's
# own unlock icon instead, and no drawn substitute is used. Substring
# matching previously selected ScrollHandle for hand and SignBlueprint
# for compound, so it is not used.
# Global-search PDA destination icons are proven from game code:
# uGUI_PDA.SetTabs loads SpriteManager.Get(Group.Tab, $"Tab{item}")
# for each PDATab, Group.Tab is the Tabs atlas, Blueprints is
# PDATab.Journal and Encyclopedia is PDATab.Encyclopedia. There is
# no TabBlueprints/TabDatabank sprite; label-derived candidates
# silently yielded nothing in a real import. The voice-log entry
# icon (PDAData.defaultLogIcon) and the HUD food icon are
# scene/asset-authored with no code-visible sprite name, so those
# keys are absent and global search leaves the slot empty rather
# than substituting the TabLog tab icon or a guessed food sprite.
UI_ICON_NAMES = {
    "default": ("pda",),
    "fragment-scan": ("fragment",),
    "object-scan": ("scanner",),
    "data-box": ("databox",),
    "hand": ("hand",),
    "event": ("radio",),
    "other": ("unknown",),
    "blueprints": ("tabjournal",),
    "databank": ("tabencyclopedia",),
}
UI_ICON_ATLAS = {
    "default": "items", "fragment-scan": "items", "object-scan": "items",
    "data-box": "items", "event": "items", "other": "default",
    "blueprints": "tabs", "databank": "tabs",
}
# Keys whose sprite the game code guarantees; absence means the
# staged export missed the Tabs atlas, so fail instead of
# silently shipping empty destination slots.
UI_ICON_REQUIRED = ("blueprints", "databank")


def export_ui_icons(exported, output, dumps=None):
    """Resolve blueprint-source symbols by exact sprite name.

    Atlas membership from the asset list Container (or dump m_AtlasTags
    when present) breaks same-name ties; an exact name in the wrong
    atlas is still accepted only if no preferred-atlas sprite exists.
    """
    candidates = []
    for asset in ET.parse(exported / "assets.xml").getroot().findall("Asset"):
        if asset.findtext("Type") != "Sprite":
            continue
        name, path_id = asset.findtext("Name"), asset.findtext("PathID")
        if not name or not path_id or "/" in name or "\\" in name:
            continue
        source = exported / f"{name} @{path_id}.png"
        if not source.is_file():
            continue
        container = asset.findtext("Container", "").casefold()
        atlas = container.rsplit("/", 1)[-1].removesuffix(".spriteatlas")
        if dumps is not None:
            dump = dumps / f"{name} @{path_id}.txt"
            if dump.is_file():
                try:
                    tags = json.loads(dump.read_text(encoding="utf-8-sig")).get("m_AtlasTags") or []
                except Exception:
                    tags = []
                if tags:
                    atlas = str(tags[0]).casefold()
        candidates.append((name, source, atlas))
    destination = output / "crafting-icons"
    ensure_dir(destination, parents=True, exist_ok=True)
    result, chosen = {}, {}
    for key, names in UI_ICON_NAMES.items():
        strict_atlas = key in UI_ICON_REQUIRED
        ranked = sorted(
            (0 if atlas == UI_ICON_ATLAS.get(key) else 1, rank, name.casefold(), name, source)
            for name, source, atlas in candidates
            for rank, wanted in enumerate(names)
            if _normalised(name) == wanted
            and (not strict_atlas or atlas == UI_ICON_ATLAS[key])
        )
        for _pref, _rank, _folded, name, source in ranked:
            try:
                with Image.open(source) as image:
                    if image.format != "PNG" or max(image.size) > 2048 or min(image.size) < 1:
                        continue
                    pixels = image.convert("RGBA")
                    if pixels.getbbox() is None:
                        continue
                    pixels = pixels.crop(pixels.getbbox())
                    buffer = io.BytesIO()
                    pixels.save(buffer, format="PNG")
                    data = buffer.getvalue()
                    file_name = hashlib.sha256(data).hexdigest() + ".png"
                    (destination / file_name).write_bytes(data)
            except Exception:
                continue
            result[f"__ui__/{key}"] = "crafting-icons/" + file_name
            chosen[key] = name
            break
    missing = [key for key in UI_ICON_REQUIRED if key not in chosen]
    if missing:
        raise ValueError(
            "Missing code-guaranteed PDA tab sprite(s) in Tabs atlas: "
            + ", ".join(UI_ICON_NAMES[key][0] for key in missing)
        )
    return result, chosen



def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--mode", choices=("crafting", "pings"), default="crafting")
    for name in ["game", "tool-config", "output", "work"]:
        p.add_argument("--" + name, type=Path, required=True)
    p.add_argument("--recipes", type=Path)
    a = p.parse_args()
    config = json.loads(a.tool_config.read_text(encoding="utf-8-sig"))
    aa = a.game / "StreamingAssets/aa"
    catalog = load_catalog(aa / "catalog.json")
    atlases = ["Pings"] if a.mode == "pings" else atlas_names(catalog)
    names = sorted({bundle for atlas in atlases for bundle in atlas_dependencies(catalog, atlas)})
    stages = a.work / "bundles"
    exported = a.work / "sprites"
    ensure_dir(stages, parents=True, exist_ok=True)
    # An isolated dependency set prevents unrelated same-name sprites being loaded.
    for old in stages.glob("*.bundle"):
        old.unlink()
    for name in names:
        files = list(aa.glob("Standalone*/" + name))
        if len(files) != 1:
            raise ValueError("Missing or ambiguous atlas dependency: " + name)
        shutil.copy2(files[0], stages / name)
    # UI sprites (PDA, hand cursor and friends) may live outside the
    # Addressables atlases, in the main resources file. Stage it by
    # hard link where possible so no large copy is made.
    companions = () if a.mode == "pings" else (
        "resources.assets", "resources.assets.resS",
        "globalgamemanagers.assets", "sharedassets0.assets",
        "sharedassets0.assets.resS",
    )
    for companion in companions:
        source_file = a.game / companion
        staged = stages / companion
        staged.unlink(missing_ok=True)
        if source_file.is_file():
            try:
                os.link(source_file, staged)
            except OSError:
                shutil.copy2(source_file, staged)
    # Sprite PNGs and sprite dumps are two AssetStudio modes over the same
    # staged bundles, so one process cannot produce both; the dump pass is
    # what distinguishes Items-atlas members (m_AtlasTags) from same-name
    # sprites in the duplicate-assets bundle, so it cannot be dropped for
    # the asset list's Container field.  Route both passes through the
    # shared export cache instead: they key on the same staged-bundle
    # fingerprint (copy2 preserves bundle size/mtime), and the cache root
    # beside the work folder is the importer's asset-export-cache when run
    # from the importer, so a reimport of the same game version reuses both
    # 587-asset exports instead of rerunning them.  Materialisation also
    # replaces the destination folders, so stale sprites from a previous
    # game version cannot leak into the index.
    cache = ExportCache(
        a.work.parent / "asset-export-cache",
        config["dotnet"],
        config["assetstudio"],
        a.game / "Managed",
    )
    cache.export(
        stages,
        exported,
        [
            "-t",
            "sprite",
            "-f",
            "assetName_pathID",
            "-g",
            "none",
            "-r",
            "--export-asset-list",
            "xml",
        ],
    )
    dumps = a.work / "sprite-data"
    cache.export(
        stages,
        dumps,
        [
            "-m",
            "dump",
            "-t",
            "sprite",
            "-f",
            "assetName_pathID",
            "-g",
            "none",
            "-r",
        ],
    )
    if a.mode == "pings":
        document = export_ping_icons(exported, a.output, dumps)
        print(json.dumps(dict(
            event="ping-icons",
            icons=len(document["icons"]),
            missing_optional=document["missing_optional"],
        )))
        return
    if a.recipes is None:
        raise ValueError("--recipes is required for crafting icons")
    recipes = json.loads(a.recipes.read_text(encoding="utf-8-sig"))
    all_icons = export_atlas_icons(exported, a.output, dumps)
    missing = missing_recipe_icons(recipes, all_icons)
    # Keep canonical recipe keys for existing consumers; the full atlas also
    # exposes case-folded keys, as SpriteManager does for TechType names.
    all_icons.update(
        {
            item["tech_type"]: all_icons[item["tech_type"].casefold()]
            for item in recipes
            if item["tech_type"].casefold() in all_icons
        }
    )
    ui_icons, ui_chosen = export_ui_icons(exported, a.output, dumps)
    all_icons.update(ui_icons)
    (a.output / "crafting-icons.json").write_text(
        json.dumps(all_icons, ensure_ascii=False, indent=2) + "\n", encoding="utf-8"
    )
    if len(missing) == len(recipes):
        raise ValueError("No recipe icons matched the game Items atlas")
    print(
        json.dumps(
            dict(
                event="crafting-icons",
                icons=len(all_icons),
                recipe_icons=len(recipes) - len(missing),
                missing=missing,
                ui_icons=ui_chosen,
            )
        )
    )


if __name__ == "__main__":
    main()
