"""Overall progress across top-level extraction scripts, separate from asset work.

A script may run its own workers; their fine-grained progress stays in the lower
bar. Reused terrain scripts count as completed cached stages. Native asset reads
and final activation remain visible in the existing operation bar.
"""

import threading
import time

WORLD = [
    "extract_world.py",
    "extract_cave_batches.py",
    "prepare_overlay_sites.py",
    "prepare_ion_cubes.py",
    "extract_overlay_sites.py",
    "prepare_placeholder_census.py",
    "augment_object_catalog.py",
    "augment_placeholder_objects.py",
    "prepare_object_capabilities.py",
    "extract_tech_info.py",
    "augment_ion_cubes.py",
    "extract_object_capabilities.py",
    "build_entity_identifiers.py",
    "build_catalog.py",
]
# Scripts that only run when the game supports ion-cube augmentation;
# counting them for other games skewed progress and ETA.
ION_SCRIPTS = {"prepare_ion_cubes.py", "augment_ion_cubes.py"}


def world_scripts(profile):
    if profile.ion_cube_augmentation:
        return list(WORLD)
    return [name for name in WORLD if name not in ION_SCRIPTS]


def terrain(source, mesh_only=False):
    return (["extract_full_terrain.py"] if source == "full" else []) + (
        [] if mesh_only else ["build_small_caves.py"]
    )


def plan(args, profile):
    """Script plan for one game profile (required, never defaulted).

    The profile decides which catalog parts and game-specific scripts
    run, so progress/ETA match the import that will actually happen.
    """
    from data_sections import selected

    if isinstance(profile, str):
        from game_profile import profile_for_id

        profile = profile_for_id(profile)

    def addon(key, source=None, skip_textures=False):
        source = source or getattr(args, "terrain_source", "mini2")
        try:
            parts = selected(key, profile)
        except ValueError:
            # Unavailable for this game; execution validates and
            # reports it, the plan simply does not count it.
            return []
        ids = {p["key"] for p in parts}
        result = []
        if key == "map":
            ids -= {"aurora-models", "base-models", "object-models"}
        if skip_textures:
            ids.discard("terrain-colours")
        if any(p["group"] == "Map" for p in parts) and key != "terrain-colours":
            if key in ("terrain", "mesh3d"):
                result += terrain(source, key == "mesh3d")
            elif key == "world_features":
                result += ["extract_world_features.py"]
            elif key == "lifepod":
                result += ["extract_startmask.py"]
            elif key == "aurora":
                result += ["extract_aurora_shape.py", "extract_aurora_hazards.py"]
            elif key in ("sea-treader", "vehicle-bay"):
                result += ["extract_routes_placement.py"]
            elif key in ("world", "sites", "item-data"):
                result += world_scripts(profile)
            elif key not in (
                "aurora-models",
                "base-models",
                "object-models",
                "unfinished",
            ):
                result += (
                    world_scripts(profile)
                    + terrain(source)
                    + (["extract_startmask.py"] if profile.lifepod_start else [])
                    + (
                        ["extract_aurora_shape.py", "extract_aurora_hazards.py"]
                        if profile.aurora
                        else []
                    )
                    + (
                        ["extract_routes_placement.py"]
                        if profile.map_extras
                        else []
                    )
                    + ["extract_world_features.py"]
                )
        if "planning" in ids:
            result += ["extract_planning.py", "extract_commands.py"]
        if "fragment-models" in ids:
            result += ["extract_fragment_models.py"]
        if "base-planner" in ids:
            result += ["extract_base_planner.py"]
        if "aurora-models" in ids:
            result += ["extract_aurora_models.py"]
        for media in ("base-models", "object-models"):
            if media in ids:
                result += ["extract_structure_models.py"]
        if "terrain-colours" in ids:
            result += ["extract_terrain_colours.py"]
        if ids & {"encyclopedia-entries", "encyclopedia-images"}:
            result += ["extract_encyclopedia.py"]
        if "recipes" in ids:
            result += ["extract_recipes.py"]
        if "icons" in ids:
            result += ["extract_crafting_icons.py"]
        if "event-entries" in ids:
            result += ["extract_events.py"]
        if "audio" in ids:
            result += ["extract_event_audio.py"]
        if "encyclopedia-details" in ids:
            result += [
                "extract_encyclopedia_prefabs.py",
                "extract_encyclopedia_details.py",
            ]
        if "field-guide" in ids:
            result += ["extract_field_guide.py"]
        return result

    if getattr(args, "setup_maps", None) is not None:
        from map_profiles import OPTIONS

        wanted = set(args.setup_maps.split(","))
        maps = [o for o in OPTIONS if o["id"] in wanted]
        textured = set(
            (
                args.setup_textures
                if args.setup_textures is not None
                else args.setup_maps
            ).split(",")
        )
        result = (
            addon("map", maps[0]["source"], maps[0]["id"] not in textured)
            if maps
            else []
        )
        for option in maps[1:]:
            result += terrain(option["source"]) + (
                ["extract_terrain_colours.py"] if option["id"] in textured else []
            )
        extra = set(filter(None, args.setup_sections.split(",")))
        aliases = {
            "encyclopedia": {
                "encyclopedia-entries",
                "encyclopedia-images",
                "encyclopedia-details",
            },
            "crafting": {"recipes", "icons"},
            "events": {"event-entries", "audio"},
        }
        for alias, parts in aliases.items():
            if alias in extra:
                extra.discard(alias)
                extra.update(parts)
        for key in (
            "aurora-models",
            "base-models",
            "object-models",
        ):
            if key in extra:
                result += addon(key)
        if extra & aliases["encyclopedia"]:
            result += addon("encyclopedia")
        if extra & aliases["crafting"]:
            result += addon("crafting")
        if {"event-entries", "audio"} <= extra:
            result += addon("events")
        elif "event-entries" in extra:
            result += addon("event-entries")
        elif "audio" in extra:
            result += addon("audio")
        if "planning" in extra:
            result += addon("planning")
        if "fragment-models" in extra:
            result += addon("fragment-models")
        if "field-guide" in extra:
            result += addon("field-guide")
        if "base-planner" in extra:
            result += addon("base-planner")
        return result
    if getattr(args, "map_profile", None):
        from map_profiles import BY_ID

        options = (
            list(BY_ID.values())
            if args.map_profile == "all"
            else [BY_ID[args.map_profile]]
        )
        return [
            script
            for option in options
            for script in (
                (terrain(option["source"]) if args.profile_part != "textures" else [])
                + (
                    ["extract_terrain_colours.py"]
                    if args.profile_part != "mesh"
                    else []
                )
            )
        ]
    key = getattr(args, "section", None) or (
        "encyclopedia"
        if getattr(args, "encyclopedia_only", False)
        else "crafting"
        if getattr(args, "crafting_only", False)
        else "events"
        if getattr(args, "events_only", False)
        else None
    )
    if key:
        result = []
        if key == "field-guide":
            from pathlib import Path

            root = Path(getattr(args, "output", None) or ".")
            if not (root / "encyclopedia-prefab-data.json").is_file():
                result += addon("encyclopedia")
            if not (root / "planning.json").is_file():
                result += addon("planning")
        return result + addon(key)
    return (
        addon("map")
        + addon("encyclopedia")
        + addon("crafting")
        + addon("events")
        + addon("planning")
        + ["extract_field_guide.py"]
    )


class ScriptProgress:
    """Measured work, with explicit room for preparation and final publication.

    Scripts own 80% of the import. Within a script, preparation is 15%, reported
    work is 70%, and output writing is 15%. Publication owns the remaining 20%;
    a completed extraction must never imply a completed import. Time alone never
    advances the bar. Unknown work stays stationary, with a refreshed ETA.
    """

    @property
    def current(self):
        return getattr(self._local, "current", None)

    @current.setter
    def current(self, value):
        self._local.current = value

    @property
    def fraction(self):
        return getattr(self._local, "fraction", 0.0)

    @fraction.setter
    def fraction(self, value):
        self._local.fraction = value

    def __init__(self, names, emit):
        self._local = threading.local()
        self._lock = threading.RLock()
        self.names = list(names)
        self.finished = [False] * len(self.names)
        self.current = None
        self.fraction = 0.0
        self.prepared = {}
        self.active = {}
        self.final_fraction = 0.0
        self.final_active = False
        self.action_fraction = 0.0
        self.started = time.monotonic()
        self.emit = emit
        self.report()

    def report(self, *args, **kwargs):
        with self._lock:
            return self._report(*args, **kwargs)

    def _report(self):
        done = sum(self.finished)
        total = len(self.names)
        pending = next((i for i, v in enumerate(self.finished) if not v), None)
        # Parallel stages each contribute their own partial progress.
        partial = sum(self.active.values()) if self.active else (
            self.prepared.get(pending, 0.0) if pending is not None else 0.0
        )
        partial = min(partial, max(0, total - done))
        fraction = (
            0.8 * (done + partial) / total if total else 0.8 * self.action_fraction
        )
        if done == total and (total or self.final_active):
            fraction = 0.8 + 0.2 * self.final_fraction
        remaining = (
            (time.monotonic() - self.started) * (1 - fraction) / fraction
            if 0 < fraction < 1
            else None
        )
        steps = [
            {
                "name": name,
                "state": "done" if self.finished[i]
                else "active" if i in self.active
                else "pending",
                "fraction": 1.0 if self.finished[i] else self.active.get(i, 0.0),
            }
            for i, name in enumerate(self.names)
        ]
        if done == total and total:
            steps.append({
                "name": "finalise",
                "state": "active" if self.final_active else "pending",
                "fraction": self.final_fraction,
            })
        self.emit(
            event="script-progress",
            script_progress=fraction,
            script_name=self.names[self.current]
            if self.current is not None
            else "Preparing / finalising data",
            script_completed=done,
            script_total=total,
            steps=steps,
            remaining_seconds=remaining,
        )

    def start(self, *args, **kwargs):
        with self._lock:
            return self._start(*args, **kwargs)

    def _start(self, name):
        self.current = next(
            (i for i, n in enumerate(self.names) if n == name and not self.finished[i]),
            None,
        )
        if self.current is None:
            self.names.append(name)
            self.finished.append(False)
            self.current = len(self.names) - 1
        self.fraction = self.prepared.get(self.current, 0.0)
        self.active[self.current] = self.fraction
        self.report()

    def update(self, *args, **kwargs):
        with self._lock:
            return self._update(*args, **kwargs)

    def _update(self, fraction, *, absolute=False):
        if self.current is not None and fraction is not None:
            value = max(0.0, min(1.0, fraction))
            self.fraction = max(
                self.fraction, min(0.98, value if absolute else 0.15 + 0.7 * value)
            )
            self.active[self.current] = self.fraction
            self.report()

    def action(self, *args, **kwargs):
        with self._lock:
            return self._action(*args, **kwargs)

    def _action(self, fraction):
        if fraction is None:
            return
        if self.current is not None:
            return
        pending = next((i for i, v in enumerate(self.finished) if not v), None)
        if pending is None and not self.names:
            self.action_fraction = max(
                self.action_fraction, max(0.0, min(1.0, fraction))
            )
        if pending is not None:
            self.prepared[pending] = max(
                self.prepared.get(pending, 0.0), 0.15 * max(0.0, min(1.0, fraction))
            )
        self.report()

    def finalise(self, *args, **kwargs):
        with self._lock:
            return self._finalise(*args, **kwargs)

    def _finalise(self, fraction):
        if all(self.finished):
            self.final_active = True
            self.final_fraction = max(
                self.final_fraction, min(0.97, max(0.0, fraction))
            )
        self.report()

    def finish(self, *args, **kwargs):
        with self._lock:
            return self._finish(*args, **kwargs)

    def _finish(self, name=None):
        index = (
            self.current
            if name is None
            else next(
                (
                    i
                    for i, n in enumerate(self.names)
                    if n == name and not self.finished[i]
                ),
                None,
            )
        )
        if index is not None:
            self.finished[index] = True
            self.active.pop(index, None)
        self.current = None
        self.fraction = 0.0
        self.report()

    def complete(self):
        self.emit(
            event="script-progress",
            script_progress=1.0,
            script_name="Import complete",
            script_completed=len(self.names),
            script_total=len(self.names),
            steps=[
                {"name": name, "state": "done", "fraction": 1.0}
                for name in self.names
            ],
            remaining_seconds=0,
        )
