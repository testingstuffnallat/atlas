"""Read JSON and binary Unity Addressables catalogs without executing game code.

Binary field order follows ContentCatalogData.Deserialize, BinarySerialization,
ObjectInitializationData and SerializedType in the installed managed build.
Return the JSON table representation used by Atlas's dependency resolvers.
"""

import base64
import hashlib
import json
import os
import struct
import uuid
from pathlib import Path
from fs_utils import ensure_dir
import cache_key

LIMIT = 128 * 1024 * 1024


class Reader:
    def __init__(self, data):
        self.data, self.pos = data, 0

    def take(self, size):
        if size < 0 or size > len(self.data) - self.pos:
            raise ValueError("Truncated Addressables catalog")
        start = self.pos
        self.pos += size
        return self.data[start : self.pos]

    def count(self, limit=2_000_000):
        value = struct.unpack("<i", self.take(4))[0]
        if not 0 <= value <= limit:
            raise ValueError("Invalid Addressables array length")
        return value

    def string(self):
        length = 0
        for shift in range(0, 35, 7):
            byte = self.take(1)[0]
            length |= (byte & 127) << shift
            if byte < 128:
                if length > LIMIT:
                    raise ValueError("Oversized Addressables string")
                return self.take(length).decode("utf-8")
        raise ValueError("Invalid Addressables string length")

    def strings(self):
        return [self.string() for _ in range(self.count())]

    def blob(self):
        return self.take(self.count(LIMIT))

    def initialization(self):
        # id, serialized type's assembly/class, provider data
        return [self.string() for _ in range(4)]


def decode(data):
    if len(data) > LIMIT:
        raise ValueError("Oversized Addressables catalog")
    if data.lstrip(b"\xef\xbb\xbf \r\n\t").startswith(b"{"):
        return json.loads(data.decode("utf-8-sig"))
    reader = Reader(data)
    locator = reader.string()
    if locator != "AddressablesMainContentCatalog":
        raise ValueError("Unsupported binary Addressables catalog")
    reader.initialization()
    reader.initialization()
    for _ in range(reader.count(10_000)):
        reader.initialization()
    providers = reader.strings()
    ids = reader.strings()
    key = reader.blob()
    start = reader.pos
    for _ in range(reader.count()):
        reader.take(4)  # key data offset
        reader.take(reader.count() * 4)
    buckets = data[start : reader.pos]
    entries, extra = reader.blob(), reader.blob()
    for _ in range(reader.count(10_000)):
        reader.string()  # assembly
        reader.string()  # class
    if reader.pos != len(data):
        raise ValueError("Trailing binary Addressables data")
    encode = lambda value: base64.b64encode(value).decode("ascii")
    return dict(
        m_LocatorId=locator,
        m_ProviderIds=providers,
        m_InternalIds=ids,
        m_KeyDataString=encode(key),
        m_BucketDataString=encode(buckets),
        m_EntryDataString=encode(entries),
        m_ExtraDataString=encode(extra),
    )


def load(path):
    """Decode a catalog, sharing the parse across importer tool processes.

    Crafting icons, encyclopedia prefabs and base-planner each parse
    the same aa/catalog in separate processes, now concurrently. When
    the importer sets ATLAS_CATALOG_CACHE, the first parse is cached
    there keyed by the source content hash and decoder code, and
    later processes read
    the decoded JSON instead of re-decoding. Any cache problem falls
    back to decoding the source; the game files stay read-only.
    """
    path = Path(path)
    cache = os.environ.get("ATLAS_CATALOG_CACHE")
    with path.open("rb") as file:
        data = file.read(LIMIT + 1)
    fingerprint = None
    if cache:
        # Content-hash key, not path/size/mtime: a same-size catalog
        # rewritten within mtime resolution, or a moved install,
        # must neither serve a stale parse nor miss needlessly.  The
        # decoder code is part of the key for the same reason.
        fingerprint = [
            path.name,
            hashlib.sha256(data).hexdigest(),
            cache_key.code_digest([Path(__file__)]),
        ]
        try:
            saved = json.loads(Path(cache).read_text(encoding="utf-8"))
            if saved.get("fingerprint") == fingerprint:
                return saved["catalog"]
        except (OSError, ValueError, KeyError, TypeError):
            pass  # decode below, then try to store
    catalog = decode(data)
    if cache and fingerprint is not None:
        try:
            target = Path(cache)
            ensure_dir(target.parent, parents=True, exist_ok=True)
            temporary = target.with_name(target.name + "." + uuid.uuid4().hex)
            temporary.write_text(
                json.dumps({"fingerprint": fingerprint, "catalog": catalog}),
                encoding="utf-8",
            )
            temporary.replace(target)
        except OSError:
            pass
    return catalog


def catalog_path(game):
    """Addressables catalog path for a game install.

    Subnautica ships JSON text in catalog.json. Below Zero ships the
    binary catalog in a file with that same name on some installs,
    and as catalog.bin on others, so existence, not extension,
    selects the file and decode() selects the format from content.
    """
    folder = Path(game) / "StreamingAssets/aa"
    for name in ("catalog.json", "catalog.bin"):
        candidate = folder / name
        if candidate.is_file():
            return candidate
    return folder / "catalog.json"


def load_game(game):
    """Load a game install's Addressables catalog in either format."""
    return load(catalog_path(game))


def label_dependencies(catalog, label):
    """Resolve an authored label and its dependency closure from catalog buckets."""
    keys = base64.b64decode(catalog["m_KeyDataString"])
    bucket_reader = Reader(base64.b64decode(catalog["m_BucketDataString"]))
    buckets, starts = [], []
    for _ in range(bucket_reader.count()):
        offset = bucket_reader.count(LIMIT)
        entries = [bucket_reader.count() for _ in range(bucket_reader.count())]
        buckets.append(entries)
        if offset >= len(keys):
            raise ValueError("Invalid Addressables key offset")
        key = Reader(keys[offset:])
        kind = key.take(1)[0]
        if kind in (0, 1):
            value = key.take(key.count(LIMIT)).decode(
                "ascii" if kind == 0 else "utf-16-le"
            )
            if value == label:
                starts.extend(entries)
    raw = Reader(base64.b64decode(catalog["m_EntryDataString"]))
    rows = [struct.unpack("<7i", raw.take(28)) for _ in range(raw.count())]
    ids = catalog["m_InternalIds"]
    if not starts:
        raise ValueError("Missing authored Addressables label: " + label)
    seen, bundles, todo = set(), set(), list(starts)
    while todo:
        item = todo.pop()
        if item in seen:
            continue
        if not 0 <= item < len(rows):
            raise ValueError("Invalid Addressables location index")
        seen.add(item)
        row = rows[item]
        if not 0 <= row[0] < len(ids):
            raise ValueError("Invalid Addressables internal ID")
        name = Path(ids[row[0]]).name
        if name.endswith(".bundle"):
            bundles.add(name)
        if row[2] >= 0:
            if row[2] >= len(buckets):
                raise ValueError("Invalid Addressables dependency bucket")
            todo.extend(buckets[row[2]])
    return [ids[rows[item][0]] for item in starts], sorted(bundles)


def _catalog_keys(catalog):
    """All string keys in a catalog, in bucket order."""
    keys = base64.b64decode(catalog["m_KeyDataString"])
    reader = Reader(base64.b64decode(catalog["m_BucketDataString"]))
    values = []
    for _ in range(reader.count()):
        offset = reader.count(LIMIT)
        for _ in range(reader.count()):
            reader.count()
        if offset >= len(keys):
            raise ValueError("Invalid Addressables key offset")
        kind = keys[offset]
        if kind not in (0, 1):
            continue
        key = Reader(keys[offset + 1 :])
        values.append(
            key.take(key.count(LIMIT)).decode(
                "ascii" if kind == 0 else "utf-16-le"
            )
        )
    return values


def scene_keys(catalog):
    """Catalog keys that address a Unity scene asset."""
    return [key for key in _catalog_keys(catalog) if key.lower().endswith(".unity")]
