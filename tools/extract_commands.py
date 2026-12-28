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
Literal values a parameter is compared or switched against are its
known values (a subcommand list, an "all" alternative); an enum
conversion names a value domain whose members SchemaProbe reads from
the assembly, and a clamp applied to the parsed value proves its
effective numeric range. No clamp or conversion means no proven
range or domain is shown. A handler
with no registration call, and a registration with no handler, are
both unreachable in the game's console, which only dispatches
registered commands to a listener; they stay listed with that
reason recorded instead of posing as usable commands.
"""

import argparse
import json
import math
import re
import struct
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

# Calls whose argument is a key into a serialized table. The
# capture is the key expression; the domain name keys the table
# read by key_domains().
KEY_DOMAIN_CALLS = [
    (r"\bPDAEncyclopedia\.(?:HasEntryData|Add)\(\s*([^,()]+(?:\[[^]]*\])?)", "PDAEncyclopedia"),
    (r"\bPDALog\.Add\(\s*([^,()]+(?:\[[^]]*\])?)", "PDALog"),
    (r"\bStoryGoal\.Execute\(\s*([^,()]+(?:\[[^]]*\])?)", "StoryGoal"),
    (r"\bNotifyGoalComplete\(\s*([^,()]+(?:\[[^]]*\])?)", "OnGoalUnlock"),
    (r"\bSetCurrentLanguage\(\s*([^,()]+(?:\[[^]]*\])?)", "Language"),
]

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
        self.values = {}
        self.ranges = {}
        self.enum_types = {}
        self.key_domains = {}
        self.locations = False
        self.scenes = False
        self.phototour = False
        self.usage = None

    def add_type(self, index, label):
        if label and label != "Unknown":
            self.types.setdefault(index, []).append(label)

    def add_name(self, index, name):
        if name:
            self.names.setdefault(index, []).append(name)

    def add_value(self, index, value):
        if value and value not in self.values.setdefault(index, []):
            self.values[index].append(value)

    def add_range(self, index, low, high):
        current = self.ranges.setdefault(index, [None, None])
        if low is not None:
            current[0] = low if current[0] is None else max(current[0], low)
        if high is not None:
            current[1] = high if current[1] is None else min(current[1], high)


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
    if ".locations" in source:
        evidence.locations = True
    if "RequestScenePrefab" in source or "LoadPrefabScene" in source:
        # The argument names a lightmapped prefab scene; the game's
        # scene-name table (SchemaProbe evidence) lists its values.
        evidence.scenes = True
    if "StartPhototour(" in source:
        # The first argument names a .tour file in the game's
        # phototours folder (the helper appends the extension).
        evidence.phototour = True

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
        for name in re.findall(r"\b(\w+)\b", expr):
            if name in aliases:
                return aliases[name]
        return None

    # Literal values compared against an argument: equality and
    # string.Equals in either order, and switch cases on the read or
    # its alias. Contains/StartsWith are substring tests, not value
    # lists, and an empty-string comparison proves nothing.
    def literal_values(expr, value):
        index = expression_index(expr)
        if index is not None:
            evidence.add_value(index, value)

    for match in re.finditer(
        r'([\w.\[\]() ]+?)\s*==\s*"([^"]+)"', source
    ):
        literal_values(match.group(1), match.group(2))
    for match in re.finditer(
        r'"([^"]+)"\s*==\s*([\w.\[\]() ]+?)(?=[)&|;{])', source
    ):
        literal_values(match.group(2), match.group(1))
    for match in re.finditer(
        r'\bstring\.Equals\(\s*(?:\([\w.]+\)\s*)?([^,()]+(?:\[[^]]*\])?)\s*,\s*"([^"]+)"',
        source,
    ):
        literal_values(match.group(1), match.group(2))
    for match in re.finditer(
        r'\bstring\.Equals\(\s*"([^"]+)"\s*,\s*(?:\([\w.]+\)\s*)?([^,()]+(?:\[[^]]*\])?)',
        source,
    ):
        literal_values(match.group(2), match.group(1))
    for match in re.finditer(
        r'\bswitch\s*\(\s*(?:\([\w.]+\)\s*)?([^)]+)\)\s*\{', source
    ):
        index = expression_index(match.group(1))
        if index is None:
            continue
        depth = 0
        body = []
        for char in source[match.end() - 1 :]:
            if char == "{":
                depth += 1
            elif char == "}":
                depth -= 1
                if depth == 0:
                    break
            body.append(char)
        for value in re.findall(r'case\s+"([^"]+)"\s*:', "".join(body)):
            evidence.add_value(index, value)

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
                if label is None:
                    evidence.enum_types[index] = match.group(1)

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
        written = declared.group(1) if declared else match.group(1)
        evidence.add_type(index, _type_label(written))
        evidence.enum_types[index] = written.removesuffix("Extensions")

    # Key-domain calls: the argument is a key into a serialized
    # game table, so that table's keys are its accepted values.
    # Detection is by the API the handler calls, never by command
    # name; the tables themselves are read from the import's own
    # dumps (see key_domains below).
    for pattern, domain in KEY_DOMAIN_CALLS:
        for match in re.finditer(pattern, source):
            index = expression_index(match.group(1))
            if index is not None:
                evidence.key_domains[index] = domain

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


    # Effective numeric ranges: a clamp applied to the parsed value.
    # Track which parameter(s) each local came from (direct alias,
    # parser-helper out variable, TryParse out variable, plain copy),
    # then read Clamp/Clamp01/Min/Max over those locals. A comparison
    # alone (value > 0 enabling a mode) is not a range and is ignored.
    origins = {name: {index} for name, index in aliases.items()}
    for pattern in (PARSER_HELPER, NOTIFICATION_GETTER):
        for match in pattern.finditer(source):
            open_paren = source.index("(", match.start())
            args = _call_arguments(source, open_paren)
            if len(args) >= 3:
                out = re.search(r"(?:out|ref)\s+(?:var\s+)?(\w+)", args[2])
                if out:
                    origins.setdefault(out.group(1), set()).add(int(match.group(2)))
    for match in re.finditer(
        r"\b(?:TryParse|Parse)\(\s*(?:\([\w.]+\)\s*)?([^,()]+(?:\[[^]]*\])?)"
        r"\s*,\s*(?:out|ref)\s+(?:var\s+)?(\w+)",
        source,
    ):
        index = expression_index(match.group(1))
        if index is not None:
            origins.setdefault(match.group(2), set()).add(index)
    for name, expr in assignments:
        expr = expr.strip()
        if re.fullmatch(r"\w+", expr) and expr in origins:
            origins.setdefault(name, set()).update(origins[expr])

    def number(text):
        value = float(text.rstrip("fF"))
        return int(value) if value == int(value) else value

    def clamped(var, low, high):
        for index in origins.get(var, ()):
            evidence.add_range(index, low, high)

    for match in re.finditer(
        r"\b(?:Mathf|Math)\.Clamp\(\s*(\w+)\s*,\s*(-?[\d.]+f?)\s*,\s*(-?[\d.]+f?)\s*\)",
        source,
    ):
        clamped(match.group(1), number(match.group(2)), number(match.group(3)))
    for match in re.finditer(r"\b(?:Mathf|Math)\.Clamp01\(\s*(\w+)\s*\)", source):
        clamped(match.group(1), 0, 1)
    for match in re.finditer(
        r"\b(?:Mathf|Math)\.Min\(\s*(\w+)\s*,\s*(-?[\d.]+f?)\s*\)", source
    ):
        clamped(match.group(1), None, number(match.group(2)))
    for match in re.finditer(
        r"\b(?:Mathf|Math)\.Max\(\s*(\w+)\s*,\s*(-?[\d.]+f?)\s*\)", source
    ):
        clamped(match.group(1), number(match.group(2)), None)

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



def _resolve_enum(written, handler_type, enums):
    """Full enum type name for a conversion as written in a handler.

    Exact and suffix matches win; same-named enums are disambiguated
    by the handler's declaring type or namespace, and an ambiguous
    name resolves to nothing rather than the wrong member list.
    """
    candidates = [
        full
        for full in enums
        if full == written
        or full.replace("+", ".") == written
        or full.replace("+", ".").endswith("." + written)
    ]
    # A handler inside a namespace resolves an unqualified name to
    # that namespace's enum before a global one (Story.GoalType over
    # GoalType), and a nested enum to its declaring type's.
    for candidate in candidates:
        declaring = candidate.rsplit("+", 1)[0]
        if declaring == handler_type:
            return candidate
        namespace = candidate.rsplit(".", 1)[0] if "." in candidate else ""
        if namespace and handler_type.startswith(namespace + "."):
            return candidate
    if len(candidates) == 1:
        return candidates[0]
    return written if written in enums else None


def _handler_parameters(
    handler, enums=None, teleport_tables=None, scene_values=None, key_domains=None
):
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
        if evidence.scenes and index == 0 and name.startswith("Arg"):
            name = "Scene"
        parameter = {"name": name, "type": type_label, "optional": bool(optional)}
        if evidence.values.get(index):
            parameter["values"] = list(evidence.values[index])
        if evidence.scenes and scene_values and type_label == "Text" and index == 0:
            for value in scene_values:
                if value not in parameter.setdefault("values", []):
                    parameter["values"].append(value)
        if evidence.locations and type_label == "Text" and index == 0:
            # The handler matches the argument against a serialized
            # locations table (biome/goto); its names are the values.
            # Biome and goto carry separate tables, so the table is
            # chosen by the handler type (BiomeConsoleCommand reads
            # BiomeCommandData), never merged. A locations handler
            # with no matching table fails the import instead of
            # silently listing no accepted values.
            values = _teleport_table(handler, teleport_tables or {})
            if not values:
                raise ValueError(
                    f"Console command {handler.get('command', '')!r} reads a "
                    "serialized locations table, but no matching "
                    "TeleportCommandData table was exported; accepted "
                    "values cannot be shown. Reimport Commands."
                )
            for value in values:
                if value not in parameter.setdefault("values", []):
                    parameter["values"].append(value)
        if type_label in {"Number", "Integer"} and index in evidence.ranges:
            parameter["range"] = evidence.ranges[index]
        written = evidence.enum_types.get(index)
        if written and enums:
            domain = _resolve_enum(written, handler.get("type", ""), enums)
            if domain:
                parameter["domain"] = domain
        key_domain = evidence.key_domains.get(index)
        if key_domain is None and evidence.phototour and index == 0:
            key_domain = "PhotoTour"
        if key_domain and type_label == "Text" and "domain" not in parameter:
            if key_domains is not None and not key_domains.get(key_domain):
                # Same loud failure as the locations tables: a
                # key-domain parameter published with no accepted
                # values is the silent gap this extraction exists
                # to close.
                raise ValueError(
                    f"Console command {handler.get('command', '')!r} reads "
                    f"keys from the {key_domain} table, but no keys were "
                    "exported; accepted values cannot be shown. "
                    "Reimport Commands."
                )
            if key_domains and key_domains.get(key_domain):
                parameter["domain"] = key_domain
        parameters.append(parameter)

    for flag in evidence.flags:
        parameters.append({"name": flag, "type": "Flag", "optional": True})
    return parameters


def _usage(command, parameters):
    parts = [command]
    for parameter in parameters:
        label = f"<{parameter['name']}: {parameter['type']}>"
        parts.append(f"[{label}]" if parameter["optional"] else label)
    return " ".join(parts)


def extract(
    evidence_path,
    output_path,
    teleport_tables=None,
    catalog_scene_keys=None,
    key_domains=None,
):
    evidence = json.loads(Path(evidence_path).read_text(encoding="utf-8-sig"))
    # Evidence without enum member lists or registrations came from a
    # SchemaProbe older than the allowed-values extraction. Publishing
    # it would silently list no values, ranges or unreachable commands
    # (the exact stale-helper failure this guards), so fail the import
    # instead: rebuilding SchemaProbe and reimporting Planning is the
    # fix, and a Failed Import label says so where a blank list cannot.
    missing = [key for key in ("registrations", "enums") if key not in evidence]
    if missing:
        raise ValueError(
            "Console command evidence is missing "
            + " and ".join(missing)
            + "; the SchemaProbe that produced it predates allowed-value "
            "extraction. Rebuild SchemaProbe and reimport Planning."
        )
    if evidence.get("handlers") and not evidence.get("enums"):
        raise ValueError(
            "Console command evidence has handlers but no enum member "
            "lists; allowed values cannot be shown. Rebuild SchemaProbe "
            "and reimport Planning."
        )
    status("Reading console commands from game code", 0.2)
    # Scene names come from the game's own name-to-scene table in
    # code; when the Addressables catalog is available, a name whose
    # scene path is absent from the catalog cannot load and is not
    # listed as a working value.
    scene_values = []
    for scene in evidence.get("scenes") or []:
        name, path = scene.get("name"), scene.get("path")
        if not name:
            continue
        if catalog_scene_keys is not None and path not in catalog_scene_keys:
            continue
        if name not in scene_values:
            scene_values.append(name)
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
        parameters = _handler_parameters(
            handler,
            evidence.get("enums") or {},
            teleport_tables,
            scene_values,
            key_domains,
        )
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
                for value in old.get("values", []):
                    if value not in merged[i].setdefault("values", []):
                        merged[i]["values"].append(value)
                if "range" in old and "range" not in merged[i]:
                    merged[i]["range"] = old["range"]
                if "domain" in old and "domain" not in merged[i]:
                    merged[i]["domain"] = old["domain"]
            entry["parameters"] = merged
        else:
            for i, parameter in enumerate(parameters):
                if entry["parameters"][i]["type"] in {"Unknown", "Text"}:
                    entry["parameters"][i]["type"] = parameter["type"]
                for value in parameter.get("values", []):
                    if value not in entry["parameters"][i].setdefault("values", []):
                        entry["parameters"][i]["values"].append(value)
                if "range" in parameter and "range" not in entry["parameters"][i]:
                    entry["parameters"][i]["range"] = parameter["range"]
                if "domain" in parameter and "domain" not in entry["parameters"][i]:
                    entry["parameters"][i]["domain"] = parameter["domain"]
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
    # Reachability: the console only dispatches a registered command
    # to its listener, so a handler nobody registers and a
    # registration with no handler both do nothing when typed. An
    # attribute or callback handler is registered by construction.
    # With no registration evidence at all, reachability is unknown
    # and nothing is marked.
    if evidence.get("registrations"):
        handler_commands = {
            canonical(str(h.get("command", "")).strip()).casefold()
            for h in evidence.get("handlers", [])
            if str(h.get("command", "")).strip()
        }
        self_registered = {
            canonical(str(h.get("command", "")).strip()).casefold()
            for h in evidence.get("handlers", [])
            if h.get("via") in {"attribute", "callback"}
        }
        for command, entry in by_command.items():
            if command.casefold() not in handler_commands:
                entry["unavailable"] = "no-handler"
            elif (
                command.casefold() not in registered_spelling
                and command.casefold() not in self_registered
            ):
                entry["unavailable"] = "not-registered"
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
    enums = evidence.get("enums") or {}
    result = {
        "schema_version": 1,
        "commands": commands,
        # Member lists only for domains a parameter actually uses, so
        # a 793-member TechType list is stored once, not per parameter.
        "value_domains": {
            domain: (enums | (key_domains or {}))[domain]
            for command in commands
            for parameter in command["parameters"]
            if (domain := parameter.get("domain")) in enums
            or domain in (key_domains or {})
        },
        "failures": evidence.get("failures", []),
    }
    Path(output_path).write_text(
        json.dumps(result, ensure_ascii=False, indent=2, allow_nan=False) + "\n",
        encoding="utf-8",
    )
    status("Console commands ready", 1.0)
    return result


def _teleport_table(handler, tables):
    """Location names for one handler from the exported tables.

    Tables are keyed by asset name (BiomeCommandData,
    GotoCommandData). The handler type names its table
    (BiomeConsoleCommand, GotoConsoleCommand). No handler match
    resolves to nothing rather than another table's values, and
    the caller fails the import instead of listing no values.
    """
    if not tables:
        return []
    handler_type = str(handler.get("type", "")).rsplit(".", 1)[-1]
    prefix = handler_type.removesuffix("ConsoleCommand").casefold()
    for name, values in tables.items():
        if name.removesuffix("CommandData").casefold() == prefix:
            return values
    return []


def _aligned_string(data, offset):
    """One Unity-serialized string at offset, or None if invalid."""
    if offset + 4 > len(data):
        return None
    (length,) = struct.unpack_from("<i", data, offset)
    offset += 4
    if length < 0 or length > 4096 or offset + length > len(data):
        return None
    try:
        value = data[offset : offset + length].decode("utf-8")
    except UnicodeDecodeError:
        return None
    return value, offset + ((length + 3) // 4) * 4


def _teleport_table_dat(data):
    """(asset name, location names) from a raw MonoBehaviour dump.

    TeleportCommandData assets are ScriptableObjects in
    resources.assets, so AssetStudio dumps them as raw .dat, not
    the .txt form scene MonoBehaviours get. The serialized layout
    is the MonoBehaviour header (GameObject and script pointers,
    enabled flag), m_Name, then the locations array of
    name/Vector3 pairs. The whole file must parse exactly, so
    unrelated .dat dumps in the same export never match.
    """
    # Header: PPtr m_GameObject (12), m_Enabled + padding (4),
    # PPtr m_Script (12); m_Name follows at offset 28.
    if len(data) < 32:
        return None
    parsed = _aligned_string(data, 28)
    if parsed is None:
        return None
    name, offset = parsed
    if not name or offset + 4 > len(data):
        return None
    (count,) = struct.unpack_from("<i", data, offset)
    offset += 4
    if count <= 0 or count > 10000:
        return None
    values = []
    for _ in range(count):
        parsed = _aligned_string(data, offset)
        if parsed is None:
            return None
        value, offset = parsed
        if not value or offset + 12 > len(data):
            return None
        position = struct.unpack_from("<3f", data, offset)
        if not all(math.isfinite(component) for component in position):
            return None
        offset += 12
        if value not in values:
            values.append(value)
    if offset != len(data):
        return None
    return name, values


def _teleport_table_txt(path, text):
    """(asset name, location names) from a text MonoBehaviour dump."""
    if "locations" not in text:
        return None
    values = []
    for value in re.findall(
        r'string name = "([^"]+)"[^\n]*\n(?:[^\n]*\n){0,3}?\s*Vector3 position',
        text,
    ):
        if value not in values:
            values.append(value)
    if not values:
        return None
    match = re.search(r'string m_Name = "([^"]+)"', text)
    name = match.group(1) if match else path.name.split(" @")[0]
    return name, values


def teleport_tables(paths):
    """Location tables from TeleportCommandData AssetStudio dumps.

    Keyed by asset name so biome and goto keep their separate
    tables. Both dump forms are read: .txt for scene
    MonoBehaviours and raw .dat for the ScriptableObject assets
    in resources.assets.
    """
    tables = {}
    for path in paths or []:
        files = (
            sorted(
                file
                for file in Path(path).rglob("*")
                if file.suffix in {".txt", ".dat"}
            )
            if Path(path).is_dir()
            else [Path(path)]
        )
        for file in files:
            if not file.is_file():
                continue
            if file.suffix == ".dat":
                parsed = _teleport_table_dat(file.read_bytes())
            else:
                parsed = _teleport_table_txt(
                    file, file.read_text(errors="replace", encoding="utf-8-sig")
                )
            if parsed is None:
                continue
            name, values = parsed
            # The same asset can be exported from several sources;
            # keep the first table seen for each asset name.
            tables.setdefault(name, values)
    return tables


def _dump_string_keys(section):
    return [
        json.loads(match)
        for match in re.findall(
            r'^\s*string key = ("(?:\\.|[^"\\])*")', section, re.M
        )
    ]


def _pda_list_keys(text, name):
    parts = text.split(f"List`1 {name}", 1)
    if len(parts) < 2:
        return []
    section = parts[1].split("\n\tList`1 ", 1)[0]
    keys = _dump_string_keys(section)
    expected = re.search(r"int size = (\d+)", section)
    if expected and len(keys) != int(expected.group(1)):
        raise ValueError(
            f"Incomplete PDA {name} array: {len(keys)}/{expected.group(1)}"
        )
    return [key for key in keys if key.strip()]


def _story_goal_field_keys(text):
    """Keys of serialized StoryGoal fields in one MonoBehaviour dump."""
    keys = []
    lines = text.splitlines()
    for index, line in enumerate(lines):
        block = re.match(r"^(\t*)StoryGoal \w+\s*$", line)
        if not block:
            continue
        indent = len(block.group(1))
        for child in lines[index + 1 :]:
            child_indent = len(child) - len(child.lstrip("\t"))
            if child.strip() and child_indent <= indent:
                break
            match = re.match(
                r'^\t+string key = ("(?:\\.|[^"\\])*")\s*$', child
            )
            if match:
                key = json.loads(match.group(1))
                if key.strip():
                    keys.append(key)
                break
    return keys


def key_domains(paths, language_dir=None, tours_dir=None):
    """Accepted key values from the import's own serialized tables.

    PDAData carries the encyclopedia and PDA log key lists; the
    goal tables, the on-goal unlock table and serialized StoryGoal
    fields carry story goal keys (a StoryGoal.Execute key is
    whichever of those the goal type selects, so the domain is
    their union). Language values are the language file names the
    game itself enumerates, and photo tour values are the .tour
    file names in its phototours folder. Nothing is hardcoded:
    a modified install's tables list their own keys.
    """
    encyclopedia, log, on_goal, goal_keys = [], [], [], []
    for path in paths or []:
        files = (
            sorted(Path(path).rglob("*.txt"))
            if Path(path).is_dir()
            else [Path(path)]
        )
        for file in files:
            if not file.is_file():
                continue
            component = re.split(r"\s*@|_#", file.stem)[0]
            text = file.read_text(
                errors="replace", encoding="utf-8-sig"
            ).replace("\r\n", "\n")
            if component.startswith("PDAData"):
                encyclopedia += _pda_list_keys(text, "encyclopedia")
                log += _pda_list_keys(text, "log")
            elif component == "OnGoalUnlockData":
                on_goal += [
                    json.loads(match)
                    for match in re.findall(
                        r'^\s*string goal = ("(?:\\.|[^"\\])*")', text, re.M
                    )
                ]
            elif component.endswith("GoalData"):
                goal_keys += _dump_string_keys(text)
            goal_keys += _story_goal_field_keys(text)

    def unique(values):
        return list(dict.fromkeys(values))

    domains = {
        "PDAEncyclopedia": unique(encyclopedia),
        "PDALog": unique(log),
        "OnGoalUnlock": unique(on_goal),
        "StoryGoal": sorted(
            set(goal_keys) | set(on_goal) | set(log) | set(encyclopedia),
            key=str.casefold,
        ),
    }
    if language_dir and Path(language_dir).is_dir():
        domains["Language"] = sorted(
            file.stem for file in Path(language_dir).glob("*.json")
        )
    if tours_dir and Path(tours_dir).is_dir():
        domains["PhotoTour"] = sorted(
            file.stem for file in Path(tours_dir).glob("*.tour")
        )
    return {name: values for name, values in domains.items() if values}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--evidence", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--teleport-data", type=Path, action="append", default=[])
    parser.add_argument("--key-data", type=Path, action="append", default=[])
    parser.add_argument("--language-dir", type=Path)
    parser.add_argument("--tours-dir", type=Path)
    parser.add_argument("--addressables-catalog", type=Path)
    args = parser.parse_args()
    scene_keys = None
    if args.addressables_catalog and args.addressables_catalog.is_file():
        from addressables_catalog import load, scene_keys as catalog_scene_keys

        scene_keys = set(catalog_scene_keys(load(args.addressables_catalog)))
    extract(
        args.evidence,
        args.output,
        teleport_tables(args.teleport_data),
        scene_keys,
        key_domains(args.key_data, args.language_dir, args.tours_dir),
    )


if __name__ == "__main__":
    main()
