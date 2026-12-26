"""Resolve symbolic/numeric TechTypes from game metadata or exact prefab-root tags."""

from pathlib import Path
from game_layout import game_root, bundle_dir, find_bundle, dotnet
import json, re, hashlib
from extract_object_capabilities import dump, scalar, goid, ent_tech_map

BASE = Path(__file__).resolve().parents[1]
ROOT = BASE


# Build the display lookup from exact game identifiers so UI naming does not depend on filename guesses.
def build():
    meta = json.loads((BASE / "data/metadata.json").read_text(encoding="utf-8-sig"))
    enum = {
        int(value): name
        for name, value in re.findall(
            r"^\s*(\w+)\s*=\s*(\d+)",
            (BASE / "evidence/TechType.cs").read_text(encoding="utf-8-sig"),
            re.M,
        )
    }
    by_name = {v: k for k, v in enum.items()}
    ent_path = BASE / "evidence/EntTechData.txt"
    ent_tech = (
        ent_tech_map(ent_path.read_text(encoding="utf-8-sig"), enum)
        if ent_path.exists()
        else {}
    )
    result = {}
    cache = {}
    counts = {"metadata": 0, "prefab_root": 0, "ent_tech": 0, "unknown": 0}
    for e in meta["types"]:
        tech = e["tech"]
        value = by_name.get(tech)
        source = "metadata"
        if value is None:
            stem = Path(e["prefab"]).stem.lower()
            if stem not in cache:
                components = []
                for name in [
                    # --load-all poi dumps win over monoBehaviour
                    # capability dumps (serially a stem had only one;
                    # concurrent preparation can produce both), then
                    # ion, then the legacy tech-prefabs root.
                    "poi-prefabs",
                    "poi-targets",
                    "capability-prefabs",
                    "ion-prefabs",
                    "tech-prefabs",
                ]:
                    folder = ROOT / "work" / name / stem
                    if (folder / "assets.xml").exists():
                        components = dump(folder) or []
                        break
                cache[stem] = components
            components = cache[stem]
            roots = {
                goid(text)
                for name, text, _ in components
                if name == "PrefabIdentifier" and scalar(text, "classId") == e["id"]
            }
            value = next(
                (
                    scalar(text, "type")
                    for name, text, _ in components
                    # GetTechType reads a root TechTag whether or
                    # not the component is enabled.
                    if name == "TechTag" and goid(text) in roots
                ),
                None,
            )
            tech = enum.get(value)
            source = "prefab_root" if tech else "unknown"
            if not tech:
                # The game's own fallback identity for a prefab
                # classId, keyed by exact prefab filename stem.
                tech = ent_tech.get(Path(e["prefab"]).stem)
                if tech:
                    value = by_name.get(tech)
                    source = "ent_tech"
        if not tech or value == 0:
            tech = None
            value = None
            source = "unknown"
        counts[source] += 1
        result[e["id"]] = {
            "tech_name": tech,
            "tech_id": value,
            "prefab_id": e["id"],
            "source": source,
        }
    (BASE / "data/entity-identifiers.json").write_text(
        json.dumps(result, indent=2) + "\n", encoding="utf-8"
    )
    (BASE / "evidence/entity-identifiers-method.json").write_text(
        json.dumps(
            {
                "method": "Symbolic names and numeric IDs from the supplied game TechType enum and world metadata, with exact-root TechTag fallback (enabled or not, as CraftData.GetTechType reads it) from existing AssetStudio dumps, then the EntTechData prefab-stem mapping the game itself caches per classId. Missing/None TechTypes remain unknown; prefab UUIDs are shown explicitly as prefab IDs rather than TechType IDs.",
                "counts": counts,
                "enum_sha256": hashlib.sha256(
                    (BASE / "evidence/TechType.cs").read_bytes()
                ).hexdigest(),
            },
            indent=2,
        )
        + "\n",
        encoding="utf-8",
    )
    print(counts)


if __name__ == "__main__":
    build()
