"""Read-only prefab export for offline capability classification."""

from pathlib import Path
from game_layout import bundle_dir, dotnet
from asset_export_cache import ExportCache
from prefab_dump import PREFAB_DUMP_TYPES, dump_complete, prefab_stem
import argparse, json
from collections import Counter

BASE = Path(__file__).resolve().parents[1]
ROOT = BASE


# Prepare local component evidence for classification; no game code is executed by this stage.
def prepare(game, assetstudio, skip_stems=()):
    meta = json.loads((BASE / "data/metadata.json").read_text(encoding="utf-8-sig"))
    bundles = bundle_dir(game)
    stems = {prefab_stem(e["prefab"]) for e in meta["types"]}
    stems.update(["precursor_dgrabandonedbase_key", "precursorkey_orange"])
    roots = ["tech-prefabs", "poi-prefabs", "poi-targets", "capability-prefabs"]
    # One directory scan instead of a glob per stem.
    by_stem = {}
    for bundle in bundles.glob("*.prefab_*.bundle"):
        by_stem.setdefault(bundle.name.split(".prefab_")[0].lower(), bundle)
    counts = Counter()
    unavailable = []
    skip_stems = {prefab_stem(stem) for stem in skip_stems}
    jobs = []
    for stem in sorted(stems):
        if stem in skip_stems:
            # The overlay branch is dumping this stem --load-all into a
            # poi root concurrently; a monoBehaviour duplicate here
            # would be wasted work and a poorer dump.
            counts["skipped"] += 1
        elif any(
            # Only a complete dump counts as existing: a retained
            # dump lacking GameObject listing entries or an exported
            # MonoBehaviour (e.g. a pre-fix empty export) cannot
            # resolve prefabs downstream and must refresh once.
            dump_complete(ROOT / "work" / folder / stem)
            for folder in roots
        ):
            counts["existing"] += 1
        elif stem not in by_stem:
            counts["unavailable"] += 1
            unavailable.append(stem)
        else:
            dst = ROOT / "work/capability-prefabs" / stem
            jobs.append(
                dict(
                    source=by_stem[stem],
                    destination=dst,
                    options=[
                        "-m",
                        "dump",
                        "-t",
                        PREFAB_DUMP_TYPES,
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
        # Batched AssetStudio loads shared with the other prefab stages;
        # identical exports are reused across consumers and reimports.
        cache = ExportCache(
            ROOT / "work/asset-export-cache",
            dotnet(),
            assetstudio,
            game / "Managed",
        )
        cache.export_many(jobs)
        counts["exported"] += len(jobs)
    print(dict(counts))
    if unavailable:
        # A stem with no bundle can never be scanned, so fragment
        # coverage and capabilities stay incomplete; name them in
        # the log instead of only counting them.
        print(
            "WARNING: no prefab bundle for stems:",
            ", ".join(sorted(unavailable)),
        )


if __name__ == "__main__":
    p = argparse.ArgumentParser()
    p.add_argument("game", type=Path)
    p.add_argument("--assetstudio", type=Path, required=True)
    p.add_argument("--skip-stems", default="")
    a = p.parse_args()
    prepare(
        a.game,
        a.assetstudio,
        skip_stems={s for s in a.skip_stems.split(",") if s},
    )
