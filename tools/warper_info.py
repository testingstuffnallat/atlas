#!/usr/bin/env python3
"""Derive final Warper tech-info for the item-data section.

Item Properties and Filters owns tech-info.json, so Warper actor and
spawner properties are joined here from prefab evidence rather than
rewritten later by Encyclopedia Statistics.
"""

import argparse
import json
from pathlib import Path

from evidence_utils import curve, evaluate, human, number


def read(path, default):
    try:
        return json.loads(Path(path).read_text(encoding="utf-8-sig"))
    except (OSError, ValueError):
        return default


def warper_properties(prefabs, code_dir):
    actor = prefabs.get("by_tech", {}).get("Warper", {})
    spawner = prefabs.get("by_tech", {}).get("WarperSpawner", {})
    result = {}
    for component, values in actor.get("scalars", {}).items():
        for field in (
            "maxHealth",
            "health",
            "biteInterval",
            "damageThreshold",
            "minWarpInterval",
            "maxWarpInterval",
        ):
            if field in values:
                result["Warper actor, " + component + ", " + human(field)] = str(
                    values[field]
                )
    for component, values in spawner.get("scalars", {}).items():
        if component == "WarperSpawner":
            for field, value in values.items():
                if not field.startswith("m_") and isinstance(
                    value, (int, float, bool, str)
                ):
                    result["Spawner, " + human(field)] = str(value)
    for text in actor.get("documents", {}).get("WarperMeleeAttack", []):
        keys = curve(text, "attackDamage")
        if keys:
            result["Warper actor, Melee damage source"] = (
                "WarperMeleeAttack.attackDamage evaluated at target infection amount"
            )
            try:
                result["Warper actor, Infection / melee damage"] = "; ".join(
                    f"{t:g}: {evaluate(keys, t):.4g}"
                    for t in [0.0, 0.33, 0.5, 0.67, 1.0]
                )
            except ValueError:
                result["Warper actor, Melee curve"] = (
                    "See serialized curve keys; native Unity evaluation required"
                )
    code = (
        (code_dir / "Warper.cs").read_text(encoding="utf-8-sig")
        if (code_dir / "Warper.cs").is_file()
        else ""
    )
    if (v := number(code, "kAttackInfectionThreshold")) is not None:
        result["Warper actor, Attack infection threshold"] = str(v)
    return result


def update_warper_info(info, prefabs, metadata, code_dir):
    properties = warper_properties(prefabs, code_dir)
    if not properties:
        return info
    by_tech = info.setdefault("by_tech", {})
    base = {**by_tech.get("Warper", {}), **properties}
    by_tech["Warper"] = base
    by_tech["WarperSpawner"] = {
        **base,
        "Object role": "Spawn controller; actor statistics describe the Warper it creates",
    }
    for entity in metadata.get("types", []):
        if entity.get("tech") == "WarperSpawner":
            info.setdefault("by_entity", {})[entity["id"]] = dict(
                by_tech["WarperSpawner"]
            )
    return info



def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("tech-info", "prefab-data", "metadata", "code", "output"):
        parser.add_argument("--" + name, type=Path, required=True)
    args = parser.parse_args()
    document = update_warper_info(
        read(args.tech_info, {}),
        read(args.prefab_data, {}),
        read(args.metadata, {}),
        args.code,
    )
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_text(
        json.dumps(document, ensure_ascii=False) + "\n", encoding="utf-8"
    )


if __name__ == "__main__":
    main()
