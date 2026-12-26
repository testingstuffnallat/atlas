"""Dump transforms for candidate placeholder roots and their children.

Runs after the capability/overlay prefab dumps: the census identifies
placed roots carrying a deterministic PrefabPlaceholder child that no
existing consumer expands, then this stage exports those roots (and
the child prefabs, for root TechTag evidence) with transforms so
augment_placeholder_objects.py can compose world positions. Roots
without candidates cost nothing.
"""

from pathlib import Path
from game_layout import bundle_dir, dotnet
import argparse
import json

from asset_export_cache import ExportCache
from augment_object_catalog import database
from fs_utils import ensure_dir
from placeholder_census import census
from prefab_dump import dump_complete

BASE = Path(__file__).resolve().parents[1]
ROOT = BASE


def prepare(game, assetstudio):
    meta = json.loads((BASE / "data/metadata.json").read_text(encoding="utf-8-sig"))
    prefabs = database()
    report = census(meta, prefabs)
    stems = set()
    for candidate in report["candidates"]:
        stems.add(Path(candidate["root_prefab"]).stem.lower())
        if candidate["target_prefab"]:
            stems.add(Path(candidate["target_prefab"]).stem.lower())
    if not stems:
        print("Placeholder census: no candidate roots to prepare")
        return report
    by_stem = {}
    for bundle in bundle_dir(game).glob("*.prefab_*.bundle"):
        by_stem.setdefault(bundle.name.split(".prefab_")[0].lower(), bundle)
    jobs = []
    for stem in sorted(stems):
        dst = ROOT / "work/placeholder-prefabs" / stem
        if dump_complete(dst) and (dst / "assets.xml").is_file():
            # A capability dump has no transforms; only a dump that
            # actually exported Transform assets can place a child.
            text = (dst / "assets.xml").read_text(
                encoding="utf-8-sig", errors="replace"
            )
            if "<Type>Transform</Type>" in text:
                continue
        bundle = by_stem.get(stem)
        if bundle is None:
            print("Placeholder census: no bundle for", stem)
            continue
        ensure_dir(dst.parent, parents=True, exist_ok=True)
        jobs.append(
            dict(
                source=bundle,
                destination=dst,
                options=[
                    "-m",
                    "dump",
                    "--load-all",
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
        cache = ExportCache(
            ROOT / "work/asset-export-cache",
            dotnet(),
            assetstudio,
            game / "Managed",
        )
        cache.export_many(jobs)
    print(
        "Placeholder census:",
        len(report["candidates"]),
        "candidates, prepared",
        len(jobs),
        "prefab dumps",
    )
    return report


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("game", type=Path)
    parser.add_argument("--assetstudio", type=Path, required=True)
    args = parser.parse_args()
    prepare(args.game, args.assetstudio)
