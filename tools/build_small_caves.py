"""Name local mesh cave spaces using authored game slot biome labels and batch tags."""

from pathlib import Path
import json, subprocess, collections, os
from game_world import bz_small_group
from game_profile import profile_from_metadata
from fs_utils import normalize_command, normalize_env, normalize_windows_path, run_child

BASE = Path(__file__).resolve().parents[1]
# Normalize authored biome tags into the named small-cave groups presented by the UI.
def group(name):
    n = name.lower()
    if n.startswith("deepgrandreef_"):
        return 1
    if n.startswith("sparsereef_deep"):
        return 2
    if "cave" not in n and "shelltunnel" not in n:
        return 0
    for prefix, number in [
        ("safeshallows_", 3),
        ("kelp_", 4),
        ("grassyplateaus_", 5),
        ("mushroomforest_", 6),
        ("kooshzone_", 7),
        ("underwaterislands_", 8),
        ("grandreef_", 9),
        ("sparsereef_", 10),
        ("bloodkelp_", 11),
        ("mountains_island", 13),
        ("mountains_", 12),
        ("dunes_", 14),
        ("seatreaderpath_", 15),
    ]:
        if n.startswith(prefix):
            return number
    return 0


if __name__ == "__main__":
    # --metadata points at a frozen snapshot when terrain overlaps the
    # world-catalog branch rewriting data/metadata.json; only game_id and
    # slot_biomes are read here, and both are stable in the snapshot.
    import sys

    argv = sys.argv[1:]
    metadata_path = (
        Path(argv[argv.index("--metadata") + 1])
        if "--metadata" in argv
        else BASE / "data/metadata.json"
    )
    metadata = json.loads(metadata_path.read_text(encoding="utf-8-sig"))
    profile = profile_from_metadata(metadata)
    selected_group = bz_small_group if profile.small_cave_grouping == "generic" else group
    selected_names = list(profile.small_cave_names)
    temporary = BASE / "work/small-cave-slot-groups.tsv"
    temporary.write_text(
        "".join(
            f"{key} {selected_group(name)}\n"
            for key, name in metadata["slot_biomes"].items()
        ),
        encoding="utf-8",
    )
    tags = BASE / "work/small-cave-batches.tsv"
    tags.write_text(
        "".join(
            f"{' '.join(map(str, b['batch']))} {1 if profile.grand_reef_deep_tag and b['biome'].lower() == 'deepgrandreef' else 255 if profile.grand_reef_deep_tag and b['layer'] else 0}\n"
            for b in json.loads(
                (BASE / "data/cave-batches.json").read_text(encoding="utf-8-sig")
            )
        ),
        encoding="utf-8",
    )
    # The native helper is supplied prebuilt by the importer.
    # Never compile it here: packaged Atlas ships it, source
    # builds publish it with
    # `python3 distribution/republish_helpers.py`.
    configured = str(normalize_windows_path(os.environ["ATLAS_SMALL_CAVES_BINARY"])) if os.environ.get("ATLAS_SMALL_CAVES_BINARY") else None
    if not configured or not Path(configured).is_file():
        raise SystemExit(
            "Native helper build_small_caves is missing. Atlas does "
            "not compile helpers during import: use a complete Atlas "
            "package, or from a source build run "
            "`python3 distribution/republish_helpers.py` and try again."
        )
    binary = Path(configured)
    run_child(
        normalize_command([str(binary), str(BASE / "data"), str(temporary), str(tags)]),
        check=True, retry_transient=True, logger=lambda m: print(m, flush=True),
        env=normalize_env(dict(os.environ, ATLAS_CAVE_GROUPING=profile.small_cave_grouping)),
    )
    counts = collections.Counter((BASE / "data/small-cave-groups.bin").read_bytes())
    surface = collections.Counter(
        (BASE / "data/small-cave-surface-groups.bin").read_bytes()
    )
    report = {
        "names": selected_names,
        "interval_counts": {
            name: counts[i + 1] for i, name in enumerate(selected_names)
        },
        "open_floor_pixels": {
            name: surface[i + 1] for i, name in enumerate(selected_names)
        },
        "method": "Nearest authored cave/deep slot at <=48m from mesh floor; Deep Grand Reef batch override; open deep Sparse Reef floors at <=32m from authored deep slots. Boundaries are sampled estimates, not exact biome collider shapes.",
        "slot_groups": {
            key: selected_group(name)
            for key, name in metadata["slot_biomes"].items()
            if selected_group(name)
        },
    }
    (BASE / "data/small-caves-report.json").write_text(
        json.dumps(report, indent=2) + "\n", encoding="utf-8"
    )
    print(json.dumps(report["interval_counts"], indent=2))
