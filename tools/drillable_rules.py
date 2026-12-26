"""Recover drilling rules from serialized components, never wiki overrides."""

import math
import re
import xml.etree.ElementTree as ET


def drillable_fields(text, geometry, name):
    def integer(field):
        match = re.search(r"^\s*SInt32 " + field + r" = (-?\d+)\s*$", text, re.M)
        return int(match[1]) if match else None

    resources = re.findall(
        r"SInt32 techType = (\d+)\s+float chance = ([\d.eE+-]+)", text
    )
    low, high = integer("minResourcesToSpawn"), integer("maxResourcesToSpawn")
    count = None
    xml = geometry / "assets.xml"
    if xml.is_file():
        # Count renderer assets, not filename matches or MonoScript metadata.
        count = sum(
            a.findtext("Type") == "MeshRenderer" for a in ET.parse(xml).getroot()
        )
    health = None
    for field in ("health", "healthPerChunk", "chunkHealth", "healthPerPiece"):
        match = re.search(
            r"^\s*(?:float|SInt32) " + field + r" = ([\d.eE+-]+)\s*$", text, re.M
        )
        if match:
            health = float(match[1])
            break
    fields = {"Acquisition method": "Drilling"}
    if health is not None and math.isfinite(health):
        fields["Health per drillable piece"] = f"{health:g}"
    if resources:
        fields["Deposit resources"] = ", ".join(
            dict.fromkeys(name(t) for t, _ in resources)
        )
        fields["Deposit chance parameters"] = "; ".join(
            f"{name(t)}: {c}" for t, c in resources
        )
    if low is not None and high is not None and 0 <= low < high:
        fields["Deposit minimum rolls"] = str(low)
        fields["Deposit maximum rolls exclusive"] = str(high)
        fields["Yield per broken piece"] = f"{low}–{high - 1}"
        if count:
            fields["Deposit mesh pieces"] = str(count)
            fields["Deposit chunks"] = str(count)
            # ChooseRandomResource tests entries in order and stops at
            # the first success, so entry i succeeds with probability
            # chance_i * product(1 - chance_j for j < i); any remainder
            # spawns nothing. Rolls per broken piece are a uniform
            # integer Random.Range with an exclusive upper bound, mean
            # (low + high - 1) / 2. Expected whole-deposit yield is
            # therefore pieces * mean rolls * success probability,
            # aggregated when several entries name the same resource
            # (the ion-crystal deposit lists it twice). This covers
            # non-guaranteed and multi-resource deposits, including
            # both kyanite prefabs, which stay separate by entity.
            chances = [float(c) for _, c in resources]
            if resources and all(math.isfinite(c) and c >= 0 for c in chances):
                mean_rolls = (low + high - 1) / 2
                remaining = 1.0
                expected = {}
                for (tech, _), chance in zip(resources, chances):
                    probability = remaining * min(chance, 1.0)
                    remaining *= 1.0 - min(chance, 1.0)
                    label = name(tech)
                    expected[label] = expected.get(label, 0.0) + (
                        count * mean_rolls * probability
                    )
                fields["Deposit expected yield"] = "; ".join(
                    f"{label}: {value:g}" for label, value in expected.items()
                )
                fields["Deposit yield basis"] = (
                    "Ordered chance tests per roll; integer Random.Range "
                    "upper bound exclusive; pieces × mean rolls × success probability"
                )
                if remaining == 0.0:
                    fields["Whole deposit yield"] = (
                        f"{low * count}–{(high - 1) * count}"
                    )
    return fields, {
        "resources": resources,
        "min": low,
        "max_exclusive": high,
        "mesh_pieces": count,
        "health": health,
    }
