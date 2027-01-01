# Third-party software and game content

Atlas is an unofficial companion to Subnautica and Below Zero, owned by Unknown Worlds Entertainment. No game files, extracted datasets, terrain, models, textures, dialogue, music, audio libraries, decompiled game source or player saves are included. Users supply their own installation, and imported content stays in the user's chosen local folder.

## Software included in release downloads

- **Rust application dependencies and fonts:** exact versions, declared licences, original notice texts and source links are listed in `THIRD-PARTY/Rust/rust-dependencies.json`. License and font notices are retained in that directory. Copies of notices omitted by published crate archives are included from their recorded upstream revisions.
- **Rust runtime:** standard-library copyright information and license texts from the build toolchain are included under `THIRD-PARTY/Rust/Rust-runtime`.
- **Symphonia audio components (MPL-2.0):** the unmodified published source for each included Symphonia crate is provided as `source.zip` in its `THIRD-PARTY/Rust` dependency folder, with the MPL license. This source remains available under MPL-2.0. The inventory also provides direct source-download links. Upstream: https://github.com/pdeljanov/Symphonia
- **SchemaProbe dependencies:** ICSharpCode.Decompiler 9.1.0.7988 (ILSpy, MIT) and Mono.Cecil (MIT). Their notices are in `THIRD-PARTY/Extraction-tools`. The full ILSpy desktop app, CLI and MCP server are not bundled. Upstream: https://github.com/icsharpcode/ILSpy and https://github.com/jbevain/cecil
- **Python:** CPython 3.13.7 from python-build-standalone, build 20250818. The runtime's original files remain intact. Additional build-project and bundled-library notices are in `THIRD-PARTY/Python`, with recorded source URLs and revision. Notices for pip and its vendored dependencies are retained there too; the original runtime includes their Python source. This includes notices for possible components across supported runtime platforms; not every component is present on every platform. Upstream: https://github.com/astral-sh/python-build-standalone/releases/tag/20250818

The small TerrainProbe adapter and native terrain processors are authored Atlas tools. TerrainProbe resolves required game assemblies from the user's installation; those assemblies are never included.

## Software downloaded during setup

These components are not included in the application ZIP. Their original license files are retained alongside their downloaded installations.

- **AssetStudioMod CLI 0.19.0:** downloaded from the upstream release after checksum verification. Its main project is MIT licensed; the archive contains additional libraries with their own terms. The main project notice is also supplied in `THIRD-PARTY/Extraction-tools`. https://github.com/aelurum/AssetStudioMod/releases/tag/v0.19.0
- **Microsoft .NET 8 runtime:** downloaded if needed. The official archive retains its license and third-party notices. https://github.com/dotnet/runtime
- **Python import dependencies:** NumPy 2.2.6 (BSD-3-Clause), Shapely 2.1.2 (BSD-3-Clause, with GEOS under LGPL-2.1), and Pillow 11.3.0 (HPND and bundled-library licences). Installed packages retain their upstream licence metadata. https://numpy.org/ https://shapely.readthedocs.io/ https://python-pillow.org/

Pinned download versions and hashes are recorded in `distribution/tool-catalog.json`. Atlas downloads software tools, not game content. Game audio is read using the FMOD library from the selected local installation; FMOD and game sounds are not redistributed.


## Atlas license

Atlas's own code is MIT licensed; LICENSE is included in the application resources. Third-party components keep their own licences, as listed above and in the THIRD-PARTY folder. Import dependencies are installed from version-pinned, SHA-256-allowlisted wheels using distribution/python-requirements.lock.
