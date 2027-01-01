"""Read-only full prefab export for authored ion-cube placeholder recovery."""

from pathlib import Path
from game_layout import bundle_dir, dotnet
from asset_export_cache import ExportCache
from prefab_dump import dump_complete, dump_has_exported
import argparse

parser = argparse.ArgumentParser()
parser.add_argument("game", type=Path)
parser.add_argument("--assetstudio", type=Path, required=True)
args = parser.parse_args()
base = args.game
bundles = bundle_dir(base)
ROOT = Path(__file__).resolve().parents[1]
selected = [
    p
    for p in bundles.glob("*.bundle")
    if p.name.startswith(
        (
            "ioncrystalpedestal.",
            "ioncrystalpedestal_small.",
            "ioncrystalpedestal_cache1.",
            "precursor_lavacastlebase_ioncrystalpedestal.",
            "precursor_lavacastlebase_drillable_ioncrystalpedestal.",
            "precursorioncrystalmatrix.",
            "drillableprecursorioncrystal.",
        )
    )
]

# Export dependencies with each prefab so nested placeholder references can be
# resolved offline.  Transform dumps go through ExportCache's per-bundle
# PathID route; identical exports are reused across consumers and reimports.
jobs = []
for p in selected:
    stem = p.name.split(".prefab_")[0]
    dst = ROOT / "work/ion-prefabs" / stem
    if dump_complete(dst) and dump_has_exported(dst, "Transform"):
        continue
    jobs.append(
        dict(
            source=p,
            destination=dst,
            options=[
                "-m",
                "dump",
                "--load-all",
                # The asset list names GameObjects for identity
                # downstream; Transform and MonoBehaviour files
                # serve the ion-cube consumers.
                "-t",
                "transform,monoBehaviour",
                "-g",
                "none",
                "-f",
                "pathID",
                "--export-asset-list",
                "xml",
            ],
            stem=stem.lower(),
            log=dst.parent / (stem + ".log"),
        )
    )
if jobs:
    cache = ExportCache(
        ROOT / "work/asset-export-cache",
        dotnet(),
        args.assetstudio,
        base / "Managed",
    )
    cache.export_many(jobs)
print("Dumped", len(selected))
