import importlib.util, json, struct, sys, tempfile, unittest, wave, array
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import patch

MODULE = Path(__file__).resolve().parents[2] / "tools/extract_event_audio.py"
spec = importlib.util.spec_from_file_location("event_audio", MODULE)
audio = importlib.util.module_from_spec(spec)
spec.loader.exec_module(audio)


class EventAudioTests(unittest.TestCase):
    def test_only_valid_length_prefixed_asset_paths_are_read(self):
        value = b"event:/voice/radio"
        self.assertEqual(
            audio.raw_event(struct.pack("<I", len(value)) + value + b"\0"),
            value.decode(),
        )
        self.assertIsNone(audio.raw_event(b"junk" + value + b"\0"))
        # Unity strings ending on an alignment boundary have no null terminator.
        self.assertEqual(
            audio.raw_event(
                struct.pack("<I", len(value))
                + value
                + struct.pack("<I", 38)
                + b"{guid}"
            ),
            value.decode(),
        )

    def test_serialized_references_resolve_within_their_source_group(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            for scope, event in [("a", "event:/voice/a"), ("b", "event:/voice/b")]:
                for name in ["raw", "dump"]:
                    (root / scope / name).mkdir(parents=True)
                value = event.encode()
                (root / scope / "raw" / "clip @12.dat").write_bytes(
                    struct.pack("<I", len(value)) + value + b"\0"
                )
                (root / scope / "dump" / "PDAData @1.txt").write_text(
                    'List`1 log\n\t\t\t[0]\n\t\t\tEntryData data\n\t\t\t\tstring key = "'
                    + scope
                    + '"\n\t\t\t\tPPtr<FMODAsset> sound\n\t\t\t\t\tint m_FileID = 0\n\t\t\t\t\tSInt64 m_PathID = 12\n'
                )
            doc = {
                "events": [
                    dict(id=s, category="Radio", message="message") for s in ["a", "b"]
                ]
            }
            refs = audio.discover(root, doc)
            self.assertEqual(refs["a"][0]["source_event"], "event:/voice/a")
            self.assertEqual(refs["b"][0]["source_event"], "event:/voice/b")
            self.assertEqual(refs["a"][0]["kind"], "voice")

    def test_mac_app_and_matching_installation_for_copied_data(self):
        with tempfile.TemporaryDirectory() as temp:
            home = Path(temp).resolve()
            app = (
                home
                / "Library/Application Support/Steam/steamapps/common/Subnautica/Subnautica.app"
            )
            original = app / "Contents/Resources/Data"
            copied = home / "Desktop/Subnautica"
            for root in [original, copied]:
                (root / "Managed").mkdir(parents=True)
                (root / "Managed/FMODUnity.dll").write_bytes(b"matching binding")
            native = (
                app / "Contents/Plugins/fmodstudio.bundle/Contents/MacOS/fmodstudio"
            )
            native.parent.mkdir(parents=True)
            native.write_bytes(b"fixture")
            with (
                patch.object(audio.sys, "platform", "darwin"),
                patch.object(Path, "home", return_value=home),
            ):
                self.assertEqual(audio.library(original), native)
                self.assertEqual(audio.library(copied), native)
                (copied / "Managed/FMODUnity.dll").write_bytes(b"other binding")
                with self.assertRaisesRegex(
                    ValueError, "complete installed Subnautica"
                ):
                    audio.library(copied)

    def test_only_initialization_frames_are_removed(self):
        with tempfile.TemporaryDirectory() as temp:
            file = Path(temp) / "sample.wav"
            # Keep the cue's own initial silence and a pause between its samples.
            samples = [7, 8, 9, 0, 0, 1000, 0, -1000]
            with wave.open(str(file), "wb") as writer:
                writer.setnchannels(1)
                writer.setsampwidth(2)
                writer.setframerate(8000)
                writer.writeframes(array.array("h", samples).tobytes())
            audio.remove_startup_frames(file, 3)
            with wave.open(str(file)) as reader:
                self.assertEqual(
                    list(array.array("h", reader.readframes(reader.getnframes()))),
                    samples[3:],
                )
            before = file.read_bytes()
            with self.assertRaises(ValueError):
                audio.remove_startup_frames(file, 100)
            self.assertEqual(file.read_bytes(), before)

    def test_bank_inventory_keeps_unlinked_music_and_radio_playback(self):
        with tempfile.TemporaryDirectory() as temp:
            doc = {
                "events": [
                    dict(id="RadioA", category="Radio", message="hello", effects=[]),
                    dict(id="OnPlayRadioA", category="Story Goals", effects=[]),
                ]
            }
            doc["events"][0]["effects"] = ["Playback goal: OnPlayRadioA."]
            refs = audio.discover(
                Path(temp),
                doc,
                [
                    "event:/sub/pod/radio/RadioA",
                    "event:/music/long_wait_music",
                    "snapshot:/ignored",
                ],
            )
            self.assertIn("RadioA", refs)
            self.assertTrue(any(e["category"] == "Audio" for e in doc["events"]))
            self.assertFalse(any("snapshot:" in e["id"] for e in doc["events"]))

    def test_music_preview_preserves_audio_and_padding(self):
        with tempfile.TemporaryDirectory() as temp:
            file = Path(temp) / "music.wav"
            samples = [0] * 24000 + [1000, -1000] + [0] * 16000
            with wave.open(str(file), "wb") as writer:
                writer.setnchannels(1)
                writer.setsampwidth(2)
                writer.setframerate(8000)
                writer.writeframes(array.array("h", samples).tobytes())
            removed = audio.trim_music_wait(file)
            self.assertEqual(removed, 2.0)
            with wave.open(str(file)) as reader:
                result = list(array.array("h", reader.readframes(reader.getnframes())))
            self.assertEqual([v for v in result if v], [1000, -1000])
            self.assertEqual(result[:8000], [0] * 8000)

    def write_wav(self, file, samples):
        with wave.open(str(file), "wb") as writer:
            writer.setnchannels(1)
            writer.setsampwidth(2)
            writer.setframerate(8000)
            writer.writeframes(array.array("h", samples).tobytes())

    def test_audio_cache_roundtrip_unavailable_and_corruption(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            cache = audio.AudioCache(root / "cache", "fingerprint")
            wav = root / "event.wav"
            self.write_wav(wav, [0, 1000, -1000])
            record = dict(path="event-audio/x.wav", duration_seconds=0.1, render_version=audio.RENDER_VERSION)
            cache.store("event:/a", record, wav)
            out = root / "out.wav"
            found, loaded = cache.lookup("event:/a", out)
            self.assertTrue(found)
            self.assertEqual(loaded, record)
            self.assertEqual(out.read_bytes(), wav.read_bytes())
            cache.store("event:/silent", None)
            self.assertEqual(cache.lookup("event:/silent", out), (True, None))
            # A silent cue is a negative result with a bounded TTL,
            # not a permanent verdict.
            import time as time_module

            later = time_module.time() + audio.UNAVAILABLE_TTL_SECONDS + 1
            self.assertEqual(
                cache.lookup("event:/silent", out, now=later), (False, None)
            )
            # Legacy markers without a timestamp re-probe once.
            for marker in (root / "cache").glob("*.json"):
                record = json.loads(marker.read_text())
                if record.get("unavailable"):
                    record.pop("stored_at", None)
                    marker.write_text(json.dumps(record))
            self.assertEqual(cache.lookup("event:/silent", out), (False, None))
            self.assertEqual(cache.lookup("event:/missing", out), (False, None))
            # Corrupt cached audio is a miss, never served.
            cached = next((root / "cache").glob("*.wav"))
            self.write_wav(cached, [0, 0, 0])
            self.assertEqual(cache.lookup("event:/a", out), (False, None))
            cache.store_inventory(["event:/a"])
            self.assertEqual(cache.inventory(), ["event:/a"])
            other = audio.AudioCache(root / "cache", "different")
            self.assertIsNone(other.inventory())
            self.assertEqual(other.lookup("event:/a", out), (False, None))

    def test_render_event_probes_without_inspect_render(self):
        with tempfile.TemporaryDirectory() as temp:
            file = Path(temp) / "event.wav"
            calls = []

            class FakeRenderer:
                last_parameters = {}
                last_event_length_seconds = 0.01
                last_parameter_info = [
                    dict(name="depth", minimum=-100.0, maximum=0.0, flags=0)
                ]

                def render(self, event, destination, parameters=None, **kw):
                    calls.append((event, parameters, kw))
                    audible = parameters == {"depth": -30.0, "time": 0.0}
                    samples = [1000] * 80 if audible else [0] * 80
                    with wave.open(str(destination), "wb") as writer:
                        writer.setnchannels(1)
                        writer.setsampwidth(2)
                        writer.setframerate(8000)
                        writer.writeframes(array.array("h", samples).tobytes())
                    self.last_parameters = dict(parameters or {})
                    return 0.01

            record = audio.render_event(
                FakeRenderer(), "event:/voice/test", file
            )
            self.assertIsNotNone(record)
            self.assertEqual(
                record["render_parameters"], {"depth": -30.0, "time": 0.0}
            )
            self.assertTrue(all(not kw.get("inspect_only") for _, _, kw in calls))


    def test_audible_span_and_suspect_detection(self):
        with tempfile.TemporaryDirectory() as temp:
            file = Path(temp) / "clip.wav"
            # 8s clip, audible only 4s-5s: starved head and tail.
            samples = [0] * 32000 + [1000] * 8000 + [0] * 24000
            self.write_wav(file, samples)
            span = audio.audible_span(file)
            self.assertEqual(span, (4.0, 4.999875, 8.0))
            self.assertTrue(audio.span_is_suspect(span, 8.0))
            # Music waits are authored; span cannot arbitrate them.
            self.assertFalse(audio.span_is_suspect(span, 8.0, music=True))
            self.write_wav(file, [1000] * 64000)
            self.assertFalse(
                audio.span_is_suspect(audio.audible_span(file), 8.0)
            )
            self.write_wav(file, [0] * 8000)
            self.assertIsNone(audio.audible_span(file))
            self.assertFalse(audio.audible(file))

    def _span_renderer(self, spans):
        calls = []

        class SpanRenderer:
            last_parameters = {}
            last_parameter_info = []
            last_event_length_seconds = 8.0

            def render(self, event, destination, parameters=None, **kw):
                calls.append(kw)
                first, last = spans[min(len(calls) - 1, len(spans) - 1)]
                samples = [0] * 64000
                for index in range(int(first * 8000), int(last * 8000)):
                    samples[index] = 1000
                with wave.open(str(destination), "wb") as writer:
                    writer.setnchannels(1)
                    writer.setsampwidth(2)
                    writer.setframerate(8000)
                    writer.writeframes(array.array("h", samples).tobytes())
                return 8.0

        return SpanRenderer(), calls

    def test_suspect_span_rerenders_strict_and_accepts_complete(self):
        with tempfile.TemporaryDirectory() as temp:
            file = Path(temp) / "event.wav"
            renderer, calls = self._span_renderer([(4.0, 5.0), (0.0, 8.0)])
            record = audio.render_event(renderer, "event:/voice/test", file)
            self.assertEqual(len(calls), 2)
            self.assertEqual(
                calls[1]["pace_seconds"], audio.RENDER_STRICT_PACE_SECONDS
            )
            self.assertEqual(record["render_version"], audio.RENDER_VERSION)
            self.assertEqual(record["first_audible_seconds"], 0.0)

    def test_authored_silence_reproducing_at_strict_pacing_is_accepted(self):
        with tempfile.TemporaryDirectory() as temp:
            file = Path(temp) / "event.wav"
            renderer, calls = self._span_renderer([(4.0, 5.0), (4.0, 5.0)])
            record = audio.render_event(renderer, "event:/voice/test", file)
            self.assertIsNotNone(record)
            self.assertEqual(len(calls), 2)

    def test_expanding_partial_span_fails_loudly(self):
        with tempfile.TemporaryDirectory() as temp:
            file = Path(temp) / "event.wav"
            renderer, calls = self._span_renderer(
                [(5.0, 6.0), (4.0, 6.5), (3.0, 7.0)]
            )
            with self.assertRaisesRegex(ValueError, "Partial event audio"):
                audio.render_event(renderer, "event:/voice/test", file)
            self.assertEqual(len(calls), 3)
            self.assertEqual(
                calls[2]["pace_seconds"], audio.RENDER_SLOWEST_PACE_SECONDS
            )

    def test_cache_rejects_previous_render_version(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            cache = audio.AudioCache(root / "cache", "fingerprint")
            wav = root / "event.wav"
            self.write_wav(wav, [1000, -1000])
            cache.store(
                "event:/old",
                dict(path="event-audio/x.wav", render_version=1),
                wav,
            )
            self.assertEqual(
                cache.lookup("event:/old", root / "out.wav"), (False, None)
            )

    def test_bank_ency_vo_attaches_with_exact_priority_and_casefold_kind(self):
        with tempfile.TemporaryDirectory() as temp:
            doc = {
                "events": [
                    dict(id="CreatureX", category="Story Goals", effects=[]),
                    dict(id="Ency_CreatureX", category="Story Goals", effects=[]),
                ]
            }
            refs = audio.discover(
                Path(temp), doc, ["event:/VO/ency_CreatureX", "event:/Music/Theme_Music"]
            )
            self.assertEqual(
                refs["CreatureX"][0]["source_event"], "event:/VO/ency_CreatureX"
            )
            self.assertEqual(refs["CreatureX"][0]["kind"], "voice")
            self.assertTrue(any(e["category"] == "Audio" for e in doc["events"]))
        self.assertEqual(audio.classify_event("event:/ambient/ambient_music_box"), "sound")
        self.assertEqual(audio.classify_event("event:/voice/Radioactive"), "voice")
        self.assertEqual(audio.classify_event("event:/sfx/Radioactive"), "sound")
        self.assertEqual(
            audio.classify_event("event:/story/sunbeam_shootdown_voice"), "voice"
        )

    def test_parameter_trials_are_capped_and_tolerate_missing_defaults(self):
        info = [
            dict(name=f"p{i}", minimum=0.0, maximum=1.0, default=None, flags=0)
            for i in range(20)
        ]
        trials = audio.parameter_trials(info)
        self.assertLessEqual(len(trials), audio.MAX_PARAMETER_TRIALS)
        self.assertEqual(trials[0], {f"p{i}": 0.5 for i in range(20)})
        self.assertEqual(trials[1], {f"p{i}": 0.0 for i in range(20)})


def _pointer(field, pid, kind="FMODAsset"):
    return (
        f"PPtr<{kind}> {field}\n\tint m_FileID = 0\n\tSInt64 m_PathID = {pid}\n"
    )


def _fmod_asset(event):
    value = event.encode()
    return struct.pack("<I", len(value)) + value + b"\0" * 8


def _emitter_raw(asset_pid):
    # MonoBehaviour header (28 bytes), empty aligned name, asset PPtr first.
    return b"\0" * 28 + struct.pack("<I", 0) + struct.pack("<iq", 0, asset_pid)


# (group, subfolder, filename, content, kept_by_narrowed_export)
# Group "0" is a scene bundle (name-filtered dump); group "7" is a Sunbeam
# bundle (full dump retained).  Raw GameObject/Transform bytes are dropped
# everywhere; raw MonoBehaviours are kept everywhere.
FIXTURE = [
    (
        "0",
        "dump",
        "PDAData @1.txt",
        "MonoBehaviour PDAData\nList`1 log\n\t\t\t[0]\n\t\t\tEntryData data\n"
        '\t\t\t\tstring key = "RadioA"\n\t\t\t\t' + _pointer("sound", 101),
        True,
    ),
    ("0", "raw", "clip @101.dat", _fmod_asset("event:/voice/radio_a"), True),
    (
        "0",
        "dump",
        "FMODGameParams @2.txt",
        "MonoBehaviour FMODGameParams\n\tstring onlyInBiome = SafeShallows\n\t"
        + _pointer("loopingEmitter", 201, "FMOD_StudioEventEmitter"),
        True,
    ),
    (
        "0",
        "dump",
        "FMOD_StudioEventEmitter @201.txt",
        "MonoBehaviour FMOD_StudioEventEmitter\n\t" + _pointer("asset", 202),
        True,
    ),
    ("0", "raw", "FMOD_StudioEventEmitter @201.dat", _emitter_raw(202), True),
    ("0", "raw", "clip @202.dat", _fmod_asset("event:/music/main_theme"), True),
    (
        "0",
        "dump",
        "Incubator @3.txt",
        "MonoBehaviour Incubator\n\t" + _pointer("hatchSound", 301, "Object"),
        True,
    ),
    # Emitter with no usable dump: only the raw-header fallback resolves it.
    ("0", "raw", "emitter @301.dat", _emitter_raw(302), True),
    ("0", "raw", "clip @302.dat", _fmod_asset("event:/creature/hatch"), True),
    (
        "0",
        "dump",
        "LaunchRocket @4.txt",
        "MonoBehaviour LaunchRocket\n\t"
        + _pointer("launchSound", 401)
        + "\tStoryGoal goal\n\t\tstring key = \"LaunchGoal\"\n",
        True,
    ),
    ("0", "raw", "clip @401.dat", _fmod_asset("event:/vehicle/launch"), True),
    (
        "0",
        "dump",
        "SubFire @5.txt",
        "MonoBehaviour SubFire\n\t" + _pointer("fireSound", 501, "Object"),
        True,
    ),
    (
        "0",
        "dump",
        "FMOD_CustomEmitter @501.txt",
        "MonoBehaviour FMOD_CustomEmitter\n\t" + _pointer("asset", 502),
        True,
    ),
    ("0", "raw", "clip @502.dat", _fmod_asset("event:/fire/burning"), True),
    (
        "0",
        "dump",
        "CrashedShipExploder @6.txt",
        "MonoBehaviour CrashedShipExploder\n\t" + _pointer("explosionSound", 601),
        True,
    ),
    (
        "0",
        "raw",
        "clip @601.dat",
        _fmod_asset("event:/story/aurora_explosion"),
        True,
    ),
    (
        "0",
        "dump",
        "IntroLifepodDirector @7.txt",
        "MonoBehaviour IntroLifepodDirector\n\t" + _pointer("introMusic", 701),
        True,
    ),
    ("0", "raw", "clip @701.dat", _fmod_asset("event:/music/intro"), True),
    # Unreferenced emitter: the name filter keeps it, discover ignores it.
    (
        "0",
        "dump",
        "FMOD_StudioEventEmitter @950.txt",
        "MonoBehaviour FMOD_StudioEventEmitter\n\t" + _pointer("asset", 101),
        True,
    ),
    # Noise the narrowed scene dump drops: other components and the
    # GameObject/Transform graph outside the Sunbeam bundles.
    (
        "0",
        "dump",
        "Player @900.txt",
        "MonoBehaviour Player\n\t" + _pointer("sound", 101),
        False,
    ),
    (
        "0",
        "dump",
        "SomeComponent @901.txt",
        "MonoBehaviour SomeComponent\n\t" + _pointer("asset", 101),
        False,
    ),
    ("0", "raw", "SomeComponent @901.dat", b"\0" * 64, True),
    (
        "0",
        "dump",
        "Aurora @902.txt",
        "GameObject Aurora\n\t" + _pointer("component", 201, "Component"),
        False,
    ),
    ("0", "raw", "Aurora @902.dat", b"\0" * 64, False),
    (
        "0",
        "dump",
        "Aurora @903.txt",
        "Transform Aurora\n\t" + _pointer("m_GameObject", 902, "GameObject"),
        False,
    ),
    ("0", "raw", "Aurora @903.dat", b"\0" * 64, False),
    # Sunbeam bundle: full dump, so the GameObject/Transform walk survives.
    (
        "7",
        "dump",
        "VFXSunbeam @10.txt",
        "MonoBehaviour VFXSunbeam\n\t"
        + _pointer("shootDownSFX", 1001, "GameObject")
        + "\t"
        + _pointer("shootDownSFXNoVoice", 1101, "Transform"),
        True,
    ),
    (
        "7",
        "dump",
        "SunbeamEffect @1001.txt",
        "GameObject SunbeamEffect\n\t" + _pointer("component", 1002, "Component"),
        True,
    ),
    ("7", "raw", "SunbeamEffect @1001.dat", b"\0" * 64, False),
    (
        "7",
        "dump",
        "FMOD_CustomEmitter @1002.txt",
        "MonoBehaviour FMOD_CustomEmitter\n\t" + _pointer("asset", 1003),
        True,
    ),
    ("7", "raw", "FMOD_CustomEmitter @1002.dat", _emitter_raw(1003), True),
    (
        "7",
        "raw",
        "clip @1003.dat",
        _fmod_asset("event:/story/sunbeam_shootdown_voice"),
        True,
    ),
    (
        "7",
        "dump",
        "SunbeamEffect @1101.txt",
        "Transform SunbeamEffect\n\t" + _pointer("data", 1103, "Transform"),
        True,
    ),
    ("7", "raw", "SunbeamEffect @1101.dat", b"\0" * 64, False),
    (
        "7",
        "dump",
        "Child @1103.txt",
        "Transform Child\n\t" + _pointer("m_GameObject", 1104, "GameObject"),
        True,
    ),
    (
        "7",
        "dump",
        "Child @1104.txt",
        "GameObject Child\n\t" + _pointer("component", 1105, "Component"),
        True,
    ),
    (
        "7",
        "dump",
        "FMOD_CustomEmitter @1105.txt",
        "MonoBehaviour FMOD_CustomEmitter\n\t" + _pointer("asset", 1106),
        True,
    ),
    (
        "7",
        "raw",
        "clip @1106.dat",
        _fmod_asset("event:/story/sunbeam_shootdown_novoice"),
        True,
    ),
    (
        "7",
        "dump",
        "Player @1900.txt",
        "MonoBehaviour Player\n\t" + _pointer("sound", 1003),
        True,
    ),
]


class NarrowedExportEquivalenceTests(unittest.TestCase):
    def build_tree(self, root, narrowed):
        for group, sub, name, content, kept in FIXTURE:
            if narrowed and not kept:
                continue
            folder = root / group / sub
            folder.mkdir(parents=True, exist_ok=True)
            if isinstance(content, bytes):
                (folder / name).write_bytes(content)
            else:
                (folder / name).write_text(content)

    def document(self):
        return {
            "events": [
                dict(
                    id="RadioA",
                    category="Radio",
                    message="hello",
                    effects=[],
                ),
                dict(id="LaunchGoal", category="Story Goals", effects=[]),
                dict(id="PDASunbeamDestroyEventInRange", effects=[]),
                dict(id="PDASunbeamDestroyEventOutOfRange", effects=[]),
                dict(id="SunbeamCheckPlayerRange", effects=[]),
            ]
        }

    def test_narrowed_exports_discover_identical_references(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            results = []
            for label, narrowed in [("full", False), ("narrowed", True)]:
                tree = root / label
                self.build_tree(tree, narrowed)
                document = self.document()
                refs = audio.discover(
                    tree, document, ["event:/music/bank_only_song"]
                )
                results.append((refs, document))
            self.assertEqual(results[0], results[1])
            refs = results[1][0]
            # The fixture really exercises every resolution path, so the
            # equality above is not vacuous.
            events = {
                track["source_event"]
                for tracks in refs.values()
                for track in tracks
            }
            self.assertEqual(
                events,
                {
                    "event:/voice/radio_a",
                    "event:/music/main_theme",
                    "event:/creature/hatch",
                    "event:/vehicle/launch",
                    "event:/fire/burning",
                    "event:/story/aurora_explosion",
                    "event:/music/intro",
                    "event:/story/sunbeam_shootdown_voice",
                    "event:/story/sunbeam_shootdown_novoice",
                    "event:/music/bank_only_song",
                },
            )
            self.assertIn("world:aurora-explosion", refs)
            self.assertIn("SunbeamCheckPlayerRange", refs)


class EventAudioExportArgumentTests(unittest.TestCase):
    def run_event_audio(self, root, identity="subnautica"):
        sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
        import import_game

        worker = import_game.Importer.__new__(import_game.Importer)
        worker.build = root / "build"
        (worker.build / "data").mkdir(parents=True)
        worker.game = root / "game"
        worker.bundles = root / "bundles"
        worker.bundles.mkdir()
        for prefix in ("sunbeameventlocalvolume.prefab_", "precursor_gun.prefab_"):
            (worker.bundles / (prefix + "hash.bundle")).write_bytes(b"bundle")
        worker.identity = identity
        calls = []
        worker.asset = lambda source, destination, *options: calls.append(
            (Path(source).name, Path(destination), options)
        )
        worker.tool = lambda *args: None
        worker.step = lambda *args: None
        worker.bundle = lambda prefix: Path(prefix + "hash.bundle")
        worker.reference_main = lambda: Path("main.unity_hash.bundle")
        worker.event_audio()
        return worker, calls

    def test_export_arguments_are_narrowed(self):
        with tempfile.TemporaryDirectory() as temp:
            worker, calls = self.run_event_audio(Path(temp))
            self.assertEqual(len(calls), 16)
            audio_root = worker.build / "work/event-audio-source"
            for index in range(8):
                dump, raw = calls[2 * index], calls[2 * index + 1]
                self.assertEqual(dump[1], audio_root / str(index) / "dump")
                self.assertEqual(raw[1], audio_root / str(index) / "raw")
                # Raw pass: unfiltered MonoBehaviour only, every bundle.
                self.assertEqual(
                    raw[2],
                    (
                        "-m",
                        "exportRaw",
                        "--load-all",
                        "-t",
                        "monoBehaviour",
                        "-f",
                        "assetName_pathID",
                        "-g",
                        "none",
                    ),
                )
                if index >= 6:
                    # Sunbeam bundles keep the full traversal dump.
                    self.assertEqual(
                        dump[2],
                        (
                            "-m",
                            "dump",
                            "--load-all",
                            "-t",
                            "monoBehaviour,gameObject,transform",
                            "-f",
                            "assetName_pathID",
                            "-g",
                            "none",
                        ),
                    )
                else:
                    options = dump[2]
                    self.assertEqual(
                        options[:5],
                        ("-m", "dump", "--load-all", "-t", "monoBehaviour"),
                    )
                    self.assertIn("--filter-with-regex", options)
                    pattern = options[options.index("--filter-by-name") + 1]
                    self.assertNotIn(",", pattern)
                    for name in (
                        "PDAData",
                        "PDADataV2",
                        "FMODGameParams",
                        "Incubator",
                        "IntroLifepodDirector",
                        "LaunchRocket",
                        "SubFire",
                        "CrashedShipExploder",
                        "VFXSunbeam",
                        "[Ee]mitter",
                    ):
                        self.assertIn(name, pattern)

    def test_below_zero_export_arguments_are_narrowed(self):
        with tempfile.TemporaryDirectory() as temp:
            _, calls = self.run_event_audio(Path(temp), identity="below-zero")
            self.assertEqual(len(calls), 4)
            for _, _, options in calls:
                self.assertNotIn("gameObject", " ".join(options))
                self.assertNotIn("transform", " ".join(options))


if __name__ == "__main__":
    unittest.main()
