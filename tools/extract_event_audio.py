#!/usr/bin/env python3
"""Resolve serialized game sound references and render local FMOD banks offline.

Uses the selected game's native FMOD library; the library and media are never
bundled with Atlas. No sound is sent to the audio device during extraction.
"""

from import_status import status
import argparse, array, concurrent.futures, ctypes as c, hashlib, itertools, json, math, os, re, shutil, struct, sys, time, uuid, wave
from pathlib import Path
from fs_utils import ensure_dir
import cache_key
from game_profile import profile_from_metadata


def raw_event(data):
    # FMODAsset serializes a Unity length-prefixed UTF-8 path. Validate its length
    # rather than treating arbitrary bytes containing an event name as an asset.
    for match in re.finditer(rb"event:/", data):
        start = match.start()
        if start < 4:
            continue
        length = struct.unpack_from("<I", data, start - 4)[0]
        if 7 < length <= 512 and start + length <= len(data):
            value = data[start : start + length]
            if re.fullmatch(rb"event:/[A-Za-z0-9_ /().-]+", value):
                return value.decode("utf-8")
    return None


def classify_event(event):
    """Classify a cue from path segments, case-insensitively.

    Segment/token matching avoids treating names such as
    ``ambient_music_box`` or ``Radioactive`` as music/radio merely
    because they contain those substrings.
    """
    path = str(event).casefold()
    segments = [part for part in path.split("/") if part]
    leaf = segments[-1] if segments else ""
    tokens = [token for token in re.split(r"[^a-z0-9]+", leaf) if token]
    if "music" in segments or leaf.endswith("_music") or leaf.startswith("music_"):
        return "music"
    original_leaf = str(event).rsplit("/", 1)[-1]
    if (
        any(segment in ("vo", "voice", "radio") for segment in segments)
        or leaf.startswith("ency_")
        or re.match(r"(?i:radio)(?=[A-Z0-9_]|$)", original_leaf)
        or "voice" in tokens
        or "narration" in tokens
        or ("story" in segments and "pda" in tokens)
    ):
        return "voice"
    return "sound"


def _is_music(event):
    return classify_event(event) == "music"


def pointers(text, field=None):
    name = re.escape(field) if field else r"(\w+)"
    return re.findall(
        r"PPtr<[^>]+> "
        + name
        + r"\n\s*int m_FileID = (-?\d+)\n\s*SInt64 m_PathID = (-?\d+)",
        text,
    )


def discover(folder, document, bank_events=()):
    paths = {}
    texts = {}
    raw = {}

    def group(file):
        return str(file.parent.parent) if file.parent.name in ("raw", "dump") else ""

    for file in sorted(folder.rglob("*.dat")):
        match = re.search(r"(?: @|^)(-?\d+)\.dat$", file.name)
        data = file.read_bytes()
        event = raw_event(data)
        if match:
            raw[(group(file), int(match[1]))] = data
        if match and event:
            paths.setdefault((group(file), int(match[1])), set()).add(event)

    def resolve(pid, scope):
        values = paths.get((scope, int(pid)), set())
        if not values:
            values = {
                event
                for (_, path_id), events in paths.items()
                if path_id == int(pid)
                for event in events
            }
        return next(iter(values)) if len(values) == 1 else None

    for file in sorted(folder.rglob("*.txt")):
        match = re.search(r"(?: @|^)(-?\d+)\.txt$", file.name)
        if match:
            texts.setdefault((group(file), int(match[1])), []).append(
                (file, file.read_text(encoding="utf-8-sig"))
            )
    records = {e["id"]: e for e in document["events"]}
    references = {}

    def add(record, event, source):
        if not event:
            return
        # Classify by the cue itself, not the record it attaches to:
        # narration/radio cues are voice even on text-only records, and
        # pickup jingles stay sound even on voiced records.
        kind = classify_event(event)
        track = dict(
            label=event.rsplit("/", 1)[-1].replace("_", " "),
            kind=kind,
            source_event=event,
            source=source,
        )
        tracks = references.setdefault(record["id"], [])
        if not any(t["source_event"] == event for t in tracks):
            tracks.append(track)

    profile = profile_from_metadata(document)
    pda_prefix = profile.pda_prefix
    for candidates in texts.values():
        for file, text in candidates:
            if file.name.startswith(pda_prefix):
                for block in re.split(r"\n\t{3}\[\d+\]\n", text):
                    key = re.search(r'\bstring key = ("(?:\\.|[^"\\])*")', block)
                    refs = pointers(block, "sound")
                    if key and refs:
                        record = records.get(json.loads(key[1]))
                        if record:
                            add(
                                record,
                                resolve(refs[0][-1], group(file)),
                                file.name + ": sound",
                            )

    # Follow actual serialized component -> emitter -> FMODAsset pointers.
    def sound(pid, scope):
        direct = resolve(pid, scope)
        if direct:
            return direct
        values = set()
        for _, text in texts.get((scope, int(pid)), []):
            for _, target in pointers(text, "asset"):
                value = resolve(target, scope)
                if value:
                    values.add(value)
        # Missing scene MonoScript type trees still retain the emitter's asset
        # PPtr after the standard MonoBehaviour header and aligned Unity name.
        data = raw.get((scope, int(pid)), b"")
        if not values and len(data) >= 44:
            length = struct.unpack_from("<I", data, 28)[0]
            offset = (32 + length + 3) & ~3
            if offset + 12 <= len(data):
                _, target = struct.unpack_from("<iq", data, offset)
                value = resolve(target, scope)
                if value:
                    values.add(value)
        return next(iter(values)) if len(values) == 1 else None

    types = {
        "Incubator": "Incubator",
        "IntroLifepodDirector": "IntroLifepodDirector",
        "LaunchRocket": "LaunchRocket",
        "SubFire": "SubFire",
        "CrashedShipExploder": "CrashedShipExploder",
    }
    for candidates in texts.values():
        for file, text in candidates:
            typename = file.name.split(" @")[0]
            if typename == "FMODGameParams":
                for _, pid in pointers(text, "loopingEmitter"):
                    event = sound(pid, group(file))
                    if event and _is_music(event):
                        key = "music:" + event
                        record = records.setdefault(
                            key,
                            dict(
                                id=key,
                                title=event.rsplit("/", 1)[-1].replace("_", " "),
                                category="Audio",
                                message="",
                                trigger="",
                                conditions=[],
                                effects=[],
                                source=file.name,
                                code=text,
                            ),
                        )
                        for name, value in re.findall(
                            r"^\s*(?:string|bool|SInt32) (onlyInBiome|interiorState|alwaysActive) = (.+)$",
                            text,
                            re.M,
                        ):
                            fact = name + " = " + value
                            if fact not in record["conditions"]:
                                record["conditions"].append(fact)
                        add(record, event, file.name + ": loopingEmitter")
                continue
            if typename not in types or not profile.event_audio_world_types:
                continue
            tracks = [
                (field, sound(pid, group(file)))
                for field, _, pid in pointers(text)
                if re.search(r"music|sound|audio", field, re.I)
            ]
            tracks = [(field, event) for field, event in tracks if event]
            if not tracks:
                continue
            key = (
                "world:aurora-explosion"
                if typename == "CrashedShipExploder"
                else "runtime:" + typename
            )
            record = records.setdefault(
                key,
                dict(
                    id=key,
                    title=typename,
                    category="World Events",
                    message="",
                    conditions=[],
                    effects=[],
                    source=file.name,
                    trigger="",
                    code="",
                ),
            )
            # These labels and facts are serialized field names, not invented explanations.
            for field, event in tracks:
                add(record, event, file.name + ": " + field)
            for goal in re.findall(r"StoryGoal \w+\n(.*?)(?=\n\t[^\t]|\Z)", text, re.S):
                match = re.search(r'string key = ("(?:\\.|[^"\\])*")', goal)
                if match:
                    goal_key = json.loads(match[1])
                    if not goal_key.strip():
                        continue
                    target = records.setdefault(
                        goal_key,
                        dict(
                            id=goal_key,
                            title=goal_key,
                            category="Story Goals",
                            message="",
                            trigger="",
                            conditions=[file.name + ": " + goal_key],
                            effects=[],
                            source=file.name,
                            code="",
                        ),
                    )
                    if target:
                        for field, event in tracks:
                            add(target, event, file.name + ": " + field)

    def sounds(pid, scope, seen=None):
        """Follow audio assets through emitters and prefab GameObject children.

        Parent Transform links are intentionally excluded: following them would
        associate a component with every sound in its scene.
        """
        seen = set() if seen is None else seen
        key = (scope, int(pid))
        if key in seen or len(seen) > 512:
            return set()
        seen.add(key)
        direct = resolve(pid, scope)
        if direct:
            return {direct}
        values = set()
        candidates = texts.get(key, [])
        if not candidates:
            alternatives = [
                v for (group_id, path_id), v in texts.items() if path_id == int(pid)
            ]
            if len(alternatives) == 1:
                candidates = alternatives[0]
        for file, text in candidates:
            native_type = text.splitlines()[0] if text else ""
            for field, _, target in pointers(text):
                follow = field in ("asset", "assetStart", "assetStop") or bool(
                    re.search(r"music|sound|audio|emitter|sfx", field, re.I)
                )
                if native_type.startswith("GameObject "):
                    follow = field == "component"
                elif native_type.startswith(("Transform ", "RectTransform ")):
                    follow = field in ("m_GameObject", "data")
                if follow and int(target):
                    values.update(sounds(target, group(file), seen))
        if not values:
            event = sound(pid, scope)
            if event:
                values.add(event)
        return values

    # Sunbeam's in-range voice is embedded in the instantiated shoot-down
    # effect, not the PDA entry's sound field. These associations mirror
    # StoryGoalCustomEventHandler -> VFXSunbeam.PlaySFX(bool).
    for candidates in texts.values():
        for file, text in candidates:
            typename = file.name.split(" @")[0]
            if typename == "VFXSunbeam":
                for field, record_id in [
                    ("shootDownSFX", "PDASunbeamDestroyEventInRange"),
                    ("shootDownSFXNoVoice", "PDASunbeamDestroyEventOutOfRange"),
                ]:
                    record = records.get(record_id)
                    if not record:
                        continue
                    for _, pid in pointers(text, field):
                        for event in sounds(pid, group(file)):
                            add(record, event, file.name + ": " + field)
                check = records.get("SunbeamCheckPlayerRange")
                if check:
                    for record_id in (
                        "PDASunbeamDestroyEventInRange",
                        "PDASunbeamDestroyEventOutOfRange",
                    ):
                        for track in references.get(record_id, []):
                            add(check, track["source_event"], track["source"])

    # Bank metadata is an authoritative inventory, including cues not exposed
    # through the small subset of scene components the old importer recognised.
    attached = {
        track["source_event"] for tracks in references.values() for track in tracks
    }
    normalize = lambda value: re.sub("[^a-z0-9]", "", value.casefold())
    exact_records = {}
    normalized_records = {}
    for record in records.values():
        exact_records.setdefault(record["id"], []).append(record)
        normalized_records.setdefault(normalize(record["id"]), []).append(record)
    for event in bank_events:
        if event in attached or not event.startswith("event:/"):
            continue
        lowered = event.casefold()
        leaf = event.rsplit("/", 1)[-1]
        if not (
            any(
                part in lowered
                for part in (
                    "/music/",
                    "/story/",
                    "/radio/",
                    "/vo/",
                    "/voice/",
                    "sunbeam",
                )
            )
            or leaf.casefold().startswith("ency_")
            or re.match(r"(?i:radio)(?=[A-Z0-9_]|$)", leaf)
            or _is_music(event)
        ):
            continue
        # Narration cues are Ency_<entry id>; attach them to that
        # entry's event record instead of a separate bank-audio row.
        # Exact and stripped-Ency identities win over normalized
        # matching, and a normalized collision never attaches.
        stripped = re.sub(r"^ency_", "", leaf, flags=re.I)
        record = None
        for candidate in (leaf, stripped):
            matches = exact_records.get(candidate, [])
            if len(matches) == 1:
                record = matches[0]
                break
            if len(matches) > 1:
                break
        if record is None:
            for candidate in (leaf, stripped):
                matches = normalized_records.get(normalize(candidate), [])
                if len(matches) == 1:
                    record = matches[0]
                    break
                if len(matches) > 1:
                    break
        if record is None:
            key = ("music:" if _is_music(event) else "bank-audio:") + event
            # Music and story cues share the Audio bucket;
            # only radio cues keep their own.
            category = (
                "Radio"
                if "/radio/" in lowered
                or re.match(r"(?i:radio)(?=[A-Z0-9_]|$)", leaf)
                else "Audio"
            )
            title = re.sub(
                r"(?<=[a-z])(?=[A-Z])", " ", leaf.replace("_", " ")
            )
            record = records.setdefault(
                key,
                dict(
                    id=key,
                    title=title,
                    category=category,
                    message="",
                    trigger="",
                    conditions=[],
                    effects=[],
                    source="Local FMOD bank: " + event,
                    code="",
                ),
            )
            exact_records.setdefault(record["id"], []).append(record)
            normalized_records.setdefault(normalize(record["id"]), []).append(record)
        add(record, event, "Local FMOD bank: " + event)

    # OnPlay records represent the same playback, not a second independent cue.
    for record in list(records.values()):
        for effect in record.get("effects", []):
            match = re.search(r"Playback goal: ([A-Za-z0-9_]+)", effect)
            if match and match[1] in records:
                for track in list(references.get(record["id"], [])):
                    add(
                        records[match[1]],
                        track["source_event"],
                        "Playback of " + record["id"],
                    )

    document["events"] = list(records.values())
    return references


# Use native FMOD from the selected local installation; platform-specific library names vary.
def mac_install_apps(home):
    """Installed game apps in auto-discovery order: Steam (default
    root and registered libraries), then Epic, then Discord default
    locations. No Desktop or other user folders are scanned."""
    steam = home / "Library/Application Support/Steam/steamapps"
    libraries = [steam]
    for config in (steam / "libraryfolders.vdf", steam.parent / "config/libraryfolders.vdf"):
        if config.is_file():
            for value in re.findall(
                r'"path"\s+"([^"\n]+)"', config.read_text(encoding="utf-8-sig")
            ):
                libraries.append(Path(value.replace("\\\\", "\\")) / "steamapps")
    apps = []
    for directory in dict.fromkeys(libraries):
        apps.extend(sorted(directory.glob("common/*/*.app")))
    for root in (
        Path("/Users/Shared/Epic Games"),
        home / "Library/Application Support/Epic Games",
        home / "Games/Heroic",
        Path("/Applications/DiscordGames"),
    ):
        apps.extend(sorted(root.glob("*/*.app")))
    return list(dict.fromkeys(apps))


def library(game):
    game = game.resolve()
    if sys.platform == "darwin":
        # Normal app Data roots, flattened Data copies and portable layouts.
        roots = [
            game / "Plugins",
            game.parent / "Plugins",
            game.parent.parent / "Plugins",
        ]

        def candidates(root):
            return sorted(
                p
                for p in root.glob("fmodstudio*.bundle/Contents/MacOS/fmodstudio*")
                if p.is_file()
            )

        for root in roots:
            found = candidates(root)
            if len(found) == 1:
                return found[0]
        # A copied Data folder lacks the app's Plugins directory. Reuse a local
        # installation only when its managed FMOD binding is byte-identical.
        binding = game / "Managed/FMODUnity.dll"
        if binding.is_file():
            digest = hashlib.sha256(binding.read_bytes()).digest()
            for app in mac_install_apps(Path.home()):
                other = app / "Contents/Resources/Data/Managed/FMODUnity.dll"
                if (
                    other.is_file()
                    and hashlib.sha256(other.read_bytes()).digest() == digest
                ):
                    found = candidates(app / "Contents/Plugins")
                    if len(found) == 1:
                        return found[0]
    else:
        name = "fmodstudio.dll" if sys.platform == "win32" else "libfmodstudio.so"
        candidates = sorted(p for p in (game / "Plugins").rglob(name) if p.is_file())
        if len(candidates) == 1:
            return candidates[0]
    raise ValueError(
        "The selected game folder has no native FMOD audio library. "
        "Select the complete installed Subnautica app/game folder, rather than a copy of its Data folder. "
        "On macOS the original app must contain Contents/Plugins/fmodstudio.bundle. "
        "Restore or verify the complete game installation, or import event entries "
        "without Audio and import audio separately later."
    )


# Bump when rendering changes in a way that makes previously cached
# WAVs wrong, not merely different. Version 1 raced FMOD's streaming
# workers in non-realtime mode and cached clips with silent heads and
# cut tails; those renders must never be served again.
RENDER_VERSION = 2
RENDER_SAMPLE_RATE = 24000
RENDER_DSP_BLOCK_FRAMES = 1024
# One DSP block is 42.7 ms of audio. Sleeping between update calls is
# what gives FMOD's asynchronous file/codec workers wall-clock time to
# refill stream buffers; sleep(0) only yields to runnable threads and
# let the timeline outrun them, starving voices into silence.
# Normal pacing still renders roughly 40x realtime for voice/sound
# and 85x for music; suspect clips re-render at stricter pacing.
RENDER_PACE_SECONDS = 0.001
RENDER_MUSIC_PACE_SECONDS = 0.0005
RENDER_STRICT_PACE_SECONDS = 0.005
RENDER_SLOWEST_PACE_SECONDS = 0.02
# Held-paused priming time for streams to open and fill before the
# timeline is allowed to move.
RENDER_PRIME_SECONDS = 0.05
RENDER_STRICT_PRIME_SECONDS = 0.5
# Extra mixer blocks after the timeline stops so audio still in the
# stream/DSP pipeline reaches the WAV instead of being discarded on
# release. 24 blocks is about one second of trailing audio/silence.
RENDER_DRAIN_BLOCKS = 24
# Per-stream file buffer. The FMOD default is small enough that a
# fast NRT timeline can drain it before the file worker refills.
RENDER_STREAM_BUFFER_BYTES = 4 * 1024 * 1024
# FMOD.Studio.LOADING_STATE
LOADING_STATE_LOADING = 2  # UNLOADING, UNLOADED, LOADING, LOADED, ERROR


class ParameterId(c.Structure):
    _fields_ = [("data1", c.c_uint), ("data2", c.c_uint)]


class ParameterDescription(c.Structure):
    # FMOD.Studio.PARAMETER_DESCRIPTION from the selected game's binding.
    _fields_ = [
        ("name", c.c_char_p),
        ("id", ParameterId),
        ("minimum", c.c_float),
        ("maximum", c.c_float),
        ("defaultvalue", c.c_float),
        ("type", c.c_int),
        ("flags", c.c_uint),
    ]


class Renderer:
    def __init__(self, game, version):
        path = library(game)
        self.dll_dir = (
            os.add_dll_directory(str(path.parent)) if sys.platform == "win32" else None
        )
        self.lib = c.CDLL(str(path))
        self.library_path = path
        self.game = game
        self.version = version
        self.bank_files = sorted((game / "StreamingAssets").rglob("*.bank"))
        self.last_parameter_info = []

    def api(self, name, types):
        fn = getattr(self.lib, name)
        fn.argtypes, fn.restype = types, c.c_int

        def call(*args):
            result = fn(*args)
            if result:
                raise ValueError(f"{name} failed ({result})")

        return call

    def render(
        self,
        event,
        destination,
        depth=None,
        parameters=None,
        inspect_only=False,
        pace_seconds=None,
        prime_seconds=None,
    ):
        P, I, U, S = c.c_void_p, c.c_int, c.c_uint, c.c_char_p
        api = self.api
        system = P()
        # Use the ABI version read from the selected game’s managed binding.
        api("FMOD_Studio_System_Create", [c.POINTER(P), U])(
            c.byref(system), self.version
        )
        try:
            core = P()
            api("FMOD_Studio_System_GetCoreSystem", [P, c.POINTER(P)])(
                system, c.byref(core)
            )
            prefix = (
                "FMOD5_" if hasattr(self.lib, "FMOD5_System_SetOutput") else "FMOD_"
            )
            api(prefix + "System_SetOutput", [P, I])(core, 5)  # WAVWRITER_NRT
            api(prefix + "System_SetSoftwareFormat", [P, I, I, I])(core, 24000, 3, 0)
            api(prefix + "System_SetDSPBufferSize", [P, U, I])(
                core, RENDER_DSP_BLOCK_FRAMES, 4
            )
            # Large stream buffer before banks load: streamed voice
            # clips must not drain their file buffer while the NRT
            # timeline races ahead of the file worker.
            # TIMEUNIT_RAWBYTES = 8 in the game's FMOD binding.
            api(prefix + "System_SetStreamBufferSize", [P, U, U])(
                core, RENDER_STREAM_BUFFER_BYTES, 8
            )
            name = c.create_string_buffer(os.fsencode(destination))
            api("FMOD_Studio_System_Initialize", [P, I, U, U, P])(
                system, 64, 20, 3, c.cast(name, P)
            )
            load = api("FMOD_Studio_System_LoadBankFile", [P, S, U, c.POINTER(P)])
            banks = []
            for file in self.bank_files:
                bank = P()
                load(system, os.fsencode(file), 0, c.byref(bank))
                banks.append(bank)
            if event is None:
                events = set()
                for bank in banks:
                    count = I()
                    api("FMOD_Studio_Bank_GetEventCount", [P, c.POINTER(I)])(
                        bank, c.byref(count)
                    )
                    if not count.value:
                        continue
                    entries = (P * count.value)()
                    written = I()
                    api(
                        "FMOD_Studio_Bank_GetEventList",
                        [P, c.POINTER(P), I, c.POINTER(I)],
                    )(bank, entries, count, c.byref(written))
                    for entry in entries[: written.value]:
                        name = c.create_string_buffer(2048)
                        size = I()
                        api(
                            "FMOD_Studio_EventDescription_GetPath",
                            [P, S, I, c.POINTER(I)],
                        )(entry, name, len(name), c.byref(size))
                        events.add(name.value.decode("utf-8"))
                return sorted(events)
            desc = P()
            api("FMOD_Studio_System_GetEvent", [P, S, c.POINTER(P)])(
                system, event.encode(), c.byref(desc)
            )
            length = I()
            api("FMOD_Studio_EventDescription_GetLength", [P, c.POINTER(I)])(
                desc, c.byref(length)
            )
            count = I()
            parameter_info = []
            api(
                "FMOD_Studio_EventDescription_GetParameterDescriptionCount",
                [P, c.POINTER(I)],
            )(desc, c.byref(count))
            get_parameter = api(
                "FMOD_Studio_EventDescription_GetParameterDescriptionByIndex",
                [P, I, c.POINTER(ParameterDescription)],
            )
            for index in range(count.value):
                info = ParameterDescription()
                get_parameter(desc, index, c.byref(info))
                parameter_info.append(
                    dict(
                        name=info.name.decode("utf-8"),
                        minimum=info.minimum,
                        maximum=info.maximum,
                        default=info.defaultvalue,
                        flags=info.flags,
                    )
                )
            self.last_parameter_info = parameter_info
            self.last_event_length_seconds = length.value / 1000
            if inspect_only:
                return parameter_info
            api("FMOD_Studio_EventDescription_LoadSampleData", [P])(desc)
            api("FMOD_Studio_System_FlushSampleLoading", [P])(system)
            # Wait until sample loading actually finishes instead of
            # assuming the flush covered streamed assets. Bounded so a
            # stuck loader cannot hang the import forever; the span
            # validation afterwards catches a starved render.
            loading_state = api(
                "FMOD_Studio_EventDescription_GetSampleLoadingState",
                [P, c.POINTER(I)],
            )
            deadline = time.monotonic() + 30
            while time.monotonic() < deadline:
                state_value = I()
                loading_state(desc, c.byref(state_value))
                if state_value.value != LOADING_STATE_LOADING:
                    break
                time.sleep(0.005)
            inst = P()
            api("FMOD_Studio_EventDescription_CreateInstance", [P, c.POINTER(P)])(
                desc, c.byref(inst)
            )
            # These are the same live values FMODGameParams.UpdateParams sets.
            # Do not leave health/oxygen at their silent initialization defaults.
            values = {
                "depth": -100.0,
                "playerDamage": 1.0,
                "oxygenLeft": 225.0,
                "time": 12.0,
            }
            values.update(parameters or {})
            if depth is not None:
                values["depth"] = depth
            values = {key.casefold(): value for key, value in values.items()}
            self.last_parameters = {}
            for info in parameter_info:
                if info["flags"] & 3 or info["name"].casefold() not in values:
                    continue
                value = max(
                    info["minimum"],
                    min(info["maximum"], values[info["name"].casefold()]),
                )
                owner = system if info["flags"] & 4 else inst
                method = (
                    "FMOD_Studio_System_SetParameterByName"
                    if info["flags"] & 4
                    else "FMOD_Studio_EventInstance_SetParameterByName"
                )
                api(method, [P, S, c.c_float, I])(
                    owner, info["name"].encode(), value, True
                )
                self.last_parameters[info["name"]] = value
            # Hold the event timeline while FMOD primes its streaming voices.
            # NRT mixing must not race the asynchronous file/codec workers.
            api("FMOD_Studio_EventInstance_SetPaused", [P, I])(inst, True)
            api("FMOD_Studio_EventInstance_Start", [P])(inst)
            api("FMOD_Studio_System_FlushCommands", [P])(system)
            # Streaming voices load asynchronously; while the timeline is
            # held paused, flush sample loading again so a slow stream
            # cannot be raced past silently in NRT rendering.
            api("FMOD_Studio_System_FlushSampleLoading", [P])(system)
            # Real priming wait while the timeline is held paused, so
            # streaming voices open and fill their buffers before any
            # audio time passes. Startup frames recorded during this
            # wait are trimmed from the recording either way.
            time.sleep(
                RENDER_PRIME_SECONDS if prime_seconds is None else prime_seconds
            )
            master = P()
            api(prefix + "System_GetMasterChannelGroup", [P, c.POINTER(P)])(
                core, c.byref(master)
            )
            clock, parent_clock = c.c_ulonglong(), c.c_ulonglong()
            api(
                prefix + "ChannelGroup_GetDSPClock",
                [P, c.POINTER(c.c_ulonglong), c.POINTER(c.c_ulonglong)],
            )(master, c.byref(clock), c.byref(parent_clock))
            startup_frames = clock.value
            api("FMOD_Studio_EventInstance_SetPaused", [P, I])(inst, False)
            update = api("FMOD_Studio_System_Update", [P])
            state = api("FMOD_Studio_EventInstance_GetPlaybackState", [P, c.POINTER(I)])
            # Looping cues get one timeline pass, capped at ten minutes.
            seconds = min(
                600, max(600 if _is_music(event) else 10, length.value / 1000 + 2)
            )
            music = _is_music(event)
            pace = pace_seconds
            if pace is None:
                pace = (
                    RENDER_MUSIC_PACE_SECONDS if music else RENDER_PACE_SECONDS
                )
            cursor = 4096
            last_sound = None
            for count in range(
                int(seconds * RENDER_SAMPLE_RATE / RENDER_DSP_BLOCK_FRAMES) + 1
            ):
                update(system)
                # Pace the NRT timeline so streaming/codec workers get
                # wall-clock time to refill between mixer blocks.
                time.sleep(pace)
                value = I()
                state(inst, c.byref(value))
                if music and count % 24 == 0 and destination.exists():
                    with destination.open("rb") as recorded:
                        recorded.seek(cursor)
                        block = recorded.read()
                        cursor = recorded.tell()
                    if block and any(array.array("h", block[: len(block) // 2 * 2])):
                        last_sound = count
                    # Loop controllers can wait minutes between songs. Stop only
                    # after a complete audible pass and a sustained silent gap.
                    if (
                        last_sound is not None
                        and (count - last_sound)
                        * RENDER_DSP_BLOCK_FRAMES
                        / RENDER_SAMPLE_RATE
                        > 10
                    ):
                        break
                if count > 5 and value.value == 2:
                    break
            # Drain: keep mixing after the timeline stops so audio
            # still in the stream/DSP pipeline reaches the WAV. The
            # old loop released the system immediately, discarding
            # the tail of every clip.
            for _ in range(RENDER_DRAIN_BLOCKS):
                update(system)
                time.sleep(pace)
        finally:
            api("FMOD_Studio_System_Release", [P])(system)
        remove_startup_frames(destination, startup_frames)
        with wave.open(str(destination)) as audio:
            if audio.getnframes() == 0:
                raise ValueError("Empty rendered audio: " + event)
            return audio.getnframes() / audio.getframerate()


# Trim renderer startup frames from the output, not the beginning of the game cue itself.
def remove_startup_frames(file, frames):
    """Remove only mixer frames recorded before the event was allowed to start.

    Do not detect/trim silence: pauses authored into the actual cue must remain.
    """
    temporary = file.with_suffix(".trim.wav")
    try:
        with wave.open(str(file), "rb") as source:
            if frames >= source.getnframes():
                raise ValueError("No audio frames after renderer initialization")
            source.setpos(frames)
            with wave.open(str(temporary), "wb") as target:
                target.setparams(source.getparams())
                while block := source.readframes(24000):
                    target.writeframesraw(block)
        temporary.replace(file)
    finally:
        if temporary.exists():
            temporary.unlink()


def trim_music_wait(file, padding_seconds=1.0):
    """Remove silent scheduling waits from music previews, never voice clips.

    Exact zero samples identify waiting, preserving quiet fades and an extra
    second around the actual audio. Radio and cinematic timing is untouched.
    """
    with wave.open(str(file), "rb") as source:
        total = source.getnframes()
        channels = source.getnchannels()
        rate = source.getframerate()
        params = source.getparams()
        first = None
        last = None
        offset = 0
        while block := source.readframes(rate):
            samples = array.array("h", block)
            if any(samples):
                first = offset + next(i for i, v in enumerate(samples) if v) / channels
                break
            offset += len(samples) // channels
        if first is None:
            return 0.0
        end = total
        while end > 0:
            start = max(0, end - rate)
            source.setpos(start)
            samples = array.array("h", source.readframes(end - start))
            if any(samples):
                last = (
                    start
                    + (
                        len(samples)
                        - 1
                        - next(i for i, v in enumerate(reversed(samples)) if v)
                    )
                    // channels
                )
                break
            end = start
        start = max(0, int(first) - int(rate * padding_seconds))
        end = min(total, int(last) + 1 + int(rate * padding_seconds))
        temporary = file.with_suffix(".music-preview.wav")
        try:
            source.setpos(start)
            with wave.open(str(temporary), "wb") as target:
                target.setparams(params)
                remaining = end - start
                while remaining:
                    n = min(rate, remaining)
                    target.writeframesraw(source.readframes(n))
                    remaining -= n
        except BaseException:
            temporary.unlink(missing_ok=True)
            raise
    temporary.replace(file)
    return start / rate


def audible(file):
    return audible_span(file) is not None


def audible_span(file):
    """(first, last, duration) audible seconds, or None if silent.

    Amplitude threshold matches the old audibility check; the span
    is what exposes a starved render whose head or tail is silence
    even though some sample in the middle is audible.
    """
    first = None
    last = None
    offset = 0
    with wave.open(str(file)) as audio:
        channels = audio.getnchannels()
        rate = audio.getframerate()
        total = audio.getnframes()
        while block := audio.readframes(rate):
            samples = array.array("h", block)
            for index, value in enumerate(samples):
                if abs(value) > 10:
                    frame = offset + index // channels
                    if first is None:
                        first = frame
                    last = frame
            offset += len(samples) // channels
    if first is None:
        return None
    return first / rate, last / rate, total / rate


def span_is_suspect(span, event_length_seconds, music=False):
    """Whether an audible span looks starved rather than authored.

    Music is exempt: scheduling waits and loop gaps are authored
    silence, trimmed separately, so span cannot arbitrate it.
    Voice/sound events start promptly and run to their authored
    length; a first sound deep into the clip or a last sound well
    before the event length is the streaming-starvation signature.
    Suspect only triggers a stricter re-render for comparison, so
    authored intro/outro silence that reproduces identically at
    strict pacing is still accepted.
    """
    if span is None or music:
        return False
    first, last, _duration = span
    length = event_length_seconds or 0
    if length <= 0:
        return False
    tolerance = max(2.0, length * 0.25)
    return first > tolerance or last < length - tolerance


def _span_improved(before, after):
    """Materially earlier first or later last audible sample."""
    if before is None or after is None:
        return after is not None and before is None
    return after[0] < before[0] - 0.25 or after[1] > before[1] + 0.25


# Rendered WAVs are cached in retained scratch keyed by the bank/library
# fingerprint, so a reimport of the same game version does not re-render
# every event (each render reloads every FMOD bank into a fresh system,
# because the WAV-writer output file is bound at system initialisation).
# A silent cue is a negative result: it can mean a genuinely silent
# event, or a parameter/library problem a later fix resolves.  Cache
# it only for a bounded time so it is re-probed occasionally instead
# of being served forever; audible renders stay keyed by fingerprint
# with no expiry.
UNAVAILABLE_TTL_SECONDS = 7 * 24 * 60 * 60


def audio_fingerprint(renderer):
    # Key on the rendering code closure (a probe/trim fix must
    # re-render), the FMOD library identity and every bank read --
    # not a manual render version.
    payload = {
        "render_version": RENDER_VERSION,
        "code": cache_key.code_digest([Path(__file__)]),
        "version": renderer.version,
        "library": cache_key.stat_identity(renderer.library_path),
        "banks": [
            cache_key.stat_identity(path) for path in renderer.bank_files
        ],
    }
    return cache_key.payload_digest(payload)[:32]


class AudioCache:
    def __init__(self, root, fingerprint):
        self.root = Path(root)
        self.fingerprint = fingerprint
        ensure_dir(self.root, parents=True, exist_ok=True)

    def _paths(self, event):
        key = hashlib.sha256(
            (self.fingerprint + "\0" + event).encode()
        ).hexdigest()
        return self.root / (key + ".wav"), self.root / (key + ".json")

    def inventory(self):
        path = self.root / ("inventory-" + self.fingerprint + ".json")
        if path.is_file():
            try:
                events = json.loads(path.read_text(encoding="utf-8-sig"))
                if isinstance(events, list) and all(
                    isinstance(e, str) for e in events
                ):
                    return events
            except (ValueError, OSError):
                pass
        return None

    def store_inventory(self, events):
        path = self.root / ("inventory-" + self.fingerprint + ".json")
        temporary = path.with_suffix(".tmp-" + uuid.uuid4().hex)
        temporary.write_text(json.dumps(events) + "\n", encoding="utf-8")
        os.replace(temporary, path)

    def lookup(self, event, destination, now=None):
        """Return (found, exported-or-None); copy the cached WAV out."""
        wav, marker = self._paths(event)
        if not marker.is_file():
            return False, None
        try:
            record = json.loads(marker.read_text(encoding="utf-8-sig"))
            if record.get("event") != event:
                return False, None
            if record.get("unavailable"):
                stored_at = record.get("stored_at")
                if stored_at is None:
                    return False, None  # legacy marker: re-probe once
                age = (time.time() if now is None else now) - stored_at
                return (True, None) if age < UNAVAILABLE_TTL_SECONDS else (False, None)
            exported = record["exported"]
            if (
                not isinstance(exported, dict)
                or exported.get("render_version") != RENDER_VERSION
            ):
                return False, None
            if not wav.is_file() or not audible(wav):
                return False, None
            shutil.copy2(wav, destination)
            return True, exported
        except (ValueError, KeyError, OSError):
            return False, None

    def store(self, event, exported, wav=None):
        cached_wav, marker = self._paths(event)
        if exported is not None and wav is not None:
            temporary = cached_wav.with_suffix(".tmp-" + uuid.uuid4().hex)
            shutil.copy2(wav, temporary)
            os.replace(temporary, cached_wav)
        temporary = marker.with_suffix(".tmp-" + uuid.uuid4().hex)
        temporary.write_text(
            json.dumps(
                dict(
                    event=event,
                    exported=exported,
                    unavailable=exported is None,
                    stored_at=time.time(),
                )
            )
            + "\n",
            encoding="utf-8",
        )
        os.replace(temporary, marker)


MAX_PARAMETER_TRIALS = 40
PARAMETER_TRIAL_BUDGET_SECONDS = 300.0


def parameter_trials(info):
    """Bounded, representative-first parameter probes for a silent cue.

    Every trial is a full render that reloads every bank, so the list
    is hard-capped regardless of parameter count: all-parameter
    default/min/max/mid first, then depth/time, single-parameter
    extremes, and only then mixed corners while budget remains.
    """
    writable = []
    seen_names = set()
    for parameter in info or []:
        if not isinstance(parameter, dict) or parameter.get("flags", 0) & 3:
            continue
        name = parameter.get("name")
        if not isinstance(name, str) or not name or name.casefold() in seen_names:
            continue
        try:
            minimum = float(parameter["minimum"])
            maximum = float(parameter["maximum"])
        except (KeyError, TypeError, ValueError):
            continue
        if not (math.isfinite(minimum) and math.isfinite(maximum)):
            continue
        if maximum < minimum:
            minimum, maximum = maximum, minimum
        default = parameter.get("default")
        try:
            default = float(default)
        except (TypeError, ValueError):
            default = (minimum + maximum) / 2
        if not math.isfinite(default):
            default = (minimum + maximum) / 2
        default = max(minimum, min(maximum, default))
        seen_names.add(name.casefold())
        writable.append(
            dict(name=name, minimum=minimum, maximum=maximum, default=default)
        )

    trials = []

    def add(trial):
        if trial and trial not in trials and len(trials) < MAX_PARAMETER_TRIALS:
            trials.append(trial)

    for pick in ("default", "minimum", "maximum"):
        add({p["name"]: p[pick] for p in writable})
    add({p["name"]: (p["minimum"] + p["maximum"]) / 2 for p in writable})
    for depth in (0.0, -30.0, -500.0, -1200.0):
        for hour in (0.0, 12.0):
            add({"depth": depth, "time": hour})
    for parameter in writable:
        for value in (
            parameter["minimum"],
            parameter["maximum"],
            (parameter["minimum"] + parameter["maximum"]) / 2,
        ):
            add({parameter["name"]: value})
    # Mixed corners: a cue can be gated on one parameter at its
    # minimum while another is at its maximum. Enumerate in a fixed
    # order and stop at the hard cap instead of growing quadratically.
    if 1 < len(writable) <= 5:
        for corner in itertools.product(
            ("minimum", "maximum"), repeat=len(writable)
        ):
            add({p["name"]: p[pick] for p, pick in zip(writable, corner)})
            if len(trials) >= MAX_PARAMETER_TRIALS:
                break
    elif len(writable) > 5:
        for first, second in itertools.combinations(writable, 2):
            for pick_first in ("minimum", "maximum"):
                for pick_second in ("minimum", "maximum"):
                    add(
                        {
                            first["name"]: first[pick_first],
                            second["name"]: second[pick_second],
                        }
                    )
                    if len(trials) >= MAX_PARAMETER_TRIALS:
                        return trials
    return trials


def _render_validated(renderer, event, file, parameters=None):
    """Render once, re-rendering suspect spans at stricter pacing.

    A suspect span that reproduces identically at strict pacing is
    authored silence and is accepted. A span that keeps expanding
    as pacing slows is still starving; after the slowest attempt
    it fails loudly instead of caching partial audio.
    Returns the audible span, or None when the cue is silent.
    """
    music = _is_music(event)
    attempts = [
        (None, None),
        (RENDER_STRICT_PACE_SECONDS, RENDER_STRICT_PRIME_SECONDS),
        (RENDER_SLOWEST_PACE_SECONDS, RENDER_STRICT_PRIME_SECONDS),
    ]
    previous = None
    for index, (pace, prime) in enumerate(attempts):
        renderer.render(
            event,
            file,
            parameters=parameters,
            pace_seconds=pace,
            prime_seconds=prime,
        )
        span = audible_span(file)
        if span is None:
            return None
        length = getattr(renderer, "last_event_length_seconds", 0)
        if not span_is_suspect(span, length, music=music):
            return span
        if previous is not None and not _span_improved(previous, span):
            # Same head/tail at slower pacing: authored silence.
            return span
        if index == len(attempts) - 1:
            raise ValueError(
                "Partial event audio render (audible "
                f"{span[0]:.2f}s-{span[1]:.2f}s of {length:.2f}s event) "
                f"after strict pacing: {event}"
            )
        previous = span
    return previous


def render_event(renderer, event, file):
    """Render one event, probing authored parameter ranges if silent.

    Returns the exported record, or None when the cue stays silent.
    Probing is bounded by trial count and elapsed time; a cue that
    needs more probing than that stays unavailable rather than
    multiplying full bank reloads without limit. A partial render
    that keeps expanding under stricter pacing raises instead of
    being cached as a successful extraction.
    """
    name = hashlib.sha256(event.encode()).hexdigest() + ".wav"
    span = _render_validated(renderer, event, file)
    parameters = dict(renderer.last_parameters)
    if span is None:
        # Parameter descriptions were captured by the render itself; no
        # separate inspect render (which reloads every bank) is needed.
        deadline = time.monotonic() + PARAMETER_TRIAL_BUDGET_SECONDS
        for trial in parameter_trials(renderer.last_parameter_info):
            if time.monotonic() >= deadline:
                break
            span = _render_validated(renderer, event, file, parameters=trial)
            if span is not None:
                parameters = dict(renderer.last_parameters)
                break
    if span is None:
        return None
    removed = trim_music_wait(file) if _is_music(event) else 0.0
    with wave.open(str(file)) as track:
        duration = track.getnframes() / track.getframerate()
    return dict(
        path="event-audio/" + name,
        duration_seconds=duration,
        render_parameters=parameters,
        removed_music_wait_seconds=removed,
        render_version=RENDER_VERSION,
        event_length_seconds=getattr(
            renderer, "last_event_length_seconds", None
        ),
        first_audible_seconds=span[0],
        last_audible_seconds=span[1],
    )

_worker_renderer = None


def _init_worker(game, version):
    global _worker_renderer
    _worker_renderer = Renderer(Path(game), version)


def _render_worker(task):
    event, file = task
    try:
        return event, render_event(_worker_renderer, event, Path(file)), None
    except (ValueError, OSError) as error:
        return event, None, str(error)


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--game", type=Path, required=True)
    p.add_argument("--check-library", action="store_true")
    for name in ["dump", "events", "output", "work", "binding", "code"]:
        p.add_argument("--" + name, type=Path)
    a = p.parse_args()
    if a.check_library:
        print(json.dumps(dict(audio_library=str(library(a.game)))))
        return
    if any(
        getattr(a, name) is None
        for name in ["dump", "events", "output", "work", "binding", "code"]
    ):
        p.error(
            "Audio extraction requires --dump, --events, --output, --work, --binding and --code"
        )
    document = json.loads(a.events.read_text(encoding="utf-8-sig"))
    ensure_dir(a.work, parents=True, exist_ok=True)
    renderer = Renderer(
        a.game, json.loads(a.binding.read_text(encoding="utf-8-sig"))["header_version"]
    )
    cache = AudioCache(a.work.parent / "event-audio-cache", audio_fingerprint(renderer))
    status("Reading the game audio bank index", 0.01)
    bank_events = cache.inventory()
    if bank_events is None:
        bank_events = renderer.render(
            None, a.work / "inventory.wav", inspect_only=True
        )
        cache.store_inventory(bank_events)
    refs = discover(a.dump, document, bank_events)
    for record in document["events"]:
        if record["id"].startswith("runtime:"):
            file = a.code / (record["id"].split(":", 1)[1] + ".cs")
            if file.is_file():
                record["code"] = file.read_text(encoding="utf-8-sig")
    events = sorted({t["source_event"] for tracks in refs.values() for t in tracks})
    destination = a.output / "event-audio"
    ensure_dir(destination, parents=True, exist_ok=True)
    ensure_dir(a.work, parents=True, exist_ok=True)
    exported = {}
    unavailable = set()
    completed = 0

    def report(event):
        nonlocal completed
        completed += 1
        print(
            json.dumps(
                dict(
                    event="audio",
                    completed=completed,
                    total=len(events),
                    source_event=event,
                    script_fraction=0.05
                    + 0.88 * completed / max(1, len(events)),
                )
            ),
            flush=True,
        )

    def accept(event, record, error=None):
        file = destination / (hashlib.sha256(event.encode()).hexdigest() + ".wav")
        if error is not None:
            unavailable.add(event)
            file.unlink(missing_ok=True)
            print(
                json.dumps(
                    dict(
                        event="audio-warning",
                        message=error,
                        source_event=event,
                    )
                ),
                flush=True,
            )
        elif record is None:
            unavailable.add(event)
            file.unlink(missing_ok=True)
            cache.store(event, None)
        else:
            exported[event] = record
            cache.store(event, record, file)
        report(event)

    pending = []
    for event in events:
        file = destination / (hashlib.sha256(event.encode()).hexdigest() + ".wav")
        found, record = cache.lookup(event, file)
        if found:
            if record is None:
                unavailable.add(event)
                file.unlink(missing_ok=True)
            else:
                exported[event] = record
            report(event)
        else:
            pending.append(event)
    if pending:
        # Each render needs its own FMOD system (the WAV-writer file is bound
        # at initialisation), so parallelise across processes instead of
        # reloading every bank serially per event.  Results are keyed by
        # event, so completion order does not affect the output document.
        version = json.loads(a.binding.read_text(encoding="utf-8-sig"))[
            "header_version"
        ]
        tasks = [
            (
                event,
                str(
                    destination
                    / (hashlib.sha256(event.encode()).hexdigest() + ".wav")
                ),
            )
            for event in pending
        ]
        workers = min(4, os.cpu_count() or 2, len(tasks))
        done = set()
        if workers > 1:
            try:
                with concurrent.futures.ProcessPoolExecutor(
                    max_workers=workers,
                    initializer=_init_worker,
                    initargs=(str(a.game), version),
                ) as pool:
                    futures = [pool.submit(_render_worker, task) for task in tasks]
                    for future in concurrent.futures.as_completed(futures):
                        event, record, error = future.result()
                        done.add(event)
                        accept(event, record, error)
            except (OSError, concurrent.futures.BrokenExecutor):
                # A worker/native-library failure must not lose the import:
                # finish whatever remains serially in this process.
                pass
        for event, file in tasks:
            if event in done:
                continue
            try:
                accept(event, render_event(renderer, event, Path(file)))
            except (ValueError, OSError) as error:
                accept(event, None, str(error))
    status("Linking audio to event entries", 0.94)
    # Events are an immutable input. Audio links, unavailable cues,
    # media version and audio-only extra records live in this
    # section's owned index and are joined by consumers at load.
    tracks = {}
    for record in document["events"]:
        audio = [
            dict(track, **exported[track["source_event"]])
            for track in refs.get(record["id"], [])
            if track["source_event"] in exported
        ]
        unavailable_audio = [
            track["source_event"]
            for track in refs.get(record["id"], [])
            if track["source_event"] in unavailable
        ]
        if audio or unavailable_audio:
            tracks[record["id"]] = {
                "audio": audio,
                "unavailable_audio": unavailable_audio,
            }
    if events and not exported:
        raise ValueError(
            "No event audio could be rendered; previous audio was retained. See audio warnings in the import log."
        )
    index = {
        "tracks": tracks,
        "extra_events": [
            {
                key: value
                for key, value in record.items()
                if key not in ("audio", "unavailable_audio")
            }
            for record in document["events"]
            if record["id"].startswith(("runtime:", "music:", "bank-audio:"))
            or " @" in record.get("source", "")
        ],
        "media_version": 3,
    }
    status("Writing Events audio index", 0.98)
    (a.output / "event-audio.json").write_text(
        json.dumps(index, ensure_ascii=False, indent=2) + "\n", encoding="utf-8"
    )
    print(
        json.dumps(
            dict(
                audio_files=len(exported),
                entries_with_audio=sum(
                    bool(row.get("audio")) for row in tracks.values()
                ),
                silent_cues=len(unavailable),
            )
        )
    )


if __name__ == "__main__":
    main()
