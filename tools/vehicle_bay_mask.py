"""Resolve the crafting mask by ConstructorInput's serialized texture reference.

A texture name or dimensions alone do not establish identity: the constructor
also contains a same-size coloured display texture. Export the mask separately
and reject coloured display imagery before writing an eligibility mask.
"""

import json
import re
import xml.etree.ElementTree as ET
from pathlib import Path
from PIL import Image


def single(folder, name):
    matches = sorted(Path(folder).rglob(name))
    if len(matches) != 1:
        raise ValueError(f"Expected one {name} in {folder}; found {len(matches)}")
    return matches[0]


def read_mask(component, folder):
    pointer = component["validCraftPositionMap"]
    if pointer["m_FileID"] != 0:
        raise ValueError(
            "The crafting mask references an external serialized file; resolve it before importing."
        )
    assets = ET.parse(Path(folder) / "assets.xml").getroot()
    matches = [
        a
        for a in assets
        if a.findtext("Type") == "Texture2D"
        and a.findtext("PathID") == str(pointer["m_PathID"])
    ]
    if (
        len(matches) != 1
        or matches[0].findtext("Name") != "ValidConstructorPlacementMask"
    ):
        raise ValueError(
            "Cannot resolve ConstructorInput.validCraftPositionMap to the exported placement-mask asset."
        )
    asset = matches[0]
    texture = single(folder, asset.findtext("Name") + ".png")
    with Image.open(texture) as opened:
        image = opened.convert("RGBA")
    if image.size != (512, 512):
        raise ValueError(f"Unexpected placement-mask dimensions: {image.size}")
    pixels = list(image.getdata())
    # BC1/RGB565 quantization introduces a small tint even in a neutral mask.
    if any(max(r, g, b) - min(r, g, b) > 16 for r, g, b, _ in pixels):
        raise ValueError(
            "The exported placement mask contains coloured display artwork. Re-export the placement-mask asset independently."
        )
    mask = bytes(1 if p[1] > 127 else 0 for p in pixels)
    if not 0 < sum(mask) < len(mask):
        raise ValueError("The placement mask has no distinct allowed/excluded regions.")
    return (
        texture,
        mask,
        image.size,
        dict(
            texture=asset.findtext("Name"),
            texture_path_id=pointer["m_PathID"],
            pointer_file_id=pointer["m_FileID"],
            serialized_source=asset.findtext("Source"),
            selection="ConstructorInput.validCraftPositionMap serialized reference; isolated texture export",
            export_orientation="AssetStudio ConvertToImage(true) flips Unity pixels vertically; binary preserves exported PNG orientation",
        ),
    )


def tech_type_names(enum_text):
    """Numeric TechType -> name from SchemaProbe enum evidence.

    Spawn-point tech types are serialized as numbers; resolving them
    through the selected game's enum keeps Below Zero (or a renumbered
    update) from inheriting Subnautica's hard-coded IDs.
    """
    return {
        int(value): name
        for name, value in re.findall(r"^\s*(\w+)\s*=\s*(-?\d+)", enum_text, re.M)
    }
