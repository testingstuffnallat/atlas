"""Read-only AssetStudio source export for extract_overlay_sites.py."""

from pathlib import Path
from game_layout import bundle_dir, dotnet
import argparse, json, re, struct, xml.etree.ElementTree as ET
from asset_export_cache import ExportCache
from extract_world import msg
from game_profile import profile_for_game_root
from fs_utils import ensure_dir
from prefab_dump import dump_complete, dump_has_exported

p = argparse.ArgumentParser()
p.add_argument("game", type=Path)
p.add_argument("--assetstudio", type=Path, required=True)
a = p.parse_args()
BASE = Path(__file__).resolve().parents[1]
ROOT = BASE
BUNDLES = bundle_dir(a.game)
meta = json.loads((BASE / "data/metadata.json").read_text(encoding="utf-8-sig"))
b = (a.game / "StreamingAssets/SNUnmanagedData/prefabs.db").read_bytes()
count = struct.unpack_from("<i", b)[0]
offset = 4
prefabs = {}
for _ in range(count):
    k, offset = msg(b, offset)
    v, offset = msg(b, offset)
    prefabs[k.decode()] = v.decode()


# Keep each source export in its own directory to avoid colliding AssetStudio
# path IDs, but load the bundles in batches: one AssetStudio process per
# chunk instead of one per prefab, reusing identical exports across stages.
_by_stem = {}
for _bundle in BUNDLES.glob("*.prefab_*.bundle"):
    _by_stem.setdefault(_bundle.name.split(".prefab_")[0].lower(), _bundle)
_cache = ExportCache(
    ROOT / "work/asset-export-cache",
    dotnet(),
    a.assetstudio,
    a.game / "Managed",
)


def dump(items):
    jobs = []
    seen = set()
    for path, folder in items:
        stem = Path(path).stem.lower()
        dst = ROOT / "work" / folder / stem
        ensure_dir(dst.parent, parents=True, exist_ok=True)
        if (dump_complete(dst) and dump_has_exported(dst, "Transform")) or (folder, stem) in seen:
            continue
        seen.add((folder, stem))
        bundle = _by_stem.get(stem)
        if not bundle:
            raise FileNotFoundError(path)
        jobs.append(
            dict(
                source=bundle,
                destination=dst,
                options=[
                    "-m",
                    "dump",
                    "--load-all",
                    # GameObject assets keep the dump complete for
                    # component extraction downstream; Transform and
                    # MonoBehaviour serve the overlay consumers.
                    "-t",
                    "gameObject,transform,monoBehaviour",
                    "-g",
                    "none",
                    "-f",
                    "pathID",
                    "--export-asset-list",
                    "xml",
                ],
                stem=stem,
                log=dst.parent / (stem + ".log"),
            )
        )
    if jobs:
        _cache.export_many(jobs)


def target(path):
    lower = path.lower()
    return (
        any(x in lower for x in ["/databoxes/", "/pdas/", "/abandonedbase pda/"])
        or "_pda" in Path(lower).stem
    )


roots = [
    e["prefab"]
    for e in meta["types"]
    if (
        not profile_for_game_root(a.game).pointer_reference
        and "/Environment/" in e["prefab"]
        and Path(e["prefab"])
        .stem.lower()
        .startswith(
            (
                "explorablewreck_",
                "escapepod_",
                "abandonedbase",
                "deepgrandreefabandonedbase",
            )
        )
    )
    or (
        profile_for_game_root(a.game).pointer_reference
        and (
            re.fullmatch(r"shipwreck[123]", Path(e["prefab"]).stem.lower())
            or Path(e["prefab"])
            .stem.lower()
            .startswith(("base_researchbase_", "precursorsanctuary"))
        )
    )
]
ensure_dir(ROOT / "work/poi-prefabs", parents=True, exist_ok=True)
ensure_dir(ROOT / "work/poi-targets", parents=True, exist_ok=True)
dump([(v, "poi-prefabs") for v in roots])
targets = set()
for folder in (ROOT / "work/poi-prefabs").iterdir():
    if not folder.is_dir() or not (folder / "assets.xml").exists():
        continue
    for e in ET.parse(folder / "assets.xml").getroot():
        if (
            e.findtext("Type") == "MonoBehaviour"
            and e.findtext("Name") == "PrefabPlaceholder"
        ):
            s = (folder / (e.findtext("PathID") + ".txt")).read_text(
                encoding="utf-8-sig"
            )
            m = re.search(r'string prefabClassId = "([^"]+)"', s)
            if m and m[1] in prefabs:
                path = prefabs[m[1]]
                if target(path):
                    targets.add(path)
targets.update(e["prefab"] for e in meta["types"] if target(e["prefab"]))
dump([(v, "poi-targets") for v in sorted(targets)])
print("Prepared", len(roots), "root prefabs and", len(targets), "target prefabs")
