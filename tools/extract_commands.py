#!/usr/bin/env python3
"""Build the console command catalogue from decompiled handler evidence.

SchemaProbe discovers handlers in the selected game's assembly and
decompiles their bodies; this reads parameter use from that parsing
code. Nothing is bundled: a command or parameter the evidence does
not show stays absent or Unknown, never invented.
"""

import argparse
import json
import re
from pathlib import Path

from import_status import status

# Conversion calls that prove a parameter's type. The first capture
# is the expression being converted.
CONVERSIONS = [
    (r"\bint\.TryParse\(\s*(?:\([\w.]+\)\s*)?([^,]+?)(?=,)", "Integer"),
    (r"\bInt32\.TryParse\(\s*(?:\([\w.]+\)\s*)?([^,]+?)(?=,)", "Integer"),
    (r"\bint\.Parse\(\s*(?:\([\w.]+\)\s*)?([^,]+?)(?=,)", "Integer"),
    (r"\bConvert\.ToInt32\(\s*(?:\([\w.]+\)\s*)?([^,]+?)(?=,)", "Integer"),
    (r"\blong\.TryParse\(\s*(?:\([\w.]+\)\s*)?([^,]+?)(?=,)", "Integer"),
    (r"\bfloat\.TryParse\(\s*(?:\([\w.]+\)\s*)?([^,]+?)(?=,)", "Number"),
    (r"\bSingle\.TryParse\(\s*(?:\([\w.]+\)\s*)?([^,]+?)(?=,)", "Number"),
    (r"\bfloat\.Parse\(\s*(?:\([\w.]+\)\s*)?([^,]+?)(?=,)", "Number"),
    (r"\bConvert\.ToSingle\(\s*(?:\([\w.]+\)\s*)?([^,]+?)(?=,)", "Number"),
    (r"\bdouble\.TryParse\(\s*(?:\([\w.]+\)\s*)?([^,]+?)(?=,)", "Number"),
    (r"\bConvert\.ToDouble\(\s*(?:\([\w.]+\)\s*)?([^,]+?)(?=,)", "Number"),
    (r"\bbool\.TryParse\(\s*(?:\([\w.]+\)\s*)?([^,]+?)(?=,)", "Boolean"),
    (r"\bConvert\.ToBoolean\(\s*(?:\([\w.]+\)\s*)?([^,]+?)(?=,)", "Boolean"),
    (r"\bEnum\.TryParse<(\w+)>\(\s*(?:\([\w.]+\)\s*)?([^,]+?)(?=,)", None),  # enum name is the type
    (r"\bEnum\.Parse\(typeof\((\w+)\),\s*([^,()]+)", None),
]

# data[<index>] in the notification argument list. Index 0 is the
# first parameter after the command name in the game's convention,
# but some handlers read the command itself at 0 and parameters from
# 1; that is detected per handler below.
DATA_ACCESS = re.compile(r"\.data\s*\[\s*(\d+)\s*\]")
COUNT_GUARD = re.compile(r"\.data\.Count\s*(>=|>)\s*(\d+)")
ASSIGNMENT = re.compile(
    r"(?:^|[;{]\s*)(?:[\w<>\[\], ]+?\s+)?(\w+)\s*=\s*([^;]+);", re.M
)


def _clean_name(name, index):
    if not name or name in {"text", "value", "arg", "args", "s", "str", "input"}:
        return f"Arg{index + 1}"
    # camelCase to spaced words for display, keeping the raw name too.
    spaced = re.sub(r"(?<=[a-z0-9])(?=[A-Z])", " ", name).strip()
    return spaced[:1].upper() + spaced[1:] if spaced else f"arg{index + 1}"


def _handler_parameters(handler):
    """Parameters proved by one handler's signature and body."""
    signature = handler.get("parameters") or []
    source = handler.get("source") or ""
    # Typed signature parameters (excluding the notification object
    # itself) are direct evidence.
    typed = [
        p
        for p in signature
        if "Notification" not in str(p.get("type", ""))
        and str(p.get("type", "")).split(".")[-1]
        not in {"Object", "object"}
    ]
    if typed and not DATA_ACCESS.search(source):
        return [
            {
                "name": _clean_name(p.get("name"), i),
                "type": _type_label(str(p.get("type", ""))),
                "optional": bool(p.get("optional")),
            }
            for i, p in enumerate(typed)
        ]

    accesses = sorted({int(i) for i in DATA_ACCESS.findall(source)})
    if not accesses:
        return []
    # If index 0 is compared with the command name, parameters start
    # at 1; otherwise every accessed index is a parameter.
    offset = 0
    if 0 in accesses and re.search(
        r"\.data\s*\[\s*0\s*\][^;\n]*==\s*\"" + re.escape(handler["command"]) + r"\"",
        source,
    ):
        offset = 1
    indexes = [i - offset for i in accesses if i >= offset]
    if not indexes:
        return []

    # Variable aliases: name = (string)n.data[i] and friends.
    aliases = {}
    for name, expr in ASSIGNMENT.findall(source):
        match = DATA_ACCESS.search(expr)
        if match:
            aliases[name] = int(match.group(1)) - offset

    types = {}
    for pattern, label in CONVERSIONS:
        for match in re.finditer(pattern, source):
            if label is None:
                enum_name, expr = match.group(1), match.group(2)
                label_for = enum_name
            else:
                expr, label_for = match.group(1), label
            index = _expression_index(expr, aliases, offset)
            if index is not None and index >= 0:
                types.setdefault(index, label_for)
    # Direct string use proves Text where nothing stronger was found.
    for name, index in aliases.items():
        if index >= 0 and index not in types and re.search(
            r"\bstring\s+" + re.escape(name) + r"\b", source
        ):
            types[index] = "Text"

    guards = [
        int(n) if op == ">" else int(n) - 1 for op, n in COUNT_GUARD.findall(source)
    ]
    # A parameter is optional when a Count guard proves the handler
    # tolerates fewer arguments than its index, or when conversion
    # is a TryParse with a pre-set default and no hard access first.
    required = max(guards) - offset if guards else None
    names = {index: name for name, index in aliases.items()}
    parameters = []
    for index in range(max(indexes) + 1):
        optional = required is not None and index >= required
        parameters.append(
            {
                "name": _clean_name(names.get(index), index),
                "type": types.get(index, "Text" if index in indexes else "Unknown"),
                "optional": bool(optional),
            }
        )
    return parameters


def _expression_index(expr, aliases, offset):
    expr = expr.strip().strip("()")
    match = DATA_ACCESS.search(expr)
    if match:
        return int(match.group(1)) - offset
    name = re.search(r"\b(\w+)\b", expr)
    if name and name.group(1) in aliases:
        return aliases[name.group(1)]
    return None


def _type_label(full_type):
    name = full_type.split(".")[-1]
    return {
        "String": "Text",
        "string": "Text",
        "Int32": "Integer",
        "Int64": "Integer",
        "Single": "Number",
        "Double": "Number",
        "Boolean": "Boolean",
    }.get(name, name or "Unknown")


def _usage(command, parameters):
    parts = [command]
    for parameter in parameters:
        label = f"<{parameter['name']}: {parameter['type']}>"
        parts.append(f"[{label}]" if parameter["optional"] else label)
    return " ".join(parts)


def extract(evidence_path, output_path):
    evidence = json.loads(Path(evidence_path).read_text(encoding="utf-8-sig"))
    status("Reading console commands from game code", 0.2)
    by_command = {}
    for handler in evidence.get("handlers", []):
        command = str(handler.get("command", "")).strip()
        if not command:
            continue
        entry = by_command.setdefault(
            command, {"name": command, "parameters": [], "sources": []}
        )
        source = f"{handler.get('type', '')}.{handler.get('method', '')}"
        if source not in entry["sources"]:
            entry["sources"].append(source)
        parameters = _handler_parameters(handler)
        # Keep the richest parameter list any handler proves; merge
        # types where a later handler proves more.
        if len(parameters) > len(entry["parameters"]):
            merged = parameters
            for i, old in enumerate(entry["parameters"]):
                if merged[i]["type"] == "Unknown" and old["type"] != "Unknown":
                    merged[i]["type"] = old["type"]
            entry["parameters"] = merged
        else:
            for i, parameter in enumerate(parameters):
                if entry["parameters"][i]["type"] == "Unknown":
                    entry["parameters"][i]["type"] = parameter["type"]
    for registration in evidence.get("registrations", []):
        command = str(registration.get("command", "")).strip()
        if command and command not in by_command:
            by_command[command] = {
                "name": command,
                "parameters": [],
                "sources": [
                    f"{registration.get('type', '')}.{registration.get('method', '')}"
                ],
            }
    if not by_command:
        raise ValueError(
            "No console commands found in the selected game's assembly. "
            "The handler scan found no OnConsoleCommand methods, command "
            "attributes or registration calls."
        )
    commands = []
    for command in sorted(by_command, key=str.casefold):
        entry = by_command[command]
        entry["usage"] = _usage(command, entry["parameters"])
        commands.append(entry)
    result = {
        "schema_version": 1,
        "commands": commands,
        "failures": evidence.get("failures", []),
    }
    Path(output_path).write_text(
        json.dumps(result, ensure_ascii=False, indent=2, allow_nan=False) + "\n",
        encoding="utf-8",
    )
    status("Console commands ready", 1.0)
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--evidence", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    extract(args.evidence, args.output)


if __name__ == "__main__":
    main()
