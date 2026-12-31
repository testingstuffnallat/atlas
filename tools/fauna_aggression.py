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
    # Proactive behaviours whose names carry no Aggressive/Attack
    # marker the generic rules below would catch. Spellings are the
    # decompiled type names, typos included.
    "Crash": (("player",), False),
    "PullCreatures": (("target", "player"), False),
    "MushroomAttack": (("target",), False),
    "SeaDragonAggressiveTowardsSharks": (("target", "player"), False),
    "GhostLeviatanVoid": (("player",), False),
    "RangedAttackLastTarget": (("target",), False),
    "LavaLiazardRangedAttack": (("target",), False),
    "RangeAttacker": (("target",), False),
}
# Infection-gated hostility: hostile, but only conditionally, so the
# evidence says so instead of reading as unconditional.
CONDITIONAL_COMPONENTS = {
    "Warper": ("player",),
    "WarperMeleeAttack": ("player",),
}
# Contact/radius hazards: they hurt on touch or proximity without
# seeking the player. Defensive, never proactive hostile, and known
# behaviour rather than unknown.
CONTACT_COMPONENTS = {
    "SeaTreaderMeleeAttack": ("player",),
    "ShockerMeleeAttack": ("player",),
    "JuvenileEmperorMeleeAttack": ("player",),
    "HangingStinger": ("player",),
    "Floater": ("player",),
    "DamagePlayerInRadius": ("player",),
}
ATTACK_SUFFIXES = ("MeleeAttack",)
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
    conditional = False
    contact = False
    proactive = False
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
            proactive = proactive or not component_retaliatory
        elif name in CONDITIONAL_COMPONENTS:
            components.append(name)
            targets.update(CONDITIONAL_COMPONENTS[name])
            conditional = True
            proactive = True
        elif name in CONTACT_COMPONENTS or name.startswith("DamagePlayer"):
            # DamagePlayerInRadius is the only DamagePlayer* type in
            # the game: a passive radius hazard, not aggression. An
            # unknown future DamagePlayer* is treated the same way
            # rather than as proactive hostility.
            components.append(name)
            targets.add("player")
            contact = True
        elif name.startswith("Aggressive") or name.endswith("AttackLastTarget"):
            # Subclasses of the aggression behaviours keep the
            # Aggressive prefix; *AttackLastTarget behaviours attack
            # the creature's last target proactively.
            components.append(name)
            targets.add("target")
            proactive = True
        elif name.endswith(ATTACK_SUFFIXES):
            # Attack behaviour only counts beside aggression evidence;
            # recorded so damage values stay attributable.
            components.append(name)
    hostile = proactive
    defensive = bool(not hostile and (retaliatory or contact))
    retaliatory_only = bool(
        not hostile and retaliatory and not contact and targets == {"attacker"}
    )
    # Numeric damage/aggression fields alone are not behaviour
    # evidence: known needs a behaviour component, so fauna with
    # only fields stay Unknown Behaviour.
    known = bool(hostile or defensive)
    if not components and not fields:
        return None
    return {
        "hostile": hostile,
        "defensive": defensive,
        "retaliatory_only": retaliatory_only,
        "conditional": conditional,
        "contact": contact,
        "known": known,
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
        "conditional": any(item.get("conditional") for item in items),
        "contact": any(item.get("contact") for item in items),
        "known": any(item.get("known", item["hostile"]) for item in items),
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
        not merged["hostile"]
        and any(item.get("defensive") for item in items)
    )
    merged["retaliatory_only"] = bool(
        merged["defensive"]
        and not merged["contact"]
        and set(merged["targets"]) == {"attacker"}
    )
    merged["known"] = bool(merged["known"] or merged["hostile"] or merged["defensive"])
    return merged
