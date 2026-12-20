"""The one SN/BZ capability model shared by the importer and tools.

Every per-game difference that used to be a scattered
``identity == "below-zero"`` name check is a named field here, set
explicitly for every supported game. Resolving an unknown or missing
identity raises instead of silently meaning Subnautica; the only
exception is :func:`legacy_profile`, for data written before game ids
were recorded, where an absent id is the original-game format.

The Rust side mirrors this in ``atlas_core::Capabilities``; keep the
shared fields in step.
"""

from dataclasses import dataclass
from pathlib import Path


@dataclass(frozen=True)
class LayerDefinition:
    """One imported major map layer, as supplied to the GUI in metadata.

    ``storage`` is the stable raster filename (a storage ABI shared by
    both games); ``name`` and the biome-tag matchers are per game, so
    a layer is never labelled or classified with the other game's
    vocabulary.
    """

    id: str
    name: str
    storage: str
    biome_prefixes: tuple = ()
    biome_contains: tuple = ()

    def matches(self, biome_name):
        name = biome_name.lower()
        return any(name.startswith(prefix) for prefix in self.biome_prefixes) or any(
            part in name for part in self.biome_contains
        )

    def as_metadata(self):
        return {
            "id": self.id,
            "name": self.name,
            "storage": self.storage,
            "biome_prefixes": list(self.biome_prefixes),
            "biome_contains": list(self.biome_contains),
        }


# Major-layer ids and raster storage names are the same for every
# game; only names and biome tags differ.
_LAYER_SLOTS = (
    ("land", "depth-islands.bin"),
    ("surface", "depth-surface.bin"),
    ("shallow-caves", "depth-jellyshroom.bin"),
    ("mid-caves", "depth-lost-river.bin"),
    ("deep-caves", "depth-ilz.bin"),
    ("deepest-caves", "depth-lava-lakes.bin"),
)


def _layers(*specs):
    assert len(specs) == len(_LAYER_SLOTS)
    return tuple(
        LayerDefinition(id=slot_id, storage=storage, name=name,
                        biome_prefixes=prefixes, biome_contains=contains)
        for (slot_id, storage), (name, prefixes, contains) in zip(_LAYER_SLOTS, specs)
    )


@dataclass(frozen=True)
class GameProfile:
    id: str
    label: str
    # Authored world folder under SNUnmanagedData.
    world_folder: str
    # Save-slot reading (Saves tab, map Save Data section).
    save_files: bool
    # Experimental 3D world map / placed-object model renders.
    map_3d: bool
    object_renders: bool
    floating_island: bool
    aurora: bool
    lifepod_start: bool
    # Mini2 scanner-mesh terrain source (otherwise full terrain only).
    scanner_terrain: bool
    # PDA/story data must be followed through serialized pointers
    # (below_zero_reference) instead of read from a plain dump.
    pointer_reference: bool
    # Planning/base-planner extraction reads event entries, so those
    # must be prepared first when missing.
    events_before_planning: bool
    # Recover nested ion cubes into the object catalog. Below Zero has
    # ion cubes too, but its nested-prefab layout is unverified, so
    # this stays off there rather than guessing.
    ion_cube_augmentation: bool
    # Map extras branch (lifepod start mask, Aurora, routes) runs.
    map_extras: bool
    # TerrainProbe variant subfolder, when not the default build.
    terrain_probe_subdir: str | None
    # Dump-file prefix of the PDA data component.
    pda_prefix: str
    # Addressables bundle prefixes scanned for event audio.
    event_audio_bundles: tuple
    # Schema types that do not exist in this game, per probe request.
    schema_excluded_event_types: frozenset
    schema_excluded_reference_types: frozenset
    # Placed orange tablet is a dedicated prefab dump in this game.
    dedicated_tablet: bool
    # Extra component types the base-planner probe must decompile.
    base_planner_extra_types: tuple
    # Event-audio world component types exist in this game.
    event_audio_world_types: bool
    # Imported files only this game produces.
    exclusive_files: frozenset
    # Major map layers in storage order, with this game's names/tags.
    layers: tuple
    # Named small-cave groups in group-id order.
    small_cave_names: tuple
    # Small-cave grouping mode passed to the native grouping helper.
    small_cave_grouping: str
    # Batch tag marking the deep Grand Reef small-cave group.
    grand_reef_deep_tag: bool

    def major_layer(self, biome_name):
        """Major-layer index for an authored biome tag, or None.

        Only this game's tags are consulted, so the other game's
        biome names never classify into a layer here.
        """
        for index, layer in enumerate(self.layers):
            if layer.matches(biome_name):
                return index
        return None

    @property
    def is_below_zero(self):
        return self.id == "below-zero"

    def requires_file(self, name):
        """True unless `name` is exclusive to another game."""
        return all(
            name not in other.exclusive_files
            for other in PROFILES.values()
            if other.id != self.id
        )


_SN_EXCLUSIVE = frozenset(
    {
        "lifepod-start-mask.bin",
        "aurora-shape.json",
        "aurora-hazards.json",
        "sea-treader-paths.json",
        "mvb-placement.json",
        "mvb-placement-mask.bin",
    }
)

PROFILES = {
    profile.id: profile
    for profile in (
        GameProfile(
            id="subnautica",
            label="Subnautica",
            world_folder="Build18",
            save_files=True,
            map_3d=True,
            object_renders=True,
            floating_island=True,
            aurora=True,
            lifepod_start=True,
            scanner_terrain=True,
            pointer_reference=False,
            events_before_planning=False,
            ion_cube_augmentation=True,
            map_extras=True,
            terrain_probe_subdir=None,
            pda_prefix="PDAData @",
            event_audio_bundles=(
                "main.unity_",
                "aurora.unity_",
                "essentials.unity_",
                "precursor_prison_eggincubator.prefab_",
                "rocketbase.prefab_",
                "cyclops.unity_",
                "sunbeameventlocalvolume.prefab_",
                "precursor_gun.prefab_",
            ),
            schema_excluded_event_types=frozenset(),
            schema_excluded_reference_types=frozenset(),
            dedicated_tablet=True,
            base_planner_extra_types=(),
            event_audio_world_types=True,
            exclusive_files=_SN_EXCLUSIVE,
            layers=_layers(
                ("Land", (), ()),
                ("Surface", (), ()),
                ("Jellyshroom caves", (), ("jellyshroom",)),
                ("Lost River", (), ("lostriver", "lost-river")),
                ("Inactive Lava Zone", ("ilz",), ("inactivelava",)),
                (
                    "Lava Lakes",
                    ("lava", "alz", "emperor", "prison"),
                    ("activelava", "lava-lakes"),
                ),
            ),
            small_cave_names=(
                "Grand Reef Deep",
                "Sparse Reef Deep",
                "Safe Shallows Caves",
                "Kelp Forest Caves",
                "Grassy Plateaus Caves",
                "Mushroom Forest Caves",
                "Bulb Zone Caves",
                "Underwater Islands Caves",
                "Grand Reef Caves",
                "Sparse Reef Caves",
                "Blood Kelp Caves",
                "Mountains Caves",
                "Mountain Island Caves",
                "Dunes Caves",
                "Sea Treader Caves",
            ),
            small_cave_grouping="subnautica",
            grand_reef_deep_tag=True,
        ),
        GameProfile(
            id="below-zero",
            label="Below Zero",
            world_folder="Expansion",
            save_files=False,
            map_3d=False,
            object_renders=False,
            floating_island=False,
            aurora=False,
            lifepod_start=False,
            scanner_terrain=False,
            pointer_reference=True,
            events_before_planning=True,
            ion_cube_augmentation=False,
            map_extras=False,
            terrain_probe_subdir="below-zero",
            pda_prefix="PDADataV2 @",
            event_audio_bundles=("main.unity_", "essentials.unity_"),
            schema_excluded_event_types=frozenset({"IntroLifepodDirector"}),
            schema_excluded_reference_types=frozenset(
                {"WarperMeleeAttack", "WarperLastTarget"}
            ),
            dedicated_tablet=False,
            base_planner_extra_types=(
                "BaseRechargePlatform",
                "BaseControlRoom",
                "Dockable",
            ),
            event_audio_world_types=False,
            exclusive_files=frozenset(),
            layers=_layers(
                ("Land and ice", (), ()),
                ("Surface", (), ()),
                (
                    "Deep biomes",
                    ("twistybridges_deep", "purplevents_deep", "methaneicecave"),
                    (),
                ),
                ("Deep Lilypads", ("lilypads_deep", "deeplilypads"), ()),
                ("Crystal Caves", ("crystalcave",), ()),
                ("Fabricator Caverns", ("fabricatorcav",), ()),
            ),
            small_cave_names=(
                "Arctic Kelp Caves",
                "Twisty Bridges Deep",
                "Purple Vents Deep",
                "Deep Lilypads",
                "Crystal Caves",
                "Fabricator Caverns",
                "Glacial Basin Caves",
                "Arctic Spires Caves",
                "Iceberg Caves",
                "Methane Ice Caves",
            ),
            small_cave_grouping="generic",
            grand_reef_deep_tag=False,
        ),
    )
}


def profile_for_id(game_id):
    """Profile for a recorded game id; unknown ids fail closed."""
    try:
        return PROFILES[game_id]
    except (KeyError, TypeError):
        raise ValueError(
            f"Unknown game id {game_id!r}; expected one of {sorted(PROFILES)}"
        ) from None


def legacy_profile(game_id):
    """Profile for data that may predate recorded ids.

    A missing/empty id is the legacy original-game format, and only
    that; any other unknown id raises.
    """
    if game_id is None or game_id == "":
        return PROFILES["subnautica"]
    return profile_for_id(game_id)


def profile_for_game_root(root):
    """Profile of an installed game, from its authored world folder."""
    worlds = Path(root) / "StreamingAssets/SNUnmanagedData"
    found = [
        profile
        for profile in PROFILES.values()
        if (worlds / profile.world_folder / "biomeMap.bin").is_file()
    ]
    if len(found) != 1:
        folders = " or ".join(p.world_folder for p in PROFILES.values())
        raise ValueError(f"Expected exactly one supported game world ({folders}).")
    return found[0]


def profile_from_metadata(metadata):
    """Profile recorded in imported metadata (legacy-aware)."""
    return legacy_profile((metadata or {}).get("game_id"))
