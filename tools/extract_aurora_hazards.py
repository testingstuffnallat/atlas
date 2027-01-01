"""Extract Aurora hazard constants and centers from local AssetStudio/ILSpy evidence.

Requires numpy and the Aurora scene dump exported by extract_aurora_shape.py's
AssetStudio procedure. No web, save simulation or game file modification.
"""

from pathlib import Path
from game_layout import game_root, find_bundle
import argparse, json, re, hashlib, math
from dump_parse import numeric_scalar

BASE = Path(__file__).resolve().parents[1]


def scalar(text, key):
    return numeric_scalar(text, key, types=("float", "SInt32"), required=True)


# Select by component fields as well as name: exports can contain duplicate or unrelated scripts.
def component_dump(folder, name, fields):
    # AssetStudio may give the unsuffixed filename to a MonoScript descriptor.
    # Select serialized component data by its header and required fields instead.
    matches = []
    for file in sorted(folder.glob(name + "*.txt")):
        text = file.read_text(encoding="utf-8-sig")
        if not text.startswith("MonoBehaviour Base"):
            continue
        try:
            for field in fields:
                scalar(text, field)
        except ValueError:
            continue
        matches.append((file, text))
    # Retries of older importers may leave equivalent exports under two names.
    matches = list({text: (file, text) for file, text in matches}.values())
    if len(matches) != 1:
        raise ValueError(
            f"Expected one {name} component with fields {', '.join(fields)} in {folder}; found {len(matches)}"
        )
    return matches[0]


def spawn_dump(folder):
    # The PrefabSpawn component on scene GameObject PathID 18.
    # The same component can be re-exported under several chunk-local
    # names with identical contents (PrefabSpawn (11).txt beside
    # PrefabSpawn_#14400.txt on a real import); identical duplicates
    # are one component, as in component_dump.  Distinct contents or
    # no match are ambiguous/missing evidence and fail clearly.
    matches = []
    for file in sorted(folder.glob("PrefabSpawn*.txt")):
        text = file.read_text(encoding="utf-8-sig")
        if re.search(r"m_GameObject\s+int m_FileID = 0\s+SInt64 m_PathID = 18\b", text):
            matches.append((file, text))
    matches = list({text: (file, text) for file, text in matches}.values())
    if len(matches) != 1:
        names = ", ".join(file.name for file, _ in matches) or "none"
        raise ValueError(
            f"Expected one PrefabSpawn component for GameObject PathID 18 in {folder}; "
            f"found {len(matches)} distinct: {names}"
        )
    return matches[0]


def world_transform(file, transforms):
    from extract_aurora_shape import local_matrix

    obj = json.loads(file.read_text(encoding="utf-8-sig"))
    t = obj["m_Transform"]
    matrix = local_matrix(t)
    chain = [t]
    while t["m_Father"]["m_PathID"]:
        father = t["m_Father"]["m_PathID"]
        if father not in transforms:
            raise ValueError(f"Father Transform {father} missing from Aurora dump index")
        t = transforms[father]
        chain.append(t)
        matrix = local_matrix(t) @ matrix
    if not ([t["m_GameObject"]["Name"] for t in chain][-2:] == [
        "Aurora",
        "__LIGHTMAPPED_PREFAB__",
    ] or [t["m_GameObject"]["Name"] for t in chain] == [
        "Aurora",
        "__LIGHTMAPPED_PREFAB__",
    ]):
        raise ValueError('Unexpected game data: [t["m_GameObject"]["Name"] for t in chain][-2:] == [\n        "Aurora",\n        "__LIGHTMAPPED_PREFAB__",\n    ] or [t["m_GameObject"]["Name"] for t in chain] == [\n        "Aurora",\n        "__LIGHTMAPPED_PREFAB__",\n    ]')
    return matrix[:3, 3].tolist(), [
        dict(
            name=t["m_GameObject"]["Name"],
            transform_path_id=t["m_PathID"],
            position=t["m_LocalPosition"],
            rotation=t["m_LocalRotation"],
            scale=t["m_LocalScale"],
        )
        for t in chain
    ]


def radius_after(radius, seconds, leaks_remaining, max_radius, grow, dissipate):
    return min(
        max(radius + seconds * (grow if leaks_remaining else dissipate), 0), max_radius
    )


def section_radius(radius, center_y, y):
    return math.sqrt(max(0, radius * radius - (y - center_y) ** 2))


def main():
    from extract_aurora_shape import load_scene

    p = argparse.ArgumentParser()
    p.add_argument("--dump", type=Path, default=Path("work/aurora-dump"))
    p.add_argument("--game", type=Path, default=game_root())
    a = p.parse_args()
    ts, _, _ = load_scene(a.dump)
    radiation_center, rad_chain = world_transform(a.dump / "RadiationOffset.txt", ts)
    explosion_center, expl_chain = world_transform(a.dump / "Aurora.txt", ts)
    leak_file, leak = component_dump(
        a.dump,
        "LeakingRadiation",
        ["kStartRadius", "kMaxRadius", "kGrowRate", "kNaturalDissipation"],
    )
    damage_file, damage = component_dump(
        a.dump, "DamagePlayerInRadius", ["damageAmount", "updateInterval"]
    )
    tracker_file, tracker = component_dump(
        a.dump, "PlayerDistanceTracker", ["maxDistance"]
    )
    prefab = json.loads(
        (a.dump / "RadiationDamage.txt").read_text(encoding="utf-8-sig")
    )
    spawn_file, spawn = spawn_dump(a.dump)
    for value in [
        "usePrefabTransformAsLocal = False",
        "useCurrentTransformAsLocal = False",
        "keepScale = True",
        "int m_FileID = 1\n\t\tSInt64 m_PathID = 656",
    ]:
        if not (value in spawn):
            raise ValueError('Unexpected game data: value in spawn')
    if not (prefab["m_Name"] == "RadiationDamage" and prefab["m_PathID"] == 656):
        raise ValueError('Unexpected game data: prefab["m_Name"] == "RadiationDamage" and prefab["m_PathID"] == 656')
    source = (BASE / "evidence/hazards-CrashedShipExploder.cs").read_text(
        encoding="utf-8-sig"
    )
    call = re.search(r"RadiusDamage\((\d+)f, base.transform.position, (\d+)f", source)
    force = re.search(
        r"AddExplosion\(base.transform.position, timeMonitor.Get\(\), (\d+)f, (\d+)f",
        source,
    )
    if not (call and force):
        raise ValueError('Unexpected game data: call and force')
    bundle = find_bundle(a.game, "aurora.unity_")
    assembly = a.game / "Managed/Assembly-CSharp.dll"
    radiation = dict(
        center_xyz=radiation_center,
        start_radius=scalar(leak, "kStartRadius"),
        max_radius=scalar(leak, "kMaxRadius"),
        growth_per_second=scalar(leak, "kGrowRate"),
        dissipation_per_second=scalar(leak, "kNaturalDissipation"),
        damage_per_tick=scalar(damage, "damageAmount"),
        damage_interval_seconds=scalar(damage, "updateInterval"),
        tracker_max_distance=scalar(tracker, "maxDistance"),
        distance_type="3D Euclidean sphere",
        radius_formula="Clamp(current_radius + Unity Time.deltaTime * (leaks_remaining ? growth_per_second : dissipation_per_second), 0, max_radius)",
        initial_state="LeakingRadiation.Start sets 675m on a fresh non-deserialized object. Code does not zero radiation before explosion; RadiationOffset is spawned OnAwake and is not in either explosion swap list.",
        post_explosion="Radius grows if any registered leak has health fraction below 1; after all leaks are fully repaired it shrinks.",
        game_mode="GameModeUtils.HasRadiation excludes NoRadiation mode/cheat. Creative includes NoRadiation. NoDamage cheat also suppresses radiation.",
        protection="Intensity is Clamp01(1-distance/radius), then suit/helmet/glove reductions. DamageSystem applies protection modifiers; Exosuit occupants take no radiation damage. A mapped radius does not mean an equipped player takes damage.",
    )
    explosion = dict(
        center_xyz=explosion_center,
        damage_radius=float(call.group(2)),
        max_damage=float(call.group(1)),
        damage_formula="2000 * Max(0, (500 - 3D_distance_to_LiveMixin_root) / 500)",
        damage_event_seconds_after_countdown=25.0,
        model_swap_seconds_after_countdown=27.0,
        force_radius=float(force.group(2)),
        force_magnitude=float(force.group(1)),
        force_travel_speed=500.0,
        distance_type="3D Euclidean sphere",
        semantics="One-time RadiusDamage call during the explosion; not a persistent hazard and not a guaranteed lethal-zone boundary. LiveMixin targets are discovered through physics collider overlap; modifiers can alter damage.",
        force_semantics="Separate transient WorldForces impulse wave, not a damage radius; no additional force-wave overlay implied.",
    )
    files = [
        leak_file,
        damage_file,
        tracker_file,
        a.dump / "RadiationOffset.txt",
        a.dump / "RadiationDamage.txt",
        a.dump / "Aurora.txt",
        spawn_file,
    ]
    provenance = dict(
        source_bundle=str(bundle),
        source_bundle_sha256=hashlib.sha256(bundle.read_bytes()).hexdigest(),
        assembly_sha256=hashlib.sha256(assembly.read_bytes()).hexdigest(),
        radiation_transform_chain=rad_chain,
        explosion_transform_chain=expl_chain,
        prefab_spawn=dict(
            scene_gameobject_path_id=18,
            shared_prefab_gameobject_path_id=656,
            prefab_original_position_ignored=prefab["m_Transform"]["m_LocalPosition"],
            reason="PrefabSpawnBase zeroes spawned local position and rotation under RadiationOffset because both transform-as-local flags are false and keepScale true.",
        ),
        dumps={f.name: hashlib.sha256(f.read_bytes()).hexdigest() for f in files},
        asset_index_sha256=hashlib.sha256(
            (a.dump / "assets.xml").read_bytes()
        ).hexdigest(),
        source_files=["hazards-CrashedShipExploder.cs"],
        limits=[
            "Rings on the top-down map are projections of 3D spheres, not depth-specific safe/unsafe boundaries. At height Y the cross-section radius is sqrt(max(0,radius^2-(Y-centerY)^2)).",
            "Radius presets are manually selected scenarios; current save radius, repair state, mode and equipment are not read.",
            "Growth/dissipation use Unity Time.deltaTime; the explosion schedule instead uses DayNightCycle time.",
            "Unity PathIDs are scoped per serialized file. Shared prefab GO656 RadiationDamage is not scene GO656 Cube21; neither the wrong object nor the stored prefab position is used.",
            "Explosion force radius is informational only; it must not be labelled as a lethal radius.",
        ],
    )
    result = dict(radiation=radiation, explosion=explosion, provenance=provenance)
    (BASE / "data/aurora-hazards.json").write_text(
        json.dumps(result, indent=2) + "\n", encoding="utf-8"
    )
    (BASE / "evidence/aurora-hazards-extraction.json").write_text(
        json.dumps(provenance, indent=2) + "\n", encoding="utf-8"
    )
    for f in files:
        (BASE / "evidence" / ("hazards-" + f.name)).write_text(
            f.read_text(encoding="utf-8-sig"), encoding="utf-8"
        )
    print(json.dumps(dict(radiation=radiation, explosion=explosion), indent=2))


if __name__ == "__main__":
    main()
