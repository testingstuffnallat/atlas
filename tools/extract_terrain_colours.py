#!/usr/bin/env python3
"""Import source-qualified local terrain albedo assets independently of geometry.

Only authored extraction logic is distributed. Game materials and images are read
from the selected installation and written to its optional local data cache.
"""

from import_status import status
import argparse, hashlib, io, json, os, re, shutil, struct, subprocess
import xml.etree.ElementTree as ET
from pathlib import Path
from game_layout import bundle_dir
from fs_utils import ensure_dir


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
    """Read directory names only; avoid loading/decompressing texture payloads."""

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

    with path.open("rb") as f:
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


def run(a, inputs, output, options, assembly=True):
    ensure_dir(output, parents=True, exist_ok=True)
    # A directory allows AssetStudio to handle multiple dependencies in one load.
    stage = output.parent / (output.name + "-sources")
    ensure_dir(stage, exist_ok=True)
    inputs = set(inputs)
    if any(p.suffix == ".assets" for p in inputs):
        metadata = a.game / "globalgamemanagers.assets"
        if metadata.is_file():
            inputs.add(metadata)
    inputs.update(
        Path(str(p) + ".resS") for p in list(inputs) if Path(str(p) + ".resS").is_file()
    )
    for old in stage.iterdir():
        if old.is_file() and old.name not in {p.name for p in inputs}:
            old.unlink()
    for path in inputs:
        target = stage / path.name
        if not target.exists():
            try:
                os.link(path, target)
            except OSError:
                shutil.copy2(path, target)
    command = [
        str(a.dotnet),
        str(a.assetstudio),
        str(stage),
        *options,
        "-g",
        "fileName",
        "-f",
        "pathID",
        *(["--assembly-folder", str(a.game / "Managed")] if assembly else []),
        "--export-asset-list",
        "xml",
        "--max-export-tasks",
        "2",
        "-o",
        str(output),
        "-r",
    ]
    with (a.work / "assetstudio.log").open("a", encoding="utf-8") as log:
        subprocess.run(
            command,
            env=dict(os.environ, DOTNET_ROLL_FORWARD="Major"),
            stdout=log,
            stderr=log,
            check=True,
        )


def extract(a):
    ensure_dir(a.output, parents=True, exist_ok=True)
    ensure_dir(a.work, parents=True, exist_ok=True)
    resources = a.game / "resources.assets"
    bundles = bundle_dir(a.game)
    if not resources.is_file():
        raise ValueError("Selected game has no Resources palette assets")
    print(
        json.dumps(
            {
                "event": "terrain-colours",
                "status": "Reading global terrain material palette",
            }
        ),
        flush=True,
    )
    from game_world import is_below_zero, world_dir

    scene = a.work / "global-palette"
    if is_below_zero(a.game):
        from addressables_catalog import load, label_dependencies

        meta = (
            (world_dir(a.game) / "meta.txt")
            .read_text(encoding="utf-8-sig")
            .replace("\\r\\n", "\n")
            .splitlines()
        )
        if len(meta) < 2:
            raise ValueError("Missing selected world's palette label")
        _, names = label_dependencies(
            load(a.game / "StreamingAssets/aa/catalog.json"), meta[1]
        )
        palette_inputs = [bundles / name for name in names]
        run(
            a,
            palette_inputs,
            scene,
            [
                "-m",
                "dump",
                "-t",
                "monoBehaviour",
                "--filter-by-name",
                "VoxelandBlockTypePrefab",
            ],
        )
        palette, seen = [], set()
        for path in scene.rglob("*.txt"):
            text = path.read_text(encoding="utf-8-sig")
            ident = re.search(r"UInt8 globalId = (\d+)", text)
            material = re.search(
                r"PPtr<Material> material\s+int m_FileID = (\d+)\s+SInt64 m_PathID = (-?\d+)",
                text,
            )
            filled = re.search(r"bool filled = (True|False)", text)
            if not ident or not material or not filled:
                raise ValueError("Incomplete Below Zero terrain palette entry")
            typ = int(ident[1])
            if typ in (0, 255):
                continue
            if typ in seen:
                raise ValueError("Duplicate global terrain palette ID")
            seen.add(typ)
            palette.append(
                (
                    typ,
                    filled[1] == "True",
                    path.parent.name.removesuffix("_export"),
                    int(material[1]),
                    int(material[2]),
                )
            )
    else:
        palette_inputs = [resources]
        # Runtime WorldStreamer loads Resources VoxelandBlockTypePrefab by globalId.
        # The old main scene's local array is an obsolete palette and must not be used.
        scene = a.work / "global-palette"
        run(
            a,
            [resources],
            scene,
            [
                "-m",
                "exportRaw",
                "-t",
                "monoBehaviour",
                "--filter-by-name",
                "VoxelandBlockTypePrefab",
            ],
            assembly=False,
        )
        palette = []
        source = resources.name
        seen = set()
        for path in scene.rglob("*.dat"):
            raw = path.read_bytes()
            if len(raw) < 32:
                raise ValueError("Truncated global terrain palette object")
            name_length = struct.unpack_from("<I", raw, 28)[0]
            start = (32 + name_length + 3) & ~3
            # Authored serializer layout: VoxelandTypeBase placement fields (40),
            # layer(4), filled+alignment(4), material PPtr(12), deco PPtr(12),
            # grass flag+alignment(4), mesh PPtr(12), grass material PPtr(12),
            # globalId+alignment(4). Refuse another schema instead of guessing.
            if len(raw) != start + 104:
                raise ValueError(
                    "Unsupported VoxelandBlockTypePrefab serialized schema"
                )
            typ = raw[start + 100]
            if typ in (0, 255):
                continue
            if typ in seen:
                raise ValueError("Duplicate global terrain palette ID")
            seen.add(typ)
            fid, pid = struct.unpack_from("<iq", raw, start + 48)
            palette.append((typ, bool(raw[start + 44]), source, fid, pid))
    if not palette:
        raise ValueError("Selected game has no valid global terrain palette")
    refs = a.work / "references.json"
    with (a.work / "assetstudio.log").open("a", encoding="utf-8") as log:
        subprocess.run(
            [
                str(a.dotnet),
                str(a.schema_probe),
                "--asset-references",
                str(a.assetstudio.parent / "AssetStudio.dll"),
                str(refs),
                *[str(p) for p in palette_inputs],
            ],
            env=dict(os.environ, DOTNET_ROLL_FORWARD="Major"),
            stdout=log,
            stderr=log,
            check=True,
        )
    links = json.loads(refs.read_text(encoding="utf-8-sig"))

    def target(src, fid):
        return src if fid == 0 else links[src][fid - 1]

    sources = {
        target(source, fid) for _, filled, source, fid, pid in palette if filled and pid
    }
    index = {p.name: p for p in a.game.iterdir() if p.is_file()}
    for path in sorted(bundles.glob("*.bundle")):
        for member in bundle_members(path):
            index[member] = path
    material_bundles = {index[s] for s in sources}
    material_dir = a.work / "materials"
    ids = {str(pid) for _, filled, _, _, pid in palette if filled and pid}
    run(
        a,
        material_bundles,
        material_dir,
        ["-m", "dump", "--load-all", "--filter-by-pathid", ",".join(sorted(ids))],
    )
    # Each bundle's serialized-file external table is needed for texture pointers.
    allrefs = a.work / "material-references.json"
    with (a.work / "assetstudio.log").open("a", encoding="utf-8") as log:
        subprocess.run(
            [
                str(a.dotnet),
                str(a.schema_probe),
                "--asset-references",
                str(a.assetstudio.parent / "AssetStudio.dll"),
                str(allrefs),
                *[str(p) for p in sorted(material_bundles)],
            ],
            env=dict(os.environ, DOTNET_ROLL_FORWARD="Major"),
            stdout=log,
            stderr=log,
            check=True,
        )
    links.update(json.loads(allrefs.read_text(encoding="utf-8-sig")))
    docs = {}
    for p in material_dir.rglob("*.txt"):
        try:
            d = json.loads(p.read_text(encoding="utf-8-sig"))
        except (ValueError, UnicodeError):
            continue
        if d.get("type") == "Material":
            docs[(p.parent.name.removesuffix("_export"), int(d["m_PathID"]))] = d
    required = {}
    records = [
        {
            "type": 0,
            "name": "Unavailable source terrain",
            "color": [0.68, 0.78, 0.80, 1.0],
        }
    ]

    def color(props, name, default=(1.0, 1.0, 1.0, 1.0)):
        value = {i["Key"]: i["Value"] for i in props.get("m_Colors", [])}.get(name)
        return [value.get(k, 1.0) for k in "RGBA"] if value else list(default)

    for typ, filled, source, fid, pid in palette:
        if not filled or not pid:
            continue
        src = target(source, fid)
        doc = docs.get((src, pid))
        if doc is None:
            raise ValueError(f"Missing source-qualified terrain material {src}:{pid}")
        props = doc["m_SavedProperties"]
        floats = {i["Key"]: i["Value"] for i in props.get("m_Floats", [])}
        envs = {i["Key"]: i["Value"] for i in props.get("m_TexEnvs", [])}
        rec = {
            "type": typ,
            "name": doc["m_Name"],
            "color": color(props, "_Color"),
            "side_color": color(props, "_Color"),
            "cap_color": color(props, "_CapColor"),
            "blend_sharpness": floats.get("_TriplanarBlendRange", 2.0),
            "properties": floats,
        }
        for label, key, scalar in [
            ("main", "_MainTex", "_TriplanarScale"),
            ("side", "_SideTexture", "_SideScale"),
            ("cap", "_CapTexture", "_CapScale"),
        ]:
            env = envs.get(key, {})
            ptr = env.get("m_Texture", {})
            # A saved-but-unused scale property reads as zero, which would
            # sample one texel everywhere and flatten the texture. Fall back
            # to the shared triplanar scale, then to a neutral repeat.
            scale = floats.get(scalar) or floats.get("_TriplanarScale") or 0.1
            rec["scale" if label == "main" else label + "_scale"] = [scale, scale]
            if ptr.get("m_PathID"):
                texsrc = target(src, ptr.get("m_FileID", 0))
                ident = int(ptr["m_PathID"])
                texture = (texsrc, ident)
                required[texture] = index.get(texsrc)
                rec[label] = texture
        # A pure-black colour multiplier hides its texture; that means the
        # property is unused in this material variant, not that the game
        # renders black terrain. Treat it as neutral white.
        for colour_key, labels in [
            ("color", ("main",)),
            ("side_color", ("side", "main")),
            ("cap_color", ("cap", "side", "main")),
        ]:
            if any(label in rec for label in labels) and not any(rec[colour_key][:3]):
                rec[colour_key] = [1.0, 1.0, 1.0, rec[colour_key][3]]
        # Shader side weight uses signed normal.y, cap alpha, angle and offset.
        rec["cap_angle"] = floats.get("_CapBorderBlendAngle", 1.0)
        rec["cap_border_offset"] = floats.get("_CapBorderBlendOffset", 0.0)
        rec["cap_threshold"] = -rec["cap_border_offset"] + 0.5 / max(
            rec["cap_angle"], 0.0001
        )
        rec["cap_border"] = floats.get("_CapBorderBlendRange", 0.1)
        records.append(rec)
    if len(records) < 2:
        raise ValueError(
            "Terrain palette contains no filled materials; "
            "no terrain textures can be shown for this game"
        )
    if not required:
        raise ValueError(
            "Terrain palette materials reference no albedo textures; "
            "no terrain textures can be shown for this game"
        )
    if any(p is None for p in required.values()):
        raise ValueError("A terrain albedo dependency bundle is missing")
    status("Decoding terrain textures", 0.55)
    textures = a.work / "textures"
    run(
        a,
        set(required.values()),
        textures,
        ["-t", "tex2d", "--filter-by-pathid", ",".join(str(i) for _, i in required)],
    )
    images = {
        (p.parent.name.removesuffix("_export"), int(p.stem)): p
        for p in textures.rglob("*.png")
    }
    status("Checking and saving terrain textures", 0.8)
    for rec in records:
        for label in ("main", "side", "cap"):
            if label not in rec:
                continue
            key = rec[label]
            image = images.get(key)
            if image is None:
                raise ValueError(f"Terrain texture did not decode: {key}")
            from PIL import Image

            with Image.open(image) as im:
                im.verify()
            name = hashlib.sha256(image.read_bytes()).hexdigest() + ".png"
            shutil.copy2(image, a.output / name)
            rec[label] = name
    result = {
        "version": 1,
        "materials": records,
        "source": "Selected game globalId Resources terrain palette and source-qualified material/albedo assets",
        "limitations": "Albedo preview; game lighting, normal maps, specular, emission, animated lava and alpha-driven material-border blending are not simulated.",
    }
    status("Writing terrain material index", 0.97)
    (a.output / "index.json").write_text(
        json.dumps(result, separators=(",", ":")) + "\n", encoding="utf-8"
    )
    print(
        json.dumps(
            {
                "event": "terrain-colours",
                "status": "Imported",
                "materials": len(records),
                "textures": len(required),
            }
        ),
        flush=True,
    )
    return result


def main():
    p = argparse.ArgumentParser(description=__doc__)
    for name in ("game", "output", "work", "assetstudio"):
        p.add_argument("--" + name, type=Path, required=True)
    p.add_argument("--dotnet", default="dotnet")
    p.add_argument(
        "--schema-probe",
        type=Path,
        default=Path(__file__).resolve().parents[1]
        / "importer/SchemaProbe/bin/Release/net8.0/SchemaProbe.dll",
    )
    extract(p.parse_args())


if __name__ == "__main__":
    main()
