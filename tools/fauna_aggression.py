#!/usr/bin/env python3
"""Structured fauna aggression/damage evidence from prefab components.

Component and field names come from decompiled Assembly-CSharp types
(AggressiveWhenSeePlayer, AggressiveToPilotingVehicle,
AggressiveWhenSeeTarget, AggressiveOnDamage, AttackCyclops,
AttackLargeTarget, *MeleeAttack, AttachAndSuck, EMPAttack,
RangedAttack, DamagePlayer*). Values are serialized prefab defaults
from the user's own game files; nothing is hard-coded per species, so
modded/added fauna classify by the same evidence.

A melee/damage component alone is not hostility: peaceful fauna carry
melee components for collisions. Hostility needs an aggression or
attack behaviour component. Hostile means proactive aggression
toward the player, a vehicle or another target. AggressiveOnDamage
alone is defensive: the creature only retaliates when provoked, so
it is flagged defensive/retaliatory-only and never hostile.
"""
import re

# component name -> (targets, retaliatory)
AGGRESSION_COMPONENTS = {
    "AggressiveWhenSeePlayer": (("player",), False),
    "AggressiveToPilotingVehicle": (("vehicle",), False),
    "AggressiveWhenSeeTarget": (("target",), False),
    "AggressiveOnDamage": (("attacker",), True),
    "AttackCyclops": (("cyclops",), False),
    "AttackLargeTarget": (("large_target",), False),
    "AttachAndSuck": (("player",), False),
    "EMPAttack": (("vehicle", "player"), False),
    "RangedAttack": (("target",), False),
    "CrawlerAttackLastTarget": (("target",), False),
}
ATTACK_SUFFIXES = ("MeleeAttack",)
DAMAGE_PLAYER_PREFIXES = ("DamagePlayer",)
FIELD_RE = re.compile(
    r"aggress|bite|attack|damage", re.I
)
CURVE_RE = re.compile(
    r"AnimationCurve (\w+)\n(.*?)(?=^\t[^\t]|\Z)", re.M | re.S
)


def _numeric(value):
    try:
        return float(value)
    except (TypeError, ValueError):
        return None


def _curves(documents):
    curves = {}
    for name, texts in (documents or {}).items():
        for text in texts or []:
            for curve_name, body in CURVE_RE.findall(text):
                if not FIELD_RE.search(curve_name):
                    continue
                points = [
                    [float(t), float(v)]
                    for t, v in re.findall(
                        r"float time = (-?[\d.]+).*?float value = (-?[\d.]+)",
                        body,
                        re.S,
                    )
                ]
                if points:
                    curves.setdefault(name, {})[curve_name] = points
    return curves


def aggression_evidence(scalars, documents=None):
    """Evidence dict for one TechType, or None when no fauna evidence."""
    scalars = scalars or {}
    components = []
    targets = set()
    retaliatory = False
    fields = {}
    for name, values in sorted(scalars.items()):
        values = values or {}
        relevant = {
            key: value
            for key, value in values.items()
            if FIELD_RE.search(key) and _numeric(value) is not None
        }
        if relevant:
            fields[name] = relevant
        if name in AGGRESSION_COMPONENTS:
            component_targets, component_retaliatory = AGGRESSION_COMPONENTS[name]
            components.append(name)
            targets.update(component_targets)
            retaliatory = retaliatory or component_retaliatory
        elif name.startswith(DAMAGE_PLAYER_PREFIXES):
            components.append(name)
            if "touch" in name.lower() or "contact" in name.lower():
                # Contact damage only hurts on touch: defensive,
                # not proactive hostility.
                targets.add("attacker")
                retaliatory = True
            else:
                targets.add("player")
        elif name.startswith("Aggressive"):
            components.append(name)
            targets.add("target")
        elif name.endswith(ATTACK_SUFFIXES):
            # Attack behaviour only counts beside aggression evidence;
            # recorded so damage values stay attributable.
            components.append(name)
    hostile = any(
        (name in AGGRESSION_COMPONENTS and name != "AggressiveOnDamage")
        or (
            name.startswith(DAMAGE_PLAYER_PREFIXES)
            and "touch" not in name.lower()
            and "contact" not in name.lower()
        )
        or (name.startswith("Aggressive") and name != "AggressiveOnDamage")
        for name in components
    )
    defensive = bool(not hostile and retaliatory and targets == {"attacker"})
    if not components and not fields:
        return None
    return {
        "hostile": hostile,
        "defensive": defensive,
        "retaliatory_only": defensive,
        "targets": sorted(targets),
        "components": sorted(set(components)),
        "fields": fields,
        "curves": _curves(documents),
    }


def merge_evidence(items):
    """Merge evidence across prefabs/entries for one TechType."""
    items = [item for item in items if item]
    if not items:
        return None
    merged = {
        "hostile": any(item["hostile"] for item in items),
        "defensive": False,
        "targets": sorted({t for item in items for t in item["targets"]}),
        "components": sorted({c for item in items for c in item["components"]}),
        "fields": {},
        "curves": {},
    }
    for item in items:
        for name, values in item["fields"].items():
            merged["fields"].setdefault(name, {}).update(values)
        for name, curves in item["curves"].items():
            merged["curves"].setdefault(name, {}).update(curves)
    merged["defensive"] = bool(
        not merged["hostile"] and set(merged["targets"]) == {"attacker"}
    )
    merged["retaliatory_only"] = merged["defensive"]
    return merged
