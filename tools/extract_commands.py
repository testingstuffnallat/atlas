#!/usr/bin/env python3
"""Build the console command catalogue from decompiled handler evidence.

SchemaProbe discovers handlers in the selected game's assembly and
decompiles their bodies, following the notification object into
helper methods a handler forwards it to. This reads parameter use
from that parsing code. Nothing is bundled: a command or parameter
the evidence does not show stays absent or Unknown, never invented.

Parameter evidence, strongest first: an authored usage string in the
handler ("Usage: ency id/all [verbose]"), argument-count guards,
parser-helper calls that take the notification and an index
(DevConsole.ParseFloat(n, 0, ...), TryGetNotificationInt(n, 1)),
direct reads of the argument table (n.data[0], or a local alias of
it such as Hashtable data = n.data; data[0]), and conversion calls
applied to those reads (int.Parse, Utils.TryParseEnum<TechType>).
"""

import argparse
import json
import re
from pathlib import Path

from import_status import status

# Conversion calls that prove a parameter's type. The capture is the
# expression being converted; single-argument Parse forms count too.
CONVERSIONS = [
    (r"\b(?:int|Int32|long|Int64)\.(?:Try)?Parse\(\s*(?:\([\w.]+\)\s*)?([^,()]+?)(?=[,)])", "Integer"),
    (r"\bConvert\.ToInt(?:32|64)\(\s*(?:\([\w.]+\)\s*)?([^,()]+?)(?=[,)])", "Integer"),
    (r"\b(?:float|Single|double|Double)\.(?:Try)?Parse\(\s*(?:\([\w.]+\)\s*)?([^,()]+?)(?=[,)])", "Number"),
    (r"\bConvert\.To(?:Single|Double)\(\s*(?:\([\w.]+\)\s*)?([^,()]+?)(?=[,)])", "Number"),
    (r"\b(?:bool|Boolean)\.(?:Try)?Parse\(\s*(?:\([\w.]+\)\s*)?([^,()]+?)(?=[,)])", "Boolean"),
    (r"\bConvert\.ToBoolean\(\s*(?:\([\w.]+\)\s*)?([^,()]+?)(?=[,)])", "Boolean"),
    # Enum conversions: the enum name is the parameter type. The
    # generic argument may be qualified (NotificationManager.Group).
    (r"\bTryParseEnum<([\w.]+)>\(\s*(?:\([\w.]+\)\s*)?([^,()]+?)(?=[,)])", None),
    (r"\bEnum\.TryParse<([\w.]+)>\(\s*(?:\([\w.]+\)\s*)?([^,()]+?)(?=[,)])", None),
    (r"\bEnum\.(?:Try)?Parse\(typeof\(([\w.]+)\),\s*([^,()]+)", None),
]

# Parser helpers that read one argument by index: ParseFloat(n, 0, ...)
# and friends, on any declaring type or none. The type word in the
# method name is the parameter type.
PARSER_HELPER = re.compile(
    r"\b(?:Try)?Parse(Float|Double|Int|Integer|Long|Bool|Boolean|String|Text)"
    r"\s*\(\s*\w+\s*,\s*(\d+)\s*([,)])"
)
# TryGetNotificationString(n, 0), TryGetNotificationInt(n, 1, 0), ...
NOTIFICATION_GETTER = re.compile(
    r"\bTryGetNotification(String|Text|Int|Integer|Float|Double|Bool|Boolean)"
    r"\s*\(\s*\w+\s*,\s*(\d+)\s*([,)])"
)
# TryFindNotificationFlag(n, "heap") scans every argument for a literal.
NOTIFICATION_FLAG = re.compile(
    r"\bTryFindNotificationFlag\s*\(\s*\w+\s*,\s*\"([^\"]+)\""
)

HELPER_TYPES = {
    "Float": "Number",
    "Double": "Number",
    "Int": "Integer",
    "Integer": "Integer",
    "Long": "Integer",
    "Bool": "Boolean",
    "Boolean": "Boolean",
    "String": "Text",
    "Text": "Text",
}

GENERIC_NAMES = {
    "text", "value", "arg", "args", "s", "str", "input", "obj", "val",
    "num", "result", "flag", "data", "_",
}

# name = expression; declarations included, comparisons excluded.
ASSIGNMENT = re.compile(r"\b(\w+)\s*(?<![=!<>])=(?!=)\s*([^;]+);")
USAGE = re.compile(r'"[Uu]sage:\s*([^"]+)"')


def _clean_name(name, index):
    if not name:
        return f"Arg{index + 1}"
    base = re.sub(r"\d+$", "", name)
    if base.lower() in GENERIC_NAMES or name == "_":
        return f"Arg{index + 1}"
    spaced = re.sub(r"(?<=[a-z0-9])(?=[A-Z])", " ", name.replace("_", " ")).strip()
    spaced = re.sub(r"\s+", " ", spaced)
    return spaced[:1].upper() + spaced[1:] if spaced else f"Arg{index + 1}"


def _type_label(full_type):
    name = full_type.split(".")[-1].split("+")[-1]
    return {
        "String": "Text",
        "string": "Text",
        "Int32": "Integer",
        "Int64": "Integer",
        "Single": "Number",
        "Double": "Number",
        "Boolean": "Boolean",
    }.get(name, name or "Unknown")


def _call_arguments(source, open_paren):
    """Argument texts of the call whose '(' is at open_paren."""
    depth = 0
    args = []
    current = []
    in_string = False
    escaped = False
    for char in source[open_paren:]:
        if escaped:
            escaped = False
            current.append(char)
            continue
        if char == "\\" and in_string:
            escaped = True
            current.append(char)
            continue
        if char == '"':
            in_string = not in_string
            current.append(char)
            continue
        if in_string:
            current.append(char)
            continue
        if char == "(":
            depth += 1
            if depth > 1:
                current.append(char)
            continue
        if char == ")":
            depth -= 1
            if depth == 0:
                args.append("".join(current).strip())
                return args
            current.append(char)
            continue
        if char == "," and depth == 1:
            args.append("".join(current).strip())
            current = []
            continue
        current.append(char)
    return args


class _Evidence:
    """Parameter evidence merged across every source of one handler."""

    def __init__(self):
        self.types = {}
        self.names = {}
        self.required = set()
        self.required_weak = set()
        self.optional = set()
        self.optional_strong = set()
        self.optional_toggle = set()
        self.accessed = set()
        self.flags = []
        self.usage = None

    def add_type(self, index, label):
        if label and label != "Unknown":
            self.types.setdefault(index, []).append(label)

    def add_name(self, index, name):
        if name:
            self.names.setdefault(index, []).append(name)


def _usage_parameters(source, command, accessed_count=0):
    """Parameters named by an authored usage string, if one is present.

    "Usage: ency id/all [verbose]" proves two parameters, the second
    optional. Tokens after a "where" clause describe values, not
    further parameters, and a format placeholder for the command name
    itself ("Usage: {0} mode [scale]") is skipped.
    """
    for match in USAGE.finditer(source):
        text = match.group(1).strip().strip("'")
        tokens = text.split()
        if not tokens:
            continue
        if tokens[0].strip("<>[]'").casefold() in {
            command.casefold(),
            "{0}",
        } or tokens[0].endswith(command):
            tokens = tokens[1:]
        elif (
            accessed_count
            and len(
                tokens[: next(
                    (i for i, t in enumerate(tokens) if t.casefold().startswith("where")),
                    len(tokens),
                )]
            )
            == accessed_count + 1
            and not tokens[0].startswith(("[", "<"))
        ):
            # The usage string names a different command spelling
            # than the handler ("removenotification ...",
            # "renderdebugmode [mode]"); the extra leading token is
            # that name, not a parameter.
            tokens = tokens[1:]
        parameters = []
        for token in tokens:
            token = token.strip(",;")
            if token.casefold() in {"where", "where:"}:
                break
            optional = token.startswith("[") and token.endswith("]")
            name = token.strip("[]<>'\"")
            if not name or name in {"{0}", "{1}"}:
                continue
            parameters.append((name, optional))
        if parameters:
            return parameters
    return None


def _source_evidence(source, command, evidence):
    # Locals aliasing the argument table: Hashtable data = n.data;
    containers = {"data"}
    assignments = ASSIGNMENT.findall(source)
    for name, expr in assignments:
        if re.fullmatch(r"\w+\.data", expr.strip()):
            containers.add(name)
    container_alt = "|".join(re.escape(c) for c in sorted(containers))
    access = re.compile(
        r"(?:\.data|(?<![\w.])(?:" + container_alt + r"))\s*\[\s*(\d+)\s*\]"
    )
    count = re.compile(
        r"(?:\.data|(?<![\w.])(?:" + container_alt + r"))\.Count"
        r"\s*(==|!=|>=|<=|>|<)\s*(\d+)"
    )
    # A local holding the count: int count = n.data.Count; count > 0
    count_locals = {
        name
        for name, expr in assignments
        if re.search(r"\.data\.Count\b", expr)
    }
    guards = [(op, int(n)) for op, n in count.findall(source)]
    for local in count_locals:
        guards += [
            (op, int(n))
            for op, n in re.findall(
                r"\b" + re.escape(local) + r"\s*(==|!=|>=|<=|>|<)\s*(\d+)", source
            )
        ]

    evidence.accessed.update(int(i) for i in access.findall(source))

    # Variable aliases of individual arguments, for names and for
    # conversion calls applied to the variable rather than the read.
    aliases = {}
    for name, expr in assignments:
        match = access.search(expr)
        if match:
            index = int(match.group(1))
            aliases[name] = index
            evidence.add_name(index, name)
            if re.search(r"\bstring\s+" + re.escape(name) + r"\b", source):
                evidence.add_type(index, "Text")

    def expression_index(expr):
        match = access.search(expr)
        if match:
            return int(match.group(1))
        name = re.search(r"\b(\w+)\b", expr.strip())
        if name and name.group(1) in aliases:
            return aliases[name.group(1)]
        return None

    for pattern, label in CONVERSIONS:
        for match in re.finditer(pattern, source):
            if label is None:
                type_label = _type_label(match.group(1))
                expr = match.group(2)
            else:
                type_label, expr = label, match.group(1)
            index = expression_index(expr)
            if index is not None:
                evidence.add_type(index, type_label)

    # TechTypeExtensions.FromString(text, out var techType) and kin:
    # the out variable's declared type is the parameter type.
    for match in re.finditer(
        r"\b(\w+)\.FromString\(\s*([^,()]+?)\s*,\s*(?:out|ref)\s+(?:var\s+)?(\w+)",
        source,
    ):
        index = expression_index(match.group(2))
        if index is None:
            continue
        declared = re.search(
            r"\b(\w+)\s+" + re.escape(match.group(3)) + r"\b", source
        )
        evidence.add_type(
            index, _type_label(declared.group(1)) if declared else match.group(1)
        )

    # Parser helpers and notification getters read by index. An
    # explicit default argument proves the parameter may be omitted;
    # a getter tolerates absence by construction. A parser call with
    # no default proves required only when the handler reports an
    # error or usage for its absence, which the usage string and
    # count guards below also cover.
    for pattern in (PARSER_HELPER, NOTIFICATION_GETTER):
        for match in pattern.finditer(source):
            index = int(match.group(2))
            evidence.accessed.add(index)
            evidence.add_type(index, HELPER_TYPES[match.group(1)])
            open_paren = source.index("(", match.start())
            args = _call_arguments(source, open_paren)
            if len(args) >= 3:
                out = re.search(r"(?:out|ref)\s+(?:var\s+)?([\w.]+)", args[2])
                if out:
                    evidence.add_name(index, out.group(1).split(".")[-1])
            if pattern is NOTIFICATION_GETTER or len(args) >= 4:
                evidence.optional_strong.add(index)
            elif re.search(
                r"else\s*\{[^}]*?(?:ErrorMessage|Usage|Must specify|Invalid)",
                source[match.end():match.end() + 600],
                re.S,
            ):
                evidence.required.add(index)
            elif (">", index) not in guards:
                # No default and no count guard in this source: the
                # parameter is needed for the command to act, unless
                # stronger evidence elsewhere says otherwise.
                evidence.required_weak.add(index)

    for match in NOTIFICATION_FLAG.finditer(source):
        if match.group(1) not in evidence.flags:
            evidence.flags.append(match.group(1))

    # Argument-count guards. Count <= k / Count < k+1 with the handler
    # bailing out, and Count >= k wrapping the reads, prove the first
    # k parameters required. Count > k wrapping a read of k proves
    # that parameter may be omitted. Count == k is ambiguous on its
    # own (exact arity, or a list-when-omitted branch), so it only
    # proves optionality here; usage strings settle the rest.
    for op, n in guards:
        if op == "<=":
            evidence.required.update(range(n + 1))
        elif op == "<":
            evidence.required.update(range(n))
        elif op == ">=":
            evidence.required.update(range(n))
        elif op == "!=":
            evidence.required.update(range(n))
        elif op == ">":
            evidence.optional.add(n)
        elif op == "==":
            evidence.optional.update(range(n))

    # A read nothing in this source guards is weak evidence the
    # parameter is required. A Count > index or Count == index + 1
    # guard in the same source, or a toggle ternary that falls back
    # when the argument table is absent, proves the opposite there.
    toggle = re.search(r"(?:\.data == null|Count <= 0)\)?\s*\?", source)
    for index in set(access.findall(source)):
        index = int(index)
        if toggle:
            evidence.optional_toggle.add(index)
        elif (">", index) not in guards and ("==", index + 1) not in guards:
            evidence.required_weak.add(index)

    usage = _usage_parameters(
        source, command, len({int(i) for i in access.findall(source)})
    )
    if usage and evidence.usage is None:
        evidence.usage = usage


def _handler_parameters(handler):
    """Parameters proved by one handler and the helpers it forwards to."""
    signature = handler.get("parameters") or []
    sources = [
        entry.get("source") or ""
        for entry in handler.get("sources") or []
        if entry.get("source")
    ]
    if not sources and handler.get("source"):
        sources = [handler["source"]]

    evidence = _Evidence()
    for source in sources:
        _source_evidence(source, handler.get("command", ""), evidence)

    if not evidence.accessed and not evidence.flags:
        # Typed signature parameters (excluding the notification
        # object itself) are direct evidence when the body reads no
        # argument table.
        typed = [
            p
            for p in signature
            if "Notification" not in str(p.get("type", ""))
            and str(p.get("type", "")).split(".")[-1] not in {"Object", "object"}
        ]
        return [
            {
                "name": _clean_name(p.get("name"), i),
                "type": _type_label(str(p.get("type", ""))),
                "optional": bool(p.get("optional")),
            }
            for i, p in enumerate(typed)
        ]

    count = max(evidence.accessed) + 1 if evidence.accessed else 0
    if evidence.usage:
        count = max(count, len(evidence.usage))

    parameters = []
    for index in range(count):
        # Strongest type evidence wins; a conversion to a specific
        # type beats a plain string read, and later sources (helpers
        # that actually parse) beat the forwarding handler.
        labels = evidence.types.get(index, [])
        specific = [label for label in labels if label != "Text"]
        if len(set(specific)) > 1:
            # The handler accepts more than one form (a radius or a
            # TechType); neither conversion alone is the type.
            type_label = "Text"
        else:
            type_label = specific[-1] if specific else (labels[-1] if labels else "Text")

        usage_name = None
        usage_optional = None
        if evidence.usage and index < len(evidence.usage):
            usage_name, usage_optional = evidence.usage[index]
            # A usage token that names a type ("TechType", "BiomeType")
            # is the parameter type as well as its name.
            if type_label == "Text" and re.fullmatch(r"[A-Z]\w*Type", usage_name):
                type_label = usage_name

        names = evidence.names.get(index, [])
        if usage_name:
            name = re.sub(
                r"(^|[/|])([a-z])",
                lambda m: m.group(1) + m.group(2).upper(),
                usage_name,
            )
        else:
            name = _clean_name(names[-1] if names else None, index)

        if usage_optional is not None:
            optional = usage_optional
        elif index in evidence.optional_toggle:
            optional = True
        elif index in evidence.required:
            optional = False
        elif index in evidence.optional_strong:
            optional = True
        elif index in evidence.required_weak:
            optional = False
        elif index in evidence.optional:
            optional = True
        else:
            # An unguarded read of a parameter nothing proves
            # optional is required: omitting it throws or the
            # handler cannot proceed.
            optional = False
        parameters.append(
            {"name": name, "type": type_label, "optional": bool(optional)}
        )

    for flag in evidence.flags:
        parameters.append({"name": flag, "type": "Flag", "optional": True})
    return parameters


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
    # Registration spelling is what a player types, so a handler whose
    # name differs only in case from a registered command merges into
    # the registered spelling rather than listing both.
    registered_spelling = {}
    for registration in evidence.get("registrations", []):
        command = str(registration.get("command", "")).strip()
        if command:
            registered_spelling.setdefault(command.casefold(), command)

    def canonical(command):
        return registered_spelling.get(command.casefold(), command)

    for handler in evidence.get("handlers", []):
        command = canonical(str(handler.get("command", "")).strip())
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
                if merged[i]["type"] in {"Unknown", "Text"} and old["type"] not in {
                    "Unknown",
                    "Text",
                }:
                    merged[i]["type"] = old["type"]
            entry["parameters"] = merged
        else:
            for i, parameter in enumerate(parameters):
                if entry["parameters"][i]["type"] in {"Unknown", "Text"}:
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
