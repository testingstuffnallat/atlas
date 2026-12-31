import sys, json, collections
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import extract_world as e
from game_profile import profile_for_game_root
from game_world import STORAGE_LAYERS

BASE = Path(__file__).resolve().parents[1]


def atmosphere_overrides(trees):
    """classId -> set of AtmosphereVolume overrideBiome values.

    LargeWorldBatchRoot.PullSettingsFromPrefab copies the atmosphere
    prefab's overrideBiome (ProtoMember 11) over the batch root's
    serialized overrideBiome (field 2), so the prefab value is the
    game's batch biome when it can be identified.
    """
    overrides = collections.defaultdict(set)
    for objs in trees:
        for o in objs.values():
            fields = o["components"].get("AtmosphereVolume")
            if fields is not None and o.get("cid"):
                value = e.text(fields, 11)
                if value:
                    overrides[o["cid"]].add(value)
    return overrides


def resolve_batches(roots, overrides, layer_for):
    """Dedup batch roots by coordinates, resolving atmosphere biomes.

    ``roots`` is a list of dicts with batch/biome/atmosphere/prefab.
    Conflicting biomes for one batch are an error, never a guess.
    """
    by_batch = {}
    stats = collections.Counter()
    for root in roots:
        biome = root["biome"]
        values = overrides.get(root["atmosphere"], set())
        if len(values) == 1:
            resolved = next(iter(values))
            if resolved != biome:
                stats["atmosphere_resolved"] += 1
            biome = resolved
        elif len(values) > 1:
            stats["atmosphere_conflicts"] += 1
        batch = tuple(root["batch"])
        existing = by_batch.get(batch)
        if existing is not None:
            if existing["biome"] != biome:
                raise ValueError(
                    f"Conflicting cave batch biomes for {list(batch)}: "
                    f"{existing['biome']!r} and {biome!r}"
                )
            stats["duplicate_batches"] += 1
            continue
        layer, layer_source = layer_for(biome, root["prefab"])
        by_batch[batch] = dict(
            layer=layer,
            batch=list(batch),
            biome=biome,
            atmosphere=root["atmosphere"],
            prefab=root["prefab"],
            layer_source=layer_source if layer else None,
        )
    return [by_batch[batch] for batch in sorted(by_batch)], stats


def main():
    m = json.load((BASE / "data/metadata.json").open(encoding="utf-8-sig"))
    names = {v["id"]: v["prefab"] for v in m["types"]}
    trees = []
    roots = []
    for folder in ("BatchObjectsCache", "CellsCache"):
        for p in sorted((e.BUILD / folder).glob("*.bin")):
            # CellsCache files are containers of embedded trees, not
            # trees themselves; decode each embedded payload.
            payloads, _stats = e.cache_tree_bytes(folder, p.read_bytes())
            decoded = [e.decode_tree(payload, p.name) for payload in payloads]
            trees.extend(decoded)
            if folder != "BatchObjectsCache":
                continue
            for objs in decoded:
                for o in objs.values():
                    if "LargeWorldBatchRoot" in o["components"]:
                        f = o["components"]["LargeWorldBatchRoot"]
                        a = e.text(f, 12)
                        roots.append(
                            dict(
                                batch=[int(x) for x in p.stem.split("-")[-3:]],
                                biome=e.text(f, 2),
                                atmosphere=a,
                                prefab=names.get(a, ""),
                            )
                        )
    profile = profile_for_game_root(e.GAME)

    def layer_for(biome, prefab):
        # Batch overrideBiome tags provide authored cave-layer
        # membership; they are not precise volume boundaries.
        index = profile.major_layer(biome)
        if index is not None:
            return STORAGE_LAYERS[index], "override-biome"
        if prefab:
            # Atmosphere prefab name is the game's other authored
            # layer signal when overrideBiome is unmapped.
            index = profile.major_layer(prefab)
            if index is not None:
                return STORAGE_LAYERS[index], "atmosphere-prefab"
        return None, None

    results, stats = resolve_batches(roots, atmosphere_overrides(trees), layer_for)
    (BASE / "data/cave-batches.json").write_text(
        json.dumps(results, indent=2) + "\n", encoding="utf-8"
    )
    print("biomes", collections.Counter(r["biome"] for r in results))
    print("atmospheres", collections.Counter(
        (r["atmosphere"], r["prefab"]) for r in results
    ))
    print("stats", dict(stats))
    unmapped = sum(1 for row in results if row["layer"] is None)
    if unmapped:
        print(f"WARNING cave batches without a layer: {unmapped} of {len(results)}")


if __name__ == "__main__":
    main()
