"""Shared parsers for AssetStudio dump text and comment-bearing JSON.

These were copy-pasted across the extractors with subtly different
semantics (indent, float handling, missing-field behaviour). The
variants are now explicit parameters of one implementation so a fix
lands everywhere; each extractor binds the variant it always had.
"""

import json
import math
import re
from pathlib import Path


def strip_json_comments(text):
    return re.sub(
        r'"(?:\\.|[^"\\])*"|//[^\n]*|/\*[\s\S]*?\*/',
        lambda m: "" if m[0].startswith(("//", "/*")) else m[0],
        text,
    )


def jsonc(path):
    """JSON with // and /* */ comments (game language/tech files)."""
    text = Path(path).read_text(encoding="utf-8-sig")
    return json.loads(strip_json_comments(text), strict=False)


def numeric_scalar(text, key, types=("float", "double"), required=False):
    """A typed numeric field, e.g. ``float maxHealth = 100``."""
    pattern = (
        r"^\s*(?:"
        + "|".join(re.escape(t) for t in types)
        + r") "
        + re.escape(key)
        + r" = ([-+\d.eE]+)"
    )
    match = re.search(pattern, text, re.M)
    if not match:
        if required:
            raise ValueError(key)
        return None
    return float(match.group(1))


def dump_scalar(text, key, indent=r"\t", floats=True, json_values=False):
    """An untyped dump field: ``<type> <key> = <value>``.

    Booleans and quoted strings decode as JSON. With ``json_values``
    any JSON value decodes and a trailing-f float is accepted;
    otherwise integers decode, floats decode only when ``floats``,
    and anything else stays a string. Missing fields return None.
    """
    match = re.search(
        r"^" + indent + r"(?:\w+ )?" + re.escape(key) + r" = (.*)$",
        text,
        re.M,
    )
    if not match:
        return None
    raw = match.group(1).strip() if json_values else match.group(1)
    if raw in ("True", "False"):
        return raw == "True"
    if json_values:
        try:
            return json.loads(raw)
        except ValueError:
            try:
                value = float(raw.rstrip("f"))
                return value if math.isfinite(value) else raw
            except ValueError:
                return raw
    if raw.startswith('"'):
        return json.loads(raw)
    try:
        if floats and any(c in raw for c in ".eE"):
            return float(raw)
        return int(raw)
    except ValueError:
        return raw


def goid(text):
    """GameObject PathID a component dump belongs to, or None."""
    match = re.search(
        r"PPtr<GameObject> m_GameObject\n\t\tint m_FileID = 0\n\t\tSInt64 m_PathID = (-?\d+)",
        text,
    )
    return int(match[1]) if match else None
