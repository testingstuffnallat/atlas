"""UnityFS bundle directory index, shared by import extractors.

Reading a bundle's directory names from its header avoids loading or
decompressing asset payloads, so scanning every bundle in an
Addressables folder to find which one carries a serialized file
(a CAB-… member an external pointer names) stays cheap.
"""

import io
import struct
from pathlib import Path


def lz4_block(data, expected):
    """Decode raw LZ4 blocks used by UnityFS directory metadata."""
    out = bytearray()
    at = 0
    while at < len(data):
        token = data[at]
        at += 1
        literal = token >> 4
        if literal == 15:
            while True:
                n = data[at]
                at += 1
                literal += n
                if n != 255:
                    break
        out.extend(data[at : at + literal])
        at += literal
        if at == len(data):
            break
        offset = data[at] | data[at + 1] << 8
        at += 2
        if not offset or offset > len(out):
            raise ValueError("Invalid LZ4 match")
        length = (token & 15) + 4
        if token & 15 == 15:
            while True:
                n = data[at]
                at += 1
                length += n
                if n != 255:
                    break
        for _ in range(length):
            out.append(out[-offset])
    if len(out) != expected:
        raise ValueError("UnityFS directory length mismatch")
    return out


def bundle_members(path):
    """Serialized-file names inside one UnityFS bundle, header only."""

    def cstring(f):
        b = bytearray()
        while True:
            c = f.read(1)
            if not c:
                raise ValueError("Truncated UnityFS string")
            if c == b"\0":
                return b.decode()
            b.extend(c)

    def u32(f):
        return struct.unpack(">I", f.read(4))[0]

    with Path(path).open("rb") as f:
        if cstring(f) != "UnityFS":
            return []
        version = u32(f)
        cstring(f)
        cstring(f)
        f.read(8)
        compressed = u32(f)
        plain = u32(f)
        flags = u32(f)
        if version >= 7:
            f.seek((f.tell() + 15) & ~15)
        if flags & 128:
            f.seek(-compressed, 2)
        raw = f.read(compressed)
        kind = flags & 63
        if kind == 0:
            data = raw
        elif kind in (2, 3):
            data = lz4_block(raw, plain)
        elif kind == 1:
            import lzma

            data = lzma.decompress(raw)
        else:
            raise ValueError("Unsupported UnityFS directory compression")
        m = io.BytesIO(data)
        m.read(16)
        m.seek(u32(m) * 10, 1)
        count = u32(m)
        names = []
        for _ in range(count):
            m.read(20)
            names.append(cstring(m))
        return names


def bundle_index(folder):
    """Map every serialized-file name in a bundle folder to its bundle.

    A member carried by two bundles is ambiguous evidence, so it is
    dropped from the index rather than resolved to either bundle;
    callers that need it fail loudly instead of reading the wrong
    GameObject.
    """
    index = {}
    ambiguous = set()
    for path in sorted(Path(folder).glob("*.bundle")):
        for member in bundle_members(path):
            if member in index and index[member] != path:
                ambiguous.add(member)
            else:
                index[member] = path
    for member in ambiguous:
        index.pop(member, None)
    return index
