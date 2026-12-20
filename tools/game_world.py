"""Selected-world layout, shared by map import stages.

Layer names, biome tags and small-cave groups live in the game
profile (game_profile.py) and are supplied to the GUI through
metadata; this module only resolves the authored world folder and
terrain origin for an installed game.
"""

from pathlib import Path
import json
import os

from game_profile import profile_for_game_root

# Layer slot names written to cave-batches.json. A stable storage
# ABI shared by both games, not user-visible labels.
STORAGE_LAYERS = [
    "islands",
    "surface",
    "jellyshroom",
    "lost-river",
    "ilz",
    "lava-lakes",
]


def world_dir(game):
    profile = profile_for_game_root(game)
    return Path(game) / "StreamingAssets/SNUnmanagedData" / profile.world_folder


def origin(game):
    selected = os.environ.get("ATLAS_WORLD_PROFILE")
    if selected:
        doc = json.loads(Path(selected).read_text(encoding="utf-8-sig"))
        value = doc["origin"]
        if len(value) != 3 or any(not isinstance(v, (int, float)) for v in value):
            raise ValueError("Invalid selected terrain origin")
        return list(value)
    if profile_for_game_root(game).pointer_reference:
        raise ValueError(
            "This game's map import requires the selected scene's terrain transform (ATLAS_WORLD_PROFILE)"
        )
    return [-2048, -3040, -2048]


def bz_small_group(name):
    n = name.lower().replace("_", "")
    if n.startswith("arctickelp") and ("cave" in n or "seamonkeynest" in n):
        return 1
    if n.startswith("twistybridgesdeep"):
        return 2
    if n.startswith("purpleventsdeep"):
        return 3
    if n.startswith(("lilypadsdeep", "deeplilypads")):
        return 4
    if n.startswith("crystalcave"):
        return 5
    if n.startswith("fabricatorcav"):
        return 6
    if n.startswith("glacialbasin") and ("cave" in n or "spypenguin" in n):
        return 7
    if n.startswith("arcticspires") and "cave" in n:
        return 8
    if n.startswith(("eastarctic", "westarctic")) and "cave" in n:
        return 9
    if n.startswith("methaneicecave"):
        return 10
    return 0
