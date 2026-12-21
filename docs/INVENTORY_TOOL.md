# Atlas names-only inventory tool

`tools/atlas_inventory.py` is a standalone Python 3 terminal tool, separate
from the Atlas GUI. It reads a game install folder and writes names and sizes
only: no game files, asset contents, serialized values, method bodies or
decompiled source are included.

It is useful when development needs exact asset, sprite, prefab, Addressables
or C# type/field names without sharing a game install or exported game data.

## Run

From the repository root:

```sh
python3 tools/atlas_inventory.py "/path/to/Subnautica" -o ~/Desktop/subnautica-inventory.zip
python3 tools/atlas_inventory.py "/path/to/SubnauticaZero" -o ~/Desktop/below-zero-inventory.zip
```

Use the folder containing `Subnautica.app`/`Subnautica_Data`, or the data
folder itself. On Mac that is often inside the app bundle:
`Subnautica.app/Contents/Resources/Data` also works, as does the whole
`.app` folder.

## What it collects

- Full relative file tree with sizes (`--hashes` adds SHA-256, slower)
- Addressables catalog provider names and internal IDs, which include bundle
  names and authored asset paths
- Every managed .NET assembly it can parse: assembly/reference names, type
  namespaces/names, field names, method names, property/event names, type and
  member references. This is metadata-table reading only; nothing is
  decompiled or executed.
- Optional AssetStudio asset lists, if you point it at an existing
  AssetStudioModCLI:

```sh
python3 tools/atlas_inventory.py "/path/to/Subnautica" \
  --assetstudio "/path/to/AssetStudioModCLI.dll" \
  -o ~/Desktop/subnautica-inventory.zip
```

That optional pass runs AssetStudio in dump mode per bundle/assets file,
keeps only asset name/type/container from its XML asset list, and discards the
dump output in a temporary folder. It can take a long time on a full install;
`--assetstudio-limit 3` smoke-tests the first three bundles.

## Privacy check before sending

The output zip contains `inventory.json` and `summary.json`. Paths are
relative to the game folder you pass in, so your home folder name is not
included. Open `summary.json` first, and skim `inventory.json` if you want to
confirm there is nothing personal in file names.

## Limits

Names alone do not prove serialized values, geometry, audio rendering or
runtime behaviour. Those still need a real import, import log or exported
JSONs from Atlas.
