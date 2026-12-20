import sys, json, collections
from pathlib import Path
from game_layout import game_root, bundle_dir, find_bundle, dotnet

sys.path.insert(0, str(Path(__file__).resolve().parent))
import extract_world as e
from game_profile import profile_for_game_root
from game_world import STORAGE_LAYERS

BASE = Path(__file__).resolve().parents[1]
m = json.load((BASE / "data/metadata.json").open(encoding="utf-8-sig"))
names = {v["id"]: v["prefab"] for v in m["types"]}
results = []
strings = collections.Counter()
atmos = collections.Counter()
# Batch overrideBiome tags provide authored cave-layer membership; they are not precise volume boundaries.
for p in (e.BUILD / "BatchObjectsCache").glob("*.bin"):
    objs = e.decode_tree(p.read_bytes(), p.name)
    for o in objs.values():
        if "LargeWorldBatchRoot" in o["components"]:
            f = o["components"]["LargeWorldBatchRoot"]
            s = e.text(f, 2)
            a = e.text(f, 12)
            strings[s] += 1
            atmos[(a, names.get(a, ""))] += 1
            index = profile_for_game_root(e.GAME).major_layer(s)
            layer = STORAGE_LAYERS[index] if index is not None else None
            results.append(
                dict(
                    layer=layer,
                    batch=[int(x) for x in p.stem.split("-")[-3:]],
                    biome=s,
                    atmosphere=a,
                    prefab=names.get(a, ""),
                )
            )
(BASE / "data/cave-batches.json").write_text(
    json.dumps(results, indent=2) + "\n", encoding="utf-8"
)
print("biomes", strings)
print("atmospheres", atmos)
