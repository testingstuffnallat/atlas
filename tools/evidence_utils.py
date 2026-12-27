"""Shared serialized-evidence parsing helpers for import extractors."""

import json
import math
import re

from dump_parse import dump_scalar


def scalar(text, name):
    return dump_scalar(text, name, indent=r"\s*", json_values=True)



def human(name):
    return (
        re.sub(r"(?<=[a-z0-9])(?=[A-Z])", " ", name.replace("_", " "))
        .strip()
        .capitalize()
    )



def number(text, name):
    match = re.search(r"\b" + re.escape(name) + r"\s*=\s*(-?[\d.]+)f?\s*;", text)
    return float(match[1]) if match else None



def curve(text, name):
    found = re.search(
        r"^\tAnimationCurve " + re.escape(name) + r"\n(.*?)(?=^\t[^\t]|\Z)",
        text,
        re.M | re.S,
    )
    if not found:
        return []
    values = []
    for block in re.split(r"^\t{4}\[\d+\]\n", found[1], flags=re.M)[1:]:
        record = {k: scalar(block, k) for k in ("time", "value", "inSlope", "outSlope")}
        if all(v is not None for v in record.values()):
            record["weightedMode"] = scalar(block, "weightedMode") or 0
            values.append(record)
    return values



def evaluate(keys, t):
    if not keys:
        return None
    if any(
        k.get("weightedMode", 0)
        or any(
            not isinstance(k[field], (int, float)) or not math.isfinite(k[field])
            for field in ("time", "value", "inSlope", "outSlope")
        )
        for k in keys
    ):
        raise ValueError(
            "Weighted or non-finite curve requires native Unity evaluation"
        )
    if t <= keys[0]["time"]:
        return keys[0]["value"]
    if t >= keys[-1]["time"]:
        return keys[-1]["value"]
    for a, b in zip(keys, keys[1:]):
        if a["time"] <= t <= b["time"]:
            dt = b["time"] - a["time"]
            u = (t - a["time"]) / dt
            return (
                (2 * u**3 - 3 * u * u + 1) * a["value"]
                + (u**3 - 2 * u * u + u) * dt * a["outSlope"]
                + (-2 * u**3 + 3 * u * u) * b["value"]
                + (u**3 - u * u) * dt * b["inSlope"]
            )
