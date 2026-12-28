"""Shared event text rules for both games' story extractors.

The Subnautica extractor (extract_events.py) and the Below Zero
reference builder (below_zero_reference.py) must title and filter
events identically; these helpers were copy-pasted between them.
"""

import re

# Explicit name rule for empty PDA catalogue placeholders. A placeholder
# referenced by story data the extractor can see is published with
# internal placeholder metadata only (no title suffix, tag, filter or
# bucket); an unreferenced one stays hidden. The empty-message
# check at the call site is what keeps a real entry with such a name
# visible. Delimited token, not only a prefix: Call_Test1 counts,
# Contest_Log and Testament_Log do not.
PLACEHOLDER_KEY = re.compile(
    r"(?i)(?:^|[_\-])(test|deprecated|unused|obsolete)(?=$|[_\-]|\d)"
)
# StoryGoal parent fields that listen for a goal instead of triggering it.
LISTENER_FIELD_PREFIXES = (
    "disableOn",
    "branchOn",
    "listenFor",
    "prerequisite",
)


def clean(value):
    # Unity subtitle timing and formatting controls are not visible dialogue.
    return re.sub(r"<[^>]*>", "", str(value)).strip()


def _normalised_event_text(value):
    return " ".join(str(value).casefold().split()).strip(" .!?")


def _event_fallback_title(key):
    text = key.removeprefix("world:").removeprefix("Log_").replace("_", " ")
    text = re.sub(r"(?<=[a-z0-9])(?=[A-Z])|(?<=[A-Z])(?=[A-Z][a-z])", " ", text)
    return " ".join(text.split()) or key


def _concise_event_title(key, candidates, message):
    """Pick a title, rejecting localization values that are dialogue.

    Some ``Log_<goal>`` values contain the full call transcript rather
    than a heading. A candidate is only a title when it is one short
    line and does not repeat the message; otherwise the goal key
    itself is the honest concise name. The full text remains in
    ``message`` and therefore in search.
    """
    message_normalised = _normalised_event_text(message)
    for candidate in candidates:
        title = clean(candidate or "")
        normalised = _normalised_event_text(title)
        if (
            title
            and "\n" not in title
            and len(title) <= 96
            and len(title.split()) <= 14
            and normalised != message_normalised
            and not (
                len(normalised) >= 24
                and message_normalised
                and (normalised in message_normalised or message_normalised in normalised)
            )
        ):
            return title
    return _event_fallback_title(key)
