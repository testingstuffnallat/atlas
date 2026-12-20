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

# Shader property names vary between game builds and material variants.
# The first name present wins; the canonical names come first so existing
# palettes extract identically. Missing a side/cap name would otherwise
# produce a cap-only or side-only record whose unused colour property is
# often black, rendering uniform near-black slopes.
TEXTURE_PROPERTIES = {
    "main": ("_MainTex", "_MainTexture", "_BaseMap", "_DiffuseTex"),
    "side": ("_SideTexture", "_SideTex", "_SideMap"),
    "cap": ("_CapTexture", "_CapTex", "_CapMap", "_TopTexture", "_TopTex"),
}
SCALE_PROPERTIES = {
    "main": ("_TriplanarScale", "_MainScale"),
    "side": ("_SideScale", "_SideTextureScale"),
    "cap": ("_CapScale", "_CapTextureScale", "_TopScale"),
}
COLOR_PROPERTIES = {
    "color": ("_Color", "_BaseColor"),
    "side_color": ("_SideColor", "_SideColour", "_Color", "_BaseColor"),
    "cap_color": ("_CapColor", "_CapColour", "_TopColor", "_TopColour"),
}


def first_present(mapping, names):
    """First (name, value) present in mapping, else (None, None)."""
    for name in names:
        if name in mapping:
            return name, mapping[name]
    return None, None


def usable_scale(value, fallback):
    """Triplanar repeats per metre, or fallback when degenerate.

    Mirrors the loader sanitise: below 0.005 the texture repeats over
    more than 200 m (one texel at map zoom) and above 2 it repeats
    every half metre (mip-averaged flat), so neither can be the scale
    the game renders with.
    """
    if value is not None and 0.005 <= abs(value) <= 2.0:
        return value
    return fallback


def clamp_sharpness(value):
    """Authored triplanar sharpness, clamped only against nonsense.

    Some games author values around 67; the shader normalises its
    triplanar weights before the sharpness power, so high values are
    safe and flattening them would soften the authored blend.
    """
    return min(max(value if value is not None else 2.0, 0.05), 128.0)


def clamp_cap_border(value):
    """Authored cap border softness; values up to 1.0 occur in game data."""
    return min(max(value if value is not None else 0.1, 0.005), 1.0)


def repair_colour(colour):
    """Neutral white for a near-black multiplier; clamped otherwise.

    A colour whose brightest channel is under 0.03 crushes any texture
    to uniform near-black, which means the property is unused in this
    material variant rather than an authored tint.
    """
    rgb = [min(max(v, 0.0), 4.0) for v in colour[:3]]
    if all(v < 0.03 for v in rgb):
        rgb = [1.0, 1.0, 1.0]
    return rgb + [colour[3] if len(colour) > 3 else 1.0]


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
    from game_profile import profile_for_game_root
    from game_world import world_dir

    scene = a.work / "global-palette"
    if profile_for_game_root(a.game).pointer_reference:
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

    def color(props, names):
        colours = {i["Key"]: i["Value"] for i in props.get("m_Colors", [])}
        _, value = first_present(colours, names)
        return [value.get(k, 1.0) for k in "RGBA"] if value else [1.0, 1.0, 1.0, 1.0]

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
        _, sharpness = first_present(
            floats, ("_TriplanarBlendRange", "_TriplanarBlendSharpness")
        )
        rec = {
            "type": typ,
            "name": doc["m_Name"],
            "color": color(props, COLOR_PROPERTIES["color"]),
            "side_color": color(props, COLOR_PROPERTIES["side_color"]),
            "cap_color": color(props, COLOR_PROPERTIES["cap_color"]),
            "blend_sharpness": clamp_sharpness(sharpness),
            "properties": floats,
            "texture_properties": sorted(envs),
            "color_properties": sorted(
                i["Key"] for i in props.get("m_Colors", [])
            ),
        }
        triplanar = usable_scale(floats.get("_TriplanarScale"), 0.1)
        for label in ("main", "side", "cap"):
            _, env = first_present(envs, TEXTURE_PROPERTIES[label])
            env = env or {}
            ptr = env.get("m_Texture", {})
            # A saved-but-unused scale property reads as zero or another
            # degenerate value, which would sample one texel everywhere
            # and flatten the texture. Fall back to the shared triplanar
            # scale, then to a neutral repeat.
            _, raw_scale = first_present(floats, SCALE_PROPERTIES[label])
            scale = usable_scale(raw_scale, triplanar)
            rec["scale" if label == "main" else label + "_scale"] = [scale, scale]
            if ptr.get("m_PathID"):
                texsrc = target(src, ptr.get("m_FileID", 0))
                ident = int(ptr["m_PathID"])
                texture = (texsrc, ident)
                required[texture] = index.get(texsrc)
                rec[label] = texture
        # Repair every colour of a textured material: through the
        # side/cap fallback chain any of them can end up multiplying a
        # texture (a cap-only material's slopes use the cap colour, and
        # its unused main colour must not stay black either).
        if any(label in rec for label in ("main", "side", "cap")):
            for colour_key in ("color", "side_color", "cap_color"):
                rec[colour_key] = repair_colour(rec[colour_key])
        # Shader side weight uses signed normal.y, cap alpha, angle and
        # offset. An absent or implausible angle (zero, negative, or
        # degrees rather than a slope factor) is omitted so the loader
        # uses the threshold transition instead of inventing 1.0.
        _, angle = first_present(
            floats, ("_CapBorderBlendAngle", "_CapBlendAngle")
        )
        _, offset = first_present(
            floats, ("_CapBorderBlendOffset", "_CapBlendOffset")
        )
        _, border = first_present(
            floats, ("_CapBorderBlendRange", "_CapBlendRange")
        )
        rec["cap_border_offset"] = min(max(offset or 0.0, -2.0), 2.0)
        if angle is not None and 0.0 < angle <= 8.0:
            rec["cap_angle"] = angle
            rec["cap_threshold"] = -rec["cap_border_offset"] + 0.5 / angle
        else:
            rec["cap_threshold"] = 0.5
        rec["cap_border"] = clamp_cap_border(border)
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
