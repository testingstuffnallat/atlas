"""Delete only authored dataset paths, with atomic activation and metadata repair."""

import argparse, hashlib, json, shutil, uuid
from pathlib import Path
import data_sections as sections
from game_profile import legacy_profile


# Edit a staged copy and repair media links before swapping directories; retain rollback on activation failure.
def delete(root, key, atlas_root=None):
    root = root.resolve()
    if not root.is_dir():
        return
    manifest = sections.read(root, "manifest.json", {})
    owned = sections.files(key, legacy_profile(manifest.get("game_id")))
    # Flat legacy: dataset is the Atlas root itself. Staging in
    # root.parent would escape the chosen root, and swapping the
    # directory would move settings/tools with it, so edit in
    # place with owned-path backups inside the root instead.
    in_place = atlas_root is not None and Path(atlas_root).resolve() == root
    staging_parent = (
        Path(atlas_root).resolve() / "tmp" if atlas_root else root.parent
    )
    staging_parent.mkdir(parents=True, exist_ok=True)
    ready = root if in_place else staging_parent / (root.name + ".delete-" + uuid.uuid4().hex)
    backup = staging_parent / (root.name + ".delete-backup-" + uuid.uuid4().hex)
    try:
        # Refuse links rather than copying/deleting anything outside
        # this cache. Preserved trees (map imports/artifacts) are
        # renamed, never copied or deleted here, so their contents
        # (including Rust-owned views) are not scanned.
        if any(
            p.is_symlink()
            and p.relative_to(root).parts[0] not in sections.PRESERVED_TOP
            for p in root.rglob("*")
        ):
            raise ValueError(
                "Imported data contains a symbolic link; deletion was not performed."
            )
        if in_place:
            backup.mkdir(parents=True)
            for name in [*owned, "manifest.json"]:
                source = root / name
                if source.is_dir():
                    shutil.copytree(source, backup / name)
                elif source.exists():
                    (backup / name).parent.mkdir(parents=True, exist_ok=True)
                    shutil.copy2(source, backup / name)
        else:
            # Preserved trees can be gigabytes of map artifacts;
            # rename them into the ready tree at swap time instead
            # of copying them through staging.
            shutil.copytree(
                root,
                ready,
                ignore=lambda directory, names: [
                    name for name in names
                    if Path(directory) == root
                    and name in sections.PRESERVED_TOP
                ],
            )
        # Upgrade caches made before media indexes were separate, before removing entries.
        if (
            "recipes.json" in owned
            and "crafting-icons" not in owned
            and (ready / "recipes.json").is_file()
            and not (ready / "crafting-icons.json").exists()
        ):
            (ready / "crafting-icons.json").write_text(
                json.dumps(sections.icon_index(ready)) + "\n", encoding="utf-8"
            )
        if (
            "events.json" in owned
            and "event-audio" not in owned
            and (ready / "events.json").is_file()
            and not (ready / "event-audio.json").exists()
        ):
            (ready / "event-audio.json").write_text(
                json.dumps(sections.audio_index(sections.read(ready, "events.json")))
                + "\n",
                encoding="utf-8",
            )
        if key in ("all", "map", "mesh3d", "terrain"):
            # The legacy mesh-depth sidecar belongs to the mesh and
            # surface grid being deleted.
            shutil.rmtree(ready / "mesh-depth", ignore_errors=True)
        for name in owned:
            target = ready / name
            if target.is_dir():
                shutil.rmtree(target)
            elif target.exists():
                target.unlink()
        if "crafting-icons" in owned and (ready / "recipes.json").is_file():
            doc = sections.read(ready, "recipes.json")
            for item in doc:
                item.pop("icon", None)
            (ready / "recipes.json").write_text(
                json.dumps(doc) + "\n", encoding="utf-8"
            )
        if "event-audio" in owned and (ready / "events.json").is_file():
            doc = sections.read(ready, "events.json")
            doc["media_version"] = 0
            for event in doc["events"]:
                event.pop("audio", None)
                event.pop("unavailable_audio", None)
            (ready / "events.json").write_text(json.dumps(doc) + "\n", encoding="utf-8")
        if "encyclopedia-images" in owned and (ready / "encyclopedia.json").is_file():
            doc = sections.read(ready, "encyclopedia.json")
            for entry in doc["entries"]:
                entry["image"] = None
            (ready / "encyclopedia.json").write_text(
                json.dumps(doc) + "\n", encoding="utf-8"
            )
        manifest = sections.read(ready, "manifest.json", {"schema_version": 1})
        manifest["files"] = {
            p.relative_to(ready).as_posix(): {
                "bytes": p.stat().st_size,
                "sha256": hashlib.sha256(p.read_bytes()).hexdigest(),
            }
            for p in ready.rglob("*")
            if p.is_file()
            and p.name != "manifest.json"
            and p.relative_to(ready).parts[0] not in sections.PRESERVED_TOP
        }
        if key == "all":
            if (ready / "manifest.json").exists():
                (ready / "manifest.json").unlink()
        else:
            (ready / "manifest.json").write_text(
                json.dumps(manifest, indent=2) + "\n", encoding="utf-8"
            )
        if not in_place:
            # The legacy mesh-depth sidecar is deleted with its mesh/
            # grid; other preserved trees move across untouched.
            preserved = [
                name for name in sections.PRESERVED_TOP
                if (root / name).exists()
                and not (
                    name == "mesh-depth"
                    and key in ("all", "map", "mesh3d", "terrain")
                )
            ]
            try:
                for name in preserved:
                    (root / name).replace(ready / name)
                root.replace(backup)
                try:
                    ready.replace(root)
                except BaseException:
                    backup.replace(root)
                    raise
            except BaseException:
                for name in preserved:
                    if (ready / name).exists() and not (root / name).exists():
                        (ready / name).replace(root / name)
                raise
            shutil.rmtree(backup)
        if key == "unfinished":
            # Mesh Depth sidecars are Unfinished data too; the
            # preserved artifact tree moved across untouched above.
            shutil.rmtree(root / "map-artifacts" / "mesh-depth", ignore_errors=True)
            shutil.rmtree(root / "mesh-depth", ignore_errors=True)
    except BaseException:
        if in_place and backup.exists():
            # Restore owned paths and manifest from the in-root backup.
            for name in [*owned, "manifest.json"]:
                target = root / name
                if target.is_dir():
                    shutil.rmtree(target)
                elif target.exists():
                    target.unlink()
                source = backup / name
                if source.is_dir():
                    shutil.copytree(source, target)
                elif source.exists():
                    target.parent.mkdir(parents=True, exist_ok=True)
                    shutil.copy2(source, target)
        raise
    finally:
        if in_place:
            if backup.exists():
                shutil.rmtree(backup)
        elif ready.exists():
            shutil.rmtree(ready)


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--data", type=Path, required=True)
    p.add_argument("--delete", required=True)
    p.add_argument("--atlas-root", type=Path)
    a = p.parse_args()
    delete(a.data, a.delete, a.atlas_root)


if __name__ == "__main__":
    main()
