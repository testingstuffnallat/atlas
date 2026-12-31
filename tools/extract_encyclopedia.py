#!/usr/bin/env python3
"""Extract authored PDA entries, localized paths and referenced images from local exports.

PDAData is exported from main.unity using MonoBehaviour dump mode. Texture2D
exports use assetName_pathID naming and an XML index. PPtr IDs are scoped to
PDAData's serialized Source file; unrelated same-number textures are rejected.
"""

from pathlib import Path
import argparse, hashlib, json, re, shutil, xml.etree.ElementTree as ET
from dump_parse import jsonc
from fs_utils import ensure_dir



def entries_from_dump(text):
    section = text.split("List`1 encyclopedia", 1)[1].split("\n\tList`1 ", 1)[0]
    expected = int(re.search(r"int size = (\d+)", section)[1])
    entries = []
    for match in re.finditer(
        r"^\t{3}\[\d+\]\n(.*?)(?=^\t{3}\[\d+\]\n|\Z)", section, re.M | re.S
    ):
        block = match[1]

        def string(name):
            value = re.search(
                r"^\s*string " + name + r' = ("(?:\\.|[^"\\])*")', block, re.M
            )
            if not value:
                raise ValueError("Missing encyclopedia " + name)
            return json.loads(value[1])

        image = re.search(
            r"PPtr<Texture2D> image\s+int m_FileID = (-?\d+)\s+SInt64 m_PathID = (-?\d+)",
            block,
        )
        if not image:
            raise ValueError("Missing image pointer")
        entries.append(
            dict(
                id=string("key"),
                path=string("path"),
                image_file=int(image[1]),
                image_id=int(image[2]),
                kind=int(re.search(r"SInt32 kind = (\d+)", block)[1]),
                # Live flag: PDAEncyclopedia.Initialize adds every
                # unlocked entry at startup.
                unlocked=bool(re.search(r"bool unlocked = True\b", block)),
            )
        )
    if len(entries) != expected:
        raise ValueError(f"Incomplete encyclopedia array: {len(entries)}/{expected}")
    if len({e["id"].casefold() for e in entries}) != len(entries):
        raise ValueError("Duplicate encyclopedia entry IDs")
    return entries


# Join authored category paths, localized text, and image references by entry identifier.
def extract(dump, textures, language, output, only=None):
    if only not in (None, "entries", "images"):
        raise ValueError("Unknown encyclopedia split: " + str(only))
    # Entries mode publishes the authored relative image paths
    # (a hash of the entry key) without touching texture exports;
    # images mode copies/verifies those files without needing
    # localization. Combined mode keeps both validations.
    if only != "images":
        if language is None:
            raise ValueError("Encyclopedia entries require --language")
        lang = jsonc(language)
    if only != "entries" and textures is None:
        raise ValueError("Encyclopedia images require --textures")
    text = dump.read_text(encoding="utf-8-sig").replace("\r\n", "\n")
    records = entries_from_dump(text)
    if only == "entries":
        ensure_dir(output, parents=True, exist_ok=True)
        entries = []
        for record in records:
            key = record["id"]
            parts = [v for v in re.split(r"[/\\]", record["path"]) if v]

            def localized(k):
                if k not in lang:
                    raise ValueError("Missing game localization: " + k)
                return lang[k]

            entry = dict(
                id=key,
                title=localized("Ency_" + key),
                category=[
                    localized("EncyPath_" + "/".join(parts[: i + 1]))
                    for i in range(len(parts))
                ],
                category_ids=parts,
                body=localized("EncyDesc_" + key),
                kind=record["kind"],
                available_from_start=record["unlocked"],
            )
            if record["image_id"]:
                entry["image"] = (
                    "encyclopedia-images/"
                    + hashlib.sha256(key.encode()).hexdigest()[:24]
                    + ".png"
                )
            entries.append(entry)
        result = dict(schema_version=1, language="English", entries=entries)
        (output / "encyclopedia.json").write_text(
            json.dumps(result, ensure_ascii=False, indent=2) + "\n", encoding="utf-8"
        )
        return result
    from PIL import Image
    marker = dump.parent / "selected-pda.json"
    selected = (
        json.loads(marker.read_text(encoding="utf-8")) if marker.is_file() else None
    )
    sources = (
        [
            a.findtext("Source")
            for a in ET.parse(dump.parent / "assets.xml").findall("Asset")
            if (
                a.findtext("Name") == selected["name"]
                and int(a.findtext("PathID")) == selected["path_id"]
            )
            if selected
        ]
        if selected
        else [
            a.findtext("Source")
            for a in ET.parse(dump.parent / "assets.xml").findall("Asset")
            if a.findtext("Name") == "PDAData"
        ]
    )
    if len(set(sources)) != 1:
        raise ValueError("Expected one PDAData serialized source")
    source_name = Path(sources[0]).name
    links_path = textures / "source-links.json"
    links = (
        json.loads(links_path.read_text(encoding="utf-8"))
        if links_path.is_file()
        else {}
    )
    index = {}
    for asset in ET.parse(textures / "assets.xml").findall("Asset"):
        if asset.findtext("Type") == "Texture2D":
            key = (Path(asset.findtext("Source")).name, int(asset.findtext("PathID")))
            if key in index:
                raise ValueError("Ambiguous source-qualified encyclopedia texture")
            index[key] = asset.findtext("Name")
    ensure_dir(output, parents=True, exist_ok=True)
    images = output / "encyclopedia-images"
    ensure_dir(images, exist_ok=True)
    entries = []
    for record in records:
        key = record["id"]
        parts = [v for v in re.split(r"[/\\]", record["path"]) if v]

        def localized(k):
            if k not in lang:
                raise ValueError("Missing game localization: " + k)
            return lang[k]

        # Images mode needs only the key and its image reference;
        # localized text fields are not built (or required) there.
        entry = dict(id=key) if only == "images" else dict(
            id=key,
            title=localized("Ency_" + key),
            category=[
                localized("EncyPath_" + "/".join(parts[: i + 1]))
                for i in range(len(parts))
            ],
            category_ids=parts,
            body=localized("EncyDesc_" + key),
            kind=record["kind"],
            # The serialized unlocked flag is dead: it does not
            # make the entry available by default, so it is not
            # published as availability evidence.
        )
        if record["image_id"]:
            image_source = source_name
            if record["image_file"] != 0:
                externals = links.get(source_name, [])
                file_id = record["image_file"]
                if not 0 < file_id <= len(externals):
                    raise ValueError(
                        "External image reference requires a serialized-file resolver: "
                        + key
                    )
                image_source = Path(externals[file_id - 1]).name
            name = index.get((image_source, record["image_id"]))
            if name is None:
                raise ValueError("Missing same-source texture: " + key)
            source = textures / f"{name} @{record['image_id']}.png"
            if not source.is_file():
                raise ValueError("Missing decoded image: " + str(source))
            # Stable safe names do not depend on game labels or permit traversal.
            relative = (
                "encyclopedia-images/"
                + hashlib.sha256(key.encode()).hexdigest()[:24]
                + ".png"
            )
            with Image.open(source) as image:
                image.verify()
            shutil.copy2(source, output / relative)
            entry["image"] = relative
        entries.append(entry)
    result = dict(schema_version=1, language="English", entries=entries)
    if only != "images":
        (output / "encyclopedia.json").write_text(
            json.dumps(result, ensure_ascii=False, indent=2) + "\n", encoding="utf-8"
        )
    return result


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--dump", type=Path, required=True)
    # Each split needs only its own inputs; combined mode (the
    # default) still requires both, enforced in extract().
    p.add_argument("--textures", type=Path)
    p.add_argument("--language", type=Path)
    p.add_argument("--output", type=Path, required=True)
    p.add_argument("--only", choices=("entries", "images"))
    a = p.parse_args()
    if a.only is None and (a.textures is None or a.language is None):
        p.error("--textures and --language are required without --only")
    data = extract(a.dump, a.textures, a.language, a.output, only=a.only)
    print(
        json.dumps(
            dict(
                entries=len(data["entries"]),
                images=sum("image" in e for e in data["entries"]),
            )
        )
    )


if __name__ == "__main__":
    main()
