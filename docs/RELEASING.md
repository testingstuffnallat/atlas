# Building release downloads

The README contains platform build requirements. Release builders also need Python 3.11+ (packaging uses `tomllib`; importing itself supports Python 3.10–3.13), .NET SDK 8, and the portable AssetStudioMod CLI version pinned in `distribution/tool-catalog.json`.

## Local packages

After `cargo build --release --locked`, publish SchemaProbe using Mono.Cecil from the pinned AssetStudio download, then package:

```sh
dotnet publish importer/SchemaProbe/SchemaProbe.csproj -c Release -o importer/SchemaProbe/published "-p:MonoCecilPath=/absolute/path/to/AssetStudio/Mono.Cecil.dll"
python3 distribution/package_release.py --game-managed "/absolute/path/to/Subnautica/Managed" --below-zero-managed "/absolute/path/to/SubnauticaZero/Managed"
```

The two Managed folders build the Subnautica and Below Zero TerrainProbe variants; a package always ships both, so packaging from scratch needs both games (or a complete pre-published helper, below). A variant already published under `importer/TerrainProbe/published/` is reused, and packaging stops before building anything if a missing variant has no Managed folder. On Windows, use `python` and Developer PowerShell. Run packaging on the target OS/CPU. Existing authored helpers can be supplied with `--schema-probe-dir` and `--terrain-probe-dir` (the latter must contain the Subnautica files plus a `below-zero/` folder). TerrainProbe's game references are compile-time inputs only and must never enter the package.

Outputs include the application ZIP, source ZIP and `release-audit.json`. On macOS, ad-hoc sign the finished application and recreate its ZIP with `ditto` to preserve permissions. Public notarization requires the maintainer's own Apple credentials.

## GitHub releases

Update the package version in Cargo.toml and Cargo.lock, commit, and push a matching `v<version>` tag. `.github/workflows/release.yml` builds native macOS ARM64/Intel, Linux x64 and Windows x64 packages. It publishes only after every package and audit succeeds, with checksums and per-platform audit reports. The workflow can also be started manually with an existing tag. It runs the full test workflow first and publishes nothing if tests fail, and it refuses to overwrite a release that already has assets.

`distribution/build-tools.json` pins an architecture-independent TerrainProbe adapter from an audited tools prerelease. It includes only the authored DLL and its two runtime metadata files, for each game. Source hashes prevent CI from using an outdated helper. After changing TerrainProbe, rebuild it locally against the installed games, publish a new six-file helper archive, and update the manifest's source/archive hashes and tools tag. Never upload game assemblies to a runner or release.

## Redistribution checks

> [!CAUTION]
> The package audit rejects known game datasets, assemblies, media, caches and saves. Do not weaken it to accommodate an import. Game content must remain on the user's machine, and game assemblies must never be uploaded to a runner or release.

Each package must contain:

- Rust dependency inventory, license texts, author notices and available upstream source links.
- Source archives for MPL-covered Symphonia components, accompanied by the MPL license.
- Notices for the Rust runtime, Python runtime and its bundled libraries, and the managed extraction helper's dependencies.
- Existing font licenses and separately downloaded tools' notices.

Some crates omit license files from their published source. The exact upstream texts and attribution are retained under `distribution/licenses/rust-extra`, with their origin URLs/revisions. Update these when changing dependencies. Packaging refuses dependencies without notice files. Python build notices are retained under `distribution/licenses/Python` for the pinned runtime build; update these together with that runtime.

The generated audit and included licenses describe the package contents. Review new dependencies and their redistribution terms before shipping them. Native CI packaging alone does not verify interactive use or game imports on every platform.

## Public repository and downloads

Everything is public in the one repository, `testingstuffnallat/atlas`: source,
documentation, the GitHub Pages site and release downloads. The release workflow
publishes the platform ZIPs, their `.zip.sha256` checksums, `Atlas-source.zip`
and the per-platform audit reports on that repository's releases page, which is
where the README and site download links point.

There is no separate user-facing README to keep in sync. Binary packages and the
source ZIP ship the root `README.md`, with screenshot paths rewritten to absolute
repository URLs because screenshots are not copied into packages. Required
third-party notices and upstream source copies remain inside application ZIPs.
Imported game content and game assemblies must never be uploaded to a release.
