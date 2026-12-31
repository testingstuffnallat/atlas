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
from fs_utils import normalize_command, normalize_env, run_child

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
        # Parameters accepted as either an index or a name (a platform
        # or language argument): the integer conversion in the handler
        # is only one of its forms, so the type shown is Text.
        self.text_override = set()
        # Index values accepted beside a name domain (language 0..38
        # beside the language names), filled once the domain table
        # size is known.
        self.index_values = set()
        # Enum-domain filters proved by calls on the parsed value:
        # "allowed" (CraftData.IsAllowed blacklist), "known"
        # (KnownTech.Add excludes None), "recipe"
        # (TechData.GetIngredients only answers for recipe types).
        self.enum_filters = {}
        # Parameter matched against the GameObject names in a
        # serialized prefab array field on the handler component.
        self.prefab_fields = {}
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

    def add_range(self, index, low, high, low_exclusive=False, high_exclusive=False):
        # [low, high, low_exclusive, high_exclusive]; a guard such as
        # value > 0 proves an exclusive bound a plain [low, high]
        # pair cannot spell, so exclusivity is recorded beside it.
        current = self.ranges.setdefault(index, [None, None, False, False])
        if low is not None:
            if current[0] is None or low > current[0]:
                current[0], current[2] = low, low_exclusive
            elif low == current[0]:
                current[2] = current[2] or low_exclusive
        if high is not None:
            if current[1] is None or high < current[1]:
                current[1], current[3] = high, high_exclusive
            elif high == current[1]:
                current[3] = current[3] or high_exclusive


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


def _source_evidence(source, command, evidence, handler_type="", context=None):
    context = context or {}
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
    # its alias. An empty-string comparison proves nothing. A positive
    # Contains test on the argument is a substring gate, not an exact
    # value list, but its literal is the canonical value that passes
    # the gate, so it is listed; a negated Contains that rewrites the
    # input (appending a missing ".tour" extension) and literals with
    # path/extension punctuation are string manipulation, not values.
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
        r'([\w.\[\]() ]+?)\.Contains\(\s*"([^"]+)"\s*\)', source
    ):
        literal = match.group(2)
        if any(char in literal for char in "./\\ \t"):
            continue
        if source[: match.start()].rstrip().endswith("!"):
            continue
        literal_values(match.group(1), literal)
    # Switch cases, string and numeric, in both statement and
    # expression form. A numeric default arm proves one further
    # canonical value past a contiguous arm run (arms 1-4 with a
    # default arm: 5 is the value that selects the default outcome
    # deliberately, even though any other number reaches it too).
    for match in re.finditer(
        r"\bswitch\b\s*(?:\(\s*(?:\([\w.]+\)\s*)?([^)]*)\)\s*)?\{", source
    ):
        subject = match.group(1)
        if subject is None:
            # Expression form: int.Parse((string)n.data[0]) switch {
            before = source[max(0, match.start() - 120) : match.start()]
            subject = before
        index = expression_index(subject)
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
        text = "".join(body)
        for value in re.findall(r'case\s+"([^"]+)"\s*:', text):
            evidence.add_value(index, value)
        arms = [int(value) for value in re.findall(r"case\s+(-?\d+)\s*:", text)]
        arms += [
            int(value)
            for value in re.findall(r"(?:^|[{,])\s*(-?\d+)\s*=>", text)
        ]
        if arms:
            for value in sorted(set(arms)):
                evidence.add_value(index, str(value))
            if re.search(r"(?m)(?:^|[{,])\s*_\s*=>|^\s*default\s*:", text):
                ordered = sorted(set(arms))
                if ordered == list(range(ordered[0], ordered[-1] + 1)):
                    evidence.add_value(index, str(ordered[-1] + 1))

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

    # Subtitles.Add(key): only keys whose language entry carries
    # timed lines (a newline or delay/duration tag) play as
    # subtitles; the domain table is built from English.json, so it
    # is the English timed-key set (see key_domains).
    if handler_type.rsplit(".", 1)[-1].rsplit("+", 1)[-1] == "Subtitles" or re.search(
        r"\bSubtitles\.Add\(", source
    ):
        for match in re.finditer(
            r"\b(?:Subtitles\.)?Add\(\s*(?:\([\w.]+\)\s*)?([^,()]+(?:\[[^]]*\])?)\s*\)",
            source,
        ):
            index = expression_index(match.group(1))
            if index is not None:
                evidence.key_domains[index] = "SubtitleKey"

    # Language.GetKeysFor(translated): the argument is a translated
    # string, so the accepted values are the language file's values.
    # When the returned keys are then parsed as a TechType, only
    # values whose key is a TechType name can succeed. Both domains
    # are English-derived: in another language the same command
    # matches that language's strings instead.
    for match in re.finditer(
        r"\bGetKeysFor\(\s*([^,()]+(?:\[[^]]*\])?)", source
    ):
        index = expression_index(match.group(1))
        if index is None:
            continue
        if re.search(r"\bTechType\w*\.FromString\(|\bFromString\([^)]*out var techType", source):
            evidence.key_domains[index] = "TranslatedTechType"
        else:
            evidence.key_domains[index] = "TranslatedString"

    # A parameter matched against the string values of a static
    # enum-to-string dictionary, with the enum index accepted beside
    # the name (Enum.IsDefined): the dictionary initializer in the
    # handler type's field evidence lists the names, and the enum's
    # numeric values list the indices. A missing initializer is a
    # loud failure, never a silently empty value list.
    for match in re.finditer(
        r"foreach\s*\(\s*KeyValuePair<\s*([\w.]+)\s*,\s*string\s*>\s+(\w+)\s+in\s+(\w+)\s*\)",
        source,
    ):
        enum_written, pair, field = match.groups()
        equals = re.search(
            r"string\.Equals\(\s*(\w+)\s*,\s*" + re.escape(pair) + r"\.Value\b",
            source[match.end() : match.end() + 600],
        ) or re.search(
            r"string\.Equals\(\s*" + re.escape(pair) + r"\.Value\s*,\s*(\w+)\b",
            source[match.end() : match.end() + 600],
        )
        if not equals:
            continue
        index = expression_index(equals.group(1))
        if index is None:
            continue
        initializer = _field_initializer(context, handler_type, field)
        if initializer is None:
            raise ValueError(
                f"Console command {command!r} matches its argument against "
                f"the {field} table, but no field initializer was recorded "
                "for it; accepted values cannot be shown. Rebuild "
                "SchemaProbe and reimport Commands."
            )
        names = re.findall(r'"([^"]+)"', initializer)
        if not names:
            raise ValueError(
                f"Console command {command!r} matches its argument against "
                f"the {field} table, but its initializer lists no string "
                "values; accepted values cannot be shown. Reimport Commands."
            )
        for name in names:
            evidence.add_value(index, name)
        if re.search(
            r"Enum\.IsDefined\(\s*typeof\(\s*" + re.escape(enum_written) + r"\s*\)",
            source,
        ):
            domain = _resolve_enum(
                enum_written, handler_type, context.get("enums") or {}
            )
            values = (context.get("enum_values") or {}).get(domain or "", {})
            if not values:
                raise ValueError(
                    f"Console command {command!r} accepts {enum_written} "
                    "indices, but no numeric enum values were recorded; "
                    "accepted values cannot be shown. Rebuild SchemaProbe "
                    "and reimport Commands."
                )
            for value in sorted(values.values()):
                evidence.add_value(index, str(value))
        evidence.text_override.add(index)

    # A parameter matched against Language.GetLanguages() names with
    # a numeric index accepted beside the name: the Language domain
    # lists the names and the index values are added once the table
    # size is known.
    for match in re.finditer(
        r"\bstring\[\]\s+(\w+)\s*=\s*(?:[\w.]+\.)?GetLanguages\(\)", source
    ):
        array = match.group(1)
        # The array may be aliased before iteration
        # (string[] array = languages; foreach (string x in array)).
        arrays = {array}
        for alias, expr in assignments:
            if expr.strip() == array:
                arrays.add(alias)
        equals = re.search(
            r"foreach\s*\(\s*string\s+(\w+)\s+in\s+(?:\w+\s*=\s*)?(?:"
            + "|".join(re.escape(name) for name in sorted(arrays))
            + r")\b[^}]*?string\.Equals\(\s*(\w+)\s*,\s*\1\b",
            source,
            re.S,
        )
        if not equals:
            continue
        index = expression_index(equals.group(2))
        if index is None:
            continue
        evidence.key_domains[index] = "Language"
        if re.search(
            r"\bint\.TryParse\(\s*" + re.escape(equals.group(2)) + r"\b", source
        ):
            evidence.index_values.add(index)
            evidence.text_override.add(index)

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


    # Effective numeric ranges: a clamp applied to the parsed value,
    # a clamp in a direct callee the value is passed to, or a guard
    # comparison the handler enforces with a usage/error path. Track
    # which parameter(s) each local came from (direct alias,
    # parser-helper out variable, TryParse out variable, Parse
    # assignment, plain copy), then read those patterns over the
    # locals. A bare comparison that only selects behaviour
    # (debugMusic = result > 0) is not a range and is ignored.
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
        elif re.search(r"\b(?:Parse|ToInt32|ToInt64|ToSingle|ToDouble)\(", expr):
            index = expression_index(expr)
            if index is not None:
                origins.setdefault(name, set()).add(index)
    for match in re.finditer(
        r"\b(?:TryParseEnum<[\w.]+>|FromString)\(\s*(?:\([\w.]+\)\s*)?"
        r"([^,()]+(?:\[[^]]*\])?)\s*,\s*(?:out|ref)\s+(?:var\s+)?(\w+)",
        source,
    ):
        index = expression_index(match.group(1))
        if index is not None:
            origins.setdefault(match.group(2), set()).add(index)

    # Enum-domain filters: a call on the parsed enum value that
    # rejects part of the enum narrows the accepted values to the
    # rest. Only a variable that came from a parameter counts, so a
    # handler filtering its own iteration over every TechType
    # (unlockallbuildables) narrows no parameter.
    for pattern, kind in (
        (r"\bCraftData\.IsAllowed\(\s*(\w+)\s*\)", "allowed"),
        (r"\bKnownTech\.Add\(\s*(\w+)\b", "known"),
        (r"\bTechData\.GetIngredients\(\s*(\w+)\s*\)", "recipe"),
    ):
        for match in re.finditer(pattern, source):
            for index in origins.get(match.group(1), ()):
                evidence.enum_filters.setdefault(index, set()).add(kind)

    # A parameter matched against GameObject names in a serialized
    # prefab array: the loop reads field[i] into a local and
    # compares its .name with the argument. The array's pointers
    # are resolved from the essentials dump (see
    # create_prefab_values); the field name is recorded here.
    for match in re.finditer(
        r"\bGameObject\s+(\w+)\s*=\s*(\w+)\s*\[\s*\w+\s*\]", source
    ):
        local, field = match.groups()
        name_expr = (
            r"(?:\(\([\w.]+\)\s*|\([\w.]+\)\s*)?"
            + re.escape(local)
            + r"\)?\.name"
        )
        equals = re.search(
            r"string\.Equals\(\s*" + name_expr + r"\s*,\s*(\w+)\b",
            source,
        ) or re.search(
            r"string\.Equals\(\s*(\w+)\s*,\s*" + name_expr + r"\b",
            source,
        )
        if not equals:
            continue
        index = expression_index(equals.group(1))
        if index is not None:
            evidence.prefab_fields[index] = field

    # A filter matched as a substring of every prefab filename in
    # PrefabDatabase.prefabFiles: the filenames are the canonical
    # values that pass, as with a Contains literal.
    if "PrefabDatabase.prefabFiles" in source:
        for match in re.finditer(
            r"\.(?:IndexOf|Contains)\(\s*(\w+)\b", source
        ):
            index = expression_index(match.group(1))
            if index is not None:
                evidence.key_domains[index] = "PrefabFile"

    def number(text):
        value = float(text.rstrip("fF"))
        return int(value) if value == int(value) else value

    def bound(text, type_name):
        """A clamp bound: a numeric literal or a field's initializer."""
        text = text.strip()
        if re.fullmatch(r"-?[\d.]+f?", text):
            return number(text)
        if re.fullmatch(r"\w+", text):
            initializer = _field_initializer(context, type_name, text)
            if initializer:
                match = re.search(r"=\s*(-?[\d.]+f?)\s*;", initializer)
                if match:
                    return number(match.group(1))
        return None

    def clamp_ranges(text, var, type_name):
        """(low, high) pairs a clamp over var in text proves."""
        found = []
        var = re.escape(var)
        for match in re.finditer(
            r"\b(?:Mathf|Math)\.Clamp\(\s*" + var + r"\s*,\s*([\w.-]+f?)\s*,\s*([\w.-]+f?)\s*\)",
            text,
        ):
            low, high = bound(match.group(1), type_name), bound(
                match.group(2), type_name
            )
            if low is not None or high is not None:
                found.append((low, high))
        if re.search(r"\b(?:Mathf|Math)\.Clamp01\(\s*" + var + r"\s*\)", text):
            found.append((0, 1))
        for match in re.finditer(
            r"\b(?:Mathf|Math)\.Min\(\s*(?:"
            + var
            + r"\s*,\s*([\w.-]+f?)|([\w.-]+f?)\s*,\s*"
            + var
            + r")\s*\)",
            text,
        ):
            high = bound(match.group(1) or match.group(2), type_name)
            if high is not None:
                found.append((None, high))
        for match in re.finditer(
            r"\b(?:Mathf|Math)\.Max\(\s*(?:"
            + var
            + r"\s*,\s*([\w.-]+f?)|([\w.-]+f?)\s*,\s*"
            + var
            + r")\s*\)",
            text,
        ):
            low = bound(match.group(1) or match.group(2), type_name)
            if low is not None:
                found.append((low, None))
        return found

    for var, indices in origins.items():
        for low, high in clamp_ranges(source, var, handler_type):
            for index in indices:
                evidence.add_range(index, low, high)

    # A clamp in a direct callee: the handler passes a parsed local
    # to a method whose body clamps the corresponding parameter
    # (GraphicsUtil.SetFrameRate, NotificationManager.Add). The call
    # must name the callee's type or be an unqualified same-type
    # call, so a common method name alone proves nothing.
    for callee in context.get("callees") or []:
        method = str(callee.get("method", ""))
        callee_type = str(callee.get("type", ""))
        callee_source = callee.get("source") or ""
        parameters = callee.get("parameters") or []
        if not method or not callee_source or not parameters:
            continue
        simple_type = callee_type.rsplit(".", 1)[-1].rsplit("+", 1)[-1]
        for match in re.finditer(
            r"(?:([\w.]+)\.)?" + re.escape(method) + r"\s*\(", source
        ):
            prefix = match.group(1) or ""
            if prefix:
                if simple_type not in prefix.split("."):
                    continue
            elif callee_type != handler_type:
                continue
            args = _call_arguments(source, source.index("(", match.start()))
            for position, arg in enumerate(args):
                if position >= len(parameters):
                    break
                arg = arg.strip()
                indices = set(origins.get(arg, ()))
                direct = expression_index(arg)
                if direct is not None and re.search(r"\bParse\(", arg):
                    indices.add(direct)
                if not indices:
                    continue
                parameter_name = str(parameters[position].get("name", ""))
                if not parameter_name:
                    continue
                for low, high in clamp_ranges(
                    callee_source, parameter_name, callee_type
                ):
                    for index in indices:
                        evidence.add_range(index, low, high)

    # Guard comparisons: a parameter local compared against a
    # literal inside an if condition, in a handler that reports a
    # usage/error when the guard fails, proves the bound the
    # command enforces (radius > 0, width >= 1). Without the error
    # path a comparison only selects behaviour. A branch that
    # reassigns the guarded local is a correction branch: its
    # condition is the invalid case, so the bound inverts
    # (if (duration < 0) duration = 5 proves duration >= 0).
    if re.search(r"[Uu]sage:|AddError|Must specify", source):
        branches = []
        for match in re.finditer(r"\bif\s*\(", source):
            depth = 0
            start = source.index("(", match.start())
            condition = None
            body_at = None
            for position in range(start, len(source)):
                if source[position] == "(":
                    depth += 1
                elif source[position] == ")":
                    depth -= 1
                    if depth == 0:
                        condition = source[start + 1 : position]
                        body_at = position + 1
                        break
            if condition is None:
                continue
            rest = source[body_at:].lstrip()
            if rest.startswith("{"):
                depth = 0
                body = []
                for char in rest:
                    if char == "{":
                        depth += 1
                        if depth == 1:
                            continue
                    elif char == "}":
                        depth -= 1
                        if depth == 0:
                            break
                    body.append(char)
                body = "".join(body)
            else:
                body = rest.split(";", 1)[0]
            branches.append((condition, body))

        def guard(var, op, literal, body):
            if re.search(r"\b" + re.escape(var) + r"\s*(?<![=!<>])=(?!=)", body):
                op = {">": "<=", ">=": "<", "<": ">=", "<=": ">"}[op]
            for index in origins.get(var, ()):
                value = number(literal)
                if op == ">":
                    evidence.add_range(index, value, None, low_exclusive=True)
                elif op == ">=":
                    evidence.add_range(index, value, None)
                elif op == "<":
                    evidence.add_range(index, None, value, high_exclusive=True)
                else:
                    evidence.add_range(index, None, value)

        for condition, body in branches:
            for match in re.finditer(
                r"\b(\w+)\s*(>=|<=|>|<)\s*(-?[\d.]+f?)\b", condition
            ):
                guard(match.group(1), match.group(2), match.group(3), body)
            for match in re.finditer(
                r"\b(-?[\d.]+f?)\s*(>=|<=|>|<)\s*(\w+)\b", condition
            ):
                literal, op, var = match.groups()
                flipped = {">": "<", ">=": "<=", "<": ">", "<=": ">="}[op]
                guard(var, flipped, literal, body)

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



def _field_initializer(context, type_name, field):
    """Recorded initializer source for one field, or None.

    Matched by full type name when known, else by the type's simple
    name; an ambiguous simple-name match resolves to nothing rather
    than another type's table.
    """
    entries = [
        entry
        for entry in (context or {}).get("field_initializers") or []
        if entry.get("field") == field
    ]
    exact = [entry for entry in entries if entry.get("type") == type_name]
    if len(exact) == 1:
        return exact[0].get("source")
    simple = type_name.rsplit(".", 1)[-1].rsplit("+", 1)[-1]
    named = [
        entry
        for entry in entries
        if str(entry.get("type", "")).rsplit(".", 1)[-1].rsplit("+", 1)[-1]
        == simple
    ]
    return named[0].get("source") if len(named) == 1 else None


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


def _filtered_domain(handler, domain, filters, enums, key_domains, context):
    """Domain name for an enum parameter narrowed by filter calls.

    The narrowed member list is recorded in the shared context so
    extract() publishes it beside the full enum. A filter whose
    table cannot be read (no blacklist initializer, no recipe
    table) fails loudly rather than publishing the unfiltered list
    as accepted values the handler would reject.
    """
    if not filters:
        return domain
    command = handler.get("command", "")
    if "recipe" in filters:
        name = f"{domain}WithRecipe"
        values = (key_domains or {}).get(name)
        if not values:
            raise ValueError(
                f"Console command {command!r} only accepts {domain} "
                "values with a recipe, but no recipe table was "
                "exported; accepted values cannot be shown. "
                "Reimport Commands."
            )
        context.setdefault("filtered_domains", {})[name] = list(values)
        return name
    members = list(enums.get(domain) or [])
    name = domain
    if "allowed" in filters:
        # The exclusion fields are read from the IsAllowed callee
        # itself (blacklist in one game, exclusionList plus a
        # creative-mode list in the other), never assumed by name.
        # Their union is the set accepted in every game mode; a
        # mode-specific exclusion therefore also omits values the
        # other mode would accept, rather than listing values a
        # mode rejects.
        fields = []
        for callee in handler.get("callees") or []:
            if callee.get("method") == "IsAllowed":
                fields = re.findall(
                    r"\b(\w+)\.Contains\(\s*\w+\s*\)",
                    callee.get("source") or "",
                )
                break
        if not fields:
            # A handler whose helper calls IsAllowed may carry no
            # callee record of its own; the fields another handler's
            # IsAllowed callee proved are the same game's table.
            fields = list(context.get("allowed_fields") or ["blacklist"])
        blocked = []
        for field in fields:
            initializer = _field_initializer(context, "CraftData", field)
            excluded = (
                re.findall(r"\b" + re.escape(domain) + r"\.(\w+)", initializer)
                if initializer
                else []
            )
            if not excluded:
                raise ValueError(
                    f"Console command {command!r} rejects excluded "
                    f"{domain} values, but no {field} initializer was "
                    "recorded; accepted values cannot be shown. Rebuild "
                    "SchemaProbe and reimport Commands."
                )
            blocked += excluded
        members = [member for member in members if member not in set(blocked)]
        name += "Allowed"
    if "known" in filters:
        # KnownTech.Add returns false for None, so it is not an
        # accepted value even though it parses.
        members = [member for member in members if member != "None"]
        name += "Known"
    if not members:
        raise ValueError(
            f"Console command {command!r} has no accepted {domain} "
            "values after filtering; accepted values cannot be "
            "shown. Reimport Commands."
        )
    context.setdefault("filtered_domains", {})[name] = members
    return name


def _handler_parameters(
    handler,
    enums=None,
    teleport_tables=None,
    scene_values=None,
    key_domains=None,
    context=None,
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
    context = dict(context or {})
    context.setdefault("enums", enums or {})
    context.setdefault("callees", handler.get("callees") or [])
    for source in sources:
        _source_evidence(
            source, handler.get("command", ""), evidence, handler.get("type", ""), context
        )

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
        parameters = []
        for i, p in enumerate(typed):
            parameter = {
                "name": _clean_name(p.get("name"), i),
                "type": _type_label(str(p.get("type", ""))),
                "optional": bool(p.get("optional")),
            }
            if parameter["type"] == "Boolean":
                parameter["values"] = ["true", "false"]
            parameters.append(parameter)
        return parameters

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
        if index in evidence.text_override:
            type_label = "Text"
        parameter = {"name": name, "type": type_label, "optional": bool(optional)}
        if evidence.values.get(index):
            parameter["values"] = list(evidence.values[index])
        if type_label == "Boolean":
            # bool.Parse accepts exactly these spellings (any case);
            # the canonical pair is the whole accepted set.
            for value in ("true", "false"):
                if value not in parameter.setdefault("values", []):
                    parameter["values"].append(value)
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
            low, high, low_exclusive, high_exclusive = evidence.ranges[index]
            parameter["range"] = [low, high]
            if low_exclusive or high_exclusive:
                parameter["range_exclusive"] = [low_exclusive, high_exclusive]
        written = evidence.enum_types.get(index)
        if written and enums:
            domain = _resolve_enum(written, handler.get("type", ""), enums)
            if domain:
                parameter["domain"] = _filtered_domain(
                    handler, domain, evidence.enum_filters.get(index, set()),
                    enums, key_domains, context,
                )
        key_domain = evidence.key_domains.get(index)
        if index in evidence.prefab_fields:
            key_domain = "CreatePrefab"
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
                if index in evidence.index_values:
                    # The handler also accepts the entry's numeric
                    # index, in table order.
                    for position in range(len(key_domains[key_domain])):
                        value = str(position)
                        if value not in parameter.setdefault("values", []):
                            parameter["values"].append(value)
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
    missing = [
        key
        for key in ("registrations", "enums", "enum_values", "field_initializers")
        if key not in evidence
    ]
    if any("callees" not in handler for handler in evidence.get("handlers") or []):
        missing.append("handler callees")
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
    # A handler whose name differs only in case from a registered
    # command merges into the registered spelling rather than
    # listing both. The handler spelling is kept separately as
    # typed_name: DevConsole lookup is case-insensitive, but
    # dispatch builds the handler method name from the typed
    # casing verbatim, so only the handler's exact casing works
    # (disablepoolPurge registered, disablepoolpurge handler).
    registered_spelling = {}
    for registration in evidence.get("registrations", []):
        command = str(registration.get("command", "")).strip()
        if command:
            registered_spelling.setdefault(command.casefold(), command)

    def canonical(command):
        return registered_spelling.get(command.casefold(), command)

    context = {
        "field_initializers": evidence.get("field_initializers") or [],
        "enum_values": evidence.get("enum_values") or {},
        "filtered_domains": {},
        "allowed_fields": next(
            (
                re.findall(
                    r"\b(\w+)\.Contains\(\s*\w+\s*\)",
                    callee.get("source") or "",
                )
                for handler in evidence.get("handlers") or []
                for callee in handler.get("callees") or []
                if callee.get("method") == "IsAllowed"
            ),
            [],
        ),
    }

    for handler in evidence.get("handlers", []):
        typed = str(handler.get("command", "")).strip()
        command = canonical(typed)
        if not command:
            continue
        entry = by_command.setdefault(
            command, {"name": command, "parameters": [], "sources": []}
        )
        if typed and typed != command:
            spellings = entry.setdefault("_typed_spellings", [])
            if typed not in spellings:
                spellings.append(typed)
        source = f"{handler.get('type', '')}.{handler.get('method', '')}"
        if source not in entry["sources"]:
            entry["sources"].append(source)
        parameters = _handler_parameters(
            handler,
            evidence.get("enums") or {},
            teleport_tables,
            scene_values,
            key_domains,
            context,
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
                    if "range_exclusive" in old:
                        merged[i]["range_exclusive"] = old["range_exclusive"]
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
                    if "range_exclusive" in parameter:
                        entry["parameters"][i]["range_exclusive"] = parameter[
                            "range_exclusive"
                        ]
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
        spellings = entry.pop("_typed_spellings", [])
        if len(spellings) == 1:
            entry["typed_name"] = spellings[0]
        entry["usage"] = _usage(
            entry.get("typed_name", command), entry["parameters"]
        )
        commands.append(entry)
    enums = evidence.get("enums") or {}
    result = {
        "schema_version": 1,
        "commands": commands,
        # Member lists only for domains a parameter actually uses, so
        # a 793-member TechType list is stored once, not per parameter.
        "value_domains": {
            domain: (
                enums | (key_domains or {}) | context["filtered_domains"]
            )[domain]
            for command in commands
            for parameter in command["parameters"]
            if (domain := parameter.get("domain")) in enums
            or domain in (key_domains or {})
            or domain in context["filtered_domains"]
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


def language_value_domains(strings, tech_types=None):
    """Accepted values derived from one language file's entries.

    SubtitleKey: keys whose entry carries timed lines (a newline or
    a delay/duration tag), the only entries Subtitles.Add can play.
    TranslatedString: every distinct translated value, the set a
    Language.GetKeysFor argument can match. TranslatedTechType: the
    same restricted to entries whose key is a TechType name, for a
    handler that parses the returned keys as TechTypes. Matching in
    the game is case-insensitive, so duplicates differing only in
    case collapse to the first spelling, and whitespace-only values
    are omitted: a console argument cannot carry them and
    GetKeysFor("") matches nothing. The domains are derived from
    English.json; in another language the same commands match that
    language's strings, so these lists are English accepted values.
    """
    subtitle_keys = []
    translated = {}
    translated_tech = {}
    tech_type_keys = {name.casefold() for name in tech_types or []}
    for key, value in (strings or {}).items():
        if not isinstance(key, str) or not isinstance(value, str):
            continue
        if "\n" in value or re.search(
            r"<\s*(?:delay|duration)\s*=", value, re.I
        ):
            subtitle_keys.append(key)
        if not value.strip():
            continue
        translated.setdefault(value.casefold(), value)
        if key.casefold() in tech_type_keys:
            translated_tech.setdefault(value.casefold(), value)
    domains = {
        "SubtitleKey": sorted(subtitle_keys, key=str.casefold),
        "TranslatedString": sorted(translated.values(), key=str.casefold),
    }
    if tech_types:
        domains["TranslatedTechType"] = sorted(
            translated_tech.values(), key=str.casefold
        )
    return {name: values for name, values in domains.items() if values}


def recipe_tech_types(techdata_path, enum_values):
    """TechType names TechData.GetIngredients answers for.

    The TechData text asset lists numeric TechTypes with their
    ingredients; only entries with at least one real ingredient
    (a non-None TechType with a positive amount) are cached by the
    game, so only those are accepted recipe values. Numeric types
    map to names through the recorded enum values, never through
    declaration order.
    """
    if not techdata_path or not Path(techdata_path).is_file():
        return []
    from dump_parse import jsonc

    by_value = {
        value: name
        for name, value in (enum_values or {}).items()
    }
    values = []
    for entry in jsonc(Path(techdata_path)).get("entries") or []:
        ingredients = [
            ingredient
            for ingredient in entry.get("ingredients") or []
            if ingredient.get("techType") and ingredient.get("amount", 0) > 0
        ]
        name = by_value.get(entry.get("techType"))
        if ingredients and name and name not in values:
            values.append(name)
    return values


def prefab_file_values(prefabs_db):
    """Prefab filenames from the game's prefabs.db.

    Binary layout (PrefabDatabase.LoadPrefabDatabase): an Int32
    count, then per entry a BinaryReader string key (class ID) and
    a BinaryReader string value (filename). BinaryReader strings
    are 7-bit-encoded length-prefixed UTF-8. A truncated or
    malformed file raises rather than listing a partial table.
    """
    if not prefabs_db or not Path(prefabs_db).is_file():
        return []
    data = Path(prefabs_db).read_bytes()
    if len(data) < 4:
        raise ValueError("prefabs.db is truncated; prefab filenames cannot be shown.")
    (count,) = struct.unpack_from("<i", data, 0)
    offset = 4

    def read_string():
        nonlocal offset
        length = 0
        shift = 0
        while True:
            if offset >= len(data):
                raise ValueError(
                    "prefabs.db is truncated; prefab filenames cannot be shown."
                )
            byte = data[offset]
            offset += 1
            length |= (byte & 0x7F) << shift
            if not byte & 0x80:
                break
            shift += 7
            if shift > 28:
                raise ValueError(
                    "prefabs.db is malformed; prefab filenames cannot be shown."
                )
        if offset + length > len(data):
            raise ValueError(
                "prefabs.db is truncated; prefab filenames cannot be shown."
            )
        value = data[offset : offset + length].decode("utf-8")
        offset += length
        return value

    values = {}
    for _ in range(count):
        read_string()  # class ID key
        filename = read_string()
        if filename.strip():
            values.setdefault(filename.casefold(), filename)
    return sorted(values.values(), key=str.casefold)


def prefab_array_pointers(text, field):
    """(fileID, pathID) pointers in one serialized prefab array.

    Reads the AssetStudio MonoBehaviour dump section for the field:
    a GameObject[] header, its size, then one PPtr per entry. A
    missing field or a size/pointer mismatch raises, so a truncated
    dump (the script class unresolved) fails loudly instead of
    listing no prefabs.
    """
    match = re.search(
        r"GameObject\[\]\s+" + re.escape(field) + r"\b(.*?)(?=\n\t\w|\Z)",
        text,
        re.S,
    )
    if not match:
        raise ValueError(
            f"Serialized prefab array {field} was not in the essentials "
            "dump; create values cannot be shown. Reimport Commands."
        )
    section = match.group(1)
    size = re.search(r"int size = (\d+)", section)
    pointers = [
        (int(file_id), int(path_id))
        for file_id, path_id in re.findall(
            r"int m_FileID = (-?\d+)\s*\n\s*SInt64 m_PathID = (-?\d+)", section
        )
    ]
    if size is None or len(pointers) != int(size.group(1)):
        raise ValueError(
            f"Serialized prefab array {field} is incomplete in the "
            "essentials dump; create values cannot be shown. "
            "Reimport Commands."
        )
    return pointers


def resolve_prefab_names(pointers, serialized, references, index, scene_loader):
    """GameObject names for prefab pointers, or a loud failure.

    fileID 0 names the serialized file the component lives in;
    fileID n names the (n-1)th external that file references. The
    bundle carrying that serialized file is found through the
    bundle directory index, and its scene-transforms evidence
    names the GameObject at each pathID. Null/whitespace names are
    skipped and duplicates collapse case-insensitively, matching
    the handler's OrdinalIgnoreCase name comparison.
    """
    externals = (references or {}).get(serialized)
    names = {}
    scenes = {}
    for file_id, path_id in pointers:
        if file_id == 0:
            member = serialized
        else:
            if externals is None or not 1 <= file_id <= len(externals):
                raise ValueError(
                    f"Prefab pointer fileID {file_id} has no recorded "
                    f"external for {serialized}; create values cannot "
                    "be shown. Reimport Commands."
                )
            member = externals[file_id - 1]
        bundle = (index or {}).get(member)
        if bundle is None:
            raise ValueError(
                f"No bundle carries serialized file {member}; create "
                "values cannot be shown. Reimport Commands."
            )
        if bundle not in scenes:
            scenes[bundle] = scene_loader(bundle)
        objects = (scenes[bundle].get(member) or {}).get("objects") or {}
        entry = objects.get(str(path_id)) or {}
        name = entry.get("name") if entry.get("kind") == "GameObject" else None
        if name and name.strip():
            names.setdefault(name.casefold(), name)
        elif path_id != 0:
            raise ValueError(
                f"Prefab pointer {member} pathID {path_id} did not "
                "resolve to a named GameObject; create values cannot "
                "be shown. Reimport Commands."
            )
    return sorted(names.values(), key=str.casefold)


def create_prefab_values(
    evidence, dump_dir, references_path, bundle_dir, scene_loader
):
    """Accepted create values from every prefab-array handler.

    Handler types and array fields come from the handler evidence
    pattern, never a hardcoded component name. Each component's
    dump in the essentials export carries the array pointers, and
    assets.xml names the serialized file the component lives in.
    """
    wanted = {}
    for handler in evidence.get("handlers") or []:
        sources = [
            entry.get("source") or ""
            for entry in handler.get("sources") or []
        ] or [handler.get("source") or ""]
        for source in sources:
            for match in re.finditer(
                r"\bGameObject\s+(\w+)\s*=\s*(\w+)\s*\[\s*\w+\s*\]", source
            ):
                local, field = match.groups()
                if re.search(
                    r"string\.Equals\(\s*(?:"
                    + r"(?:\(\([\w.]+\)\s*|\([\w.]+\)\s*)?"
                    + re.escape(local)
                    + r"\)?\.name\s*,\s*\w+|\w+\s*,\s*"
                    + r"(?:\(\([\w.]+\)\s*|\([\w.]+\)\s*)?"
                    + re.escape(local)
                    + r"\)?\.name)\b",
                    source,
                ):
                    type_name = str(handler.get("type", ""))
                    simple = type_name.rsplit(".", 1)[-1].rsplit("+", 1)[-1]
                    wanted.setdefault(simple, set()).add(field)
    if not wanted:
        return []
    if not dump_dir or not Path(dump_dir).is_dir():
        raise ValueError(
            "A console command matches its argument against a "
            "serialized prefab array, but no essentials dump was "
            "exported; create values cannot be shown. Reimport Commands."
        )
    references = {}
    if references_path and Path(references_path).is_file():
        references = json.loads(
            Path(references_path).read_text(encoding="utf-8-sig")
        )
    from bundle_index import bundle_index

    index = bundle_index(bundle_dir) if bundle_dir else {}
    sources_by_asset = {}
    assets_xml = Path(dump_dir) / "assets.xml"
    if assets_xml.is_file():
        text = assets_xml.read_text(errors="replace", encoding="utf-8-sig")
        for name, path_id, source in re.findall(
            r"<Name>([^<]+)</Name>.*?<PathID>(-?\d+)</PathID>.*?"
            r"<Source>([^<]+)</Source>",
            text,
            re.S,
        ):
            sources_by_asset[(name, path_id)] = Path(source).name
    values = {}
    for type_name, fields in sorted(wanted.items()):
        dumps = sorted(Path(dump_dir).glob(f"{type_name} @*.txt"))
        if not dumps:
            raise ValueError(
                f"Prefab-array component {type_name} was not in the "
                "essentials dump; create values cannot be shown. "
                "Reimport Commands."
            )
        for dump in dumps:
            path_id = dump.stem.rsplit("@", 1)[-1].strip()
            serialized = sources_by_asset.get((type_name, path_id))
            if not serialized:
                raise ValueError(
                    f"Essentials asset list does not name the "
                    f"serialized file for {type_name} @{path_id}; "
                    "create values cannot be shown. Reimport Commands."
                )
            text = dump.read_text(errors="replace", encoding="utf-8-sig")
            for field in sorted(fields):
                pointers = prefab_array_pointers(text, field)
                for name in resolve_prefab_names(
                    pointers, serialized, references, index, scene_loader
                ):
                    values.setdefault(name.casefold(), name)
    return sorted(values.values(), key=str.casefold)


def key_domains(paths, language_dir=None, tours_dir=None, tech_types=None):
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
        english = Path(language_dir) / "English.json"
        if english.is_file():
            from dump_parse import jsonc

            strings = jsonc(english)
            domains.update(language_value_domains(strings, tech_types))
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
    parser.add_argument("--techdata", type=Path)
    parser.add_argument("--prefabs-db", type=Path)
    parser.add_argument("--essentials-dump", type=Path)
    parser.add_argument("--asset-references", type=Path)
    parser.add_argument("--bundle-dir", type=Path)
    parser.add_argument("--schemaprobe", type=Path)
    parser.add_argument("--assetstudio-dll", type=Path)
    parser.add_argument("--dotnet")
    args = parser.parse_args()
    scene_keys = None
    if args.addressables_catalog and args.addressables_catalog.is_file():
        from addressables_catalog import load, scene_keys as catalog_scene_keys

        scene_keys = set(catalog_scene_keys(load(args.addressables_catalog)))
    tech_types = None
    enum_values = {}
    recorded = None
    if args.evidence.is_file():
        recorded = json.loads(args.evidence.read_text(encoding="utf-8-sig"))
        tech_types = (recorded.get("enums") or {}).get("TechType")
        enum_values = (recorded.get("enum_values") or {}).get("TechType") or {}
    domains = key_domains(
        args.key_data, args.language_dir, args.tours_dir, tech_types
    )
    recipes = recipe_tech_types(args.techdata, enum_values)
    if recipes:
        domains["TechTypeWithRecipe"] = recipes
    prefab_files = prefab_file_values(args.prefabs_db)
    if prefab_files:
        domains["PrefabFile"] = prefab_files
    if recorded is not None:
        import subprocess
        import tempfile

        def scene_loader(bundle):
            if not args.schemaprobe or not args.dotnet:
                raise ValueError(
                    "SchemaProbe is needed to name create prefabs; "
                    "create values cannot be shown. Reimport Commands."
                )
            with tempfile.TemporaryDirectory() as temp:
                output = Path(temp) / "scene.json"
                run_child(
                    normalize_command([
                        args.dotnet,
                        str(args.schemaprobe),
                        "--scene-transforms",
                        str(args.assetstudio_dll),
                        str(output),
                        str(bundle),
                    ]),
                    check=True, retry_transient=True, logger=lambda m: print(m, flush=True),
                    env=normalize_env(dict(__import__("os").environ)),
                )
                return json.loads(output.read_text(encoding="utf-8-sig"))

        create_values = create_prefab_values(
            recorded,
            args.essentials_dump,
            args.asset_references,
            args.bundle_dir,
            scene_loader,
        )
        if create_values:
            domains["CreatePrefab"] = create_values
    extract(
        args.evidence,
        args.output,
        teleport_tables(args.teleport_data),
        scene_keys,
        domains,
    )


if __name__ == "__main__":
    main()
