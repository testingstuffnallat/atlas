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

## Pushing

Ask in chat before triggering any push approval dialogue, for `main` or any
branch. An earlier go-ahead for a batch is not a standing go-ahead to trigger
each dialogue unannounced. Push related work as grouped commits, one group of
related changes per push, with approval scoped to the group named. Keep the
repository to the single `main` branch. After a push, report the pushed SHA
and title, any squashed-commit note, remote-tree verification, cleanup, CI
status, exact local pull/build/run commands, reimports needed in order,
visual checks, and any follow-up scripts or reruns, in the same message.

## GitHub releases

1. Update the package version in Cargo.toml and Cargo.lock and commit it.
2. Write the release notes as a finished text file and get them approved as
   exact text. Never hand a summary to the publishing step and let it expand
   the notes.
3. Create an empty draft release for the `v<version>` tag, targeted at the
   release commit, with that exact notes text as its body and no assets. Do
   this before pushing the tag.
4. Push the matching `v<version>` tag. `.github/workflows/release.yml` builds
   native macOS ARM64/Intel, Linux x64 and Windows x64 packages, reuses only
   that empty draft, and refuses to overwrite a release that already has
   assets or is published. It publishes only after every package and audit
   succeeds, with checksums and per-platform audit reports, and runs the full
   test workflow first, publishing nothing if tests fail. The workflow can
   also be started manually with an existing tag.
5. After publishing, verify the live release: body exactly matching the
   approved notes text, all platform ZIPs, checksums, source ZIP and audit
   reports present, and the latest/prerelease flag correct. A successful
   workflow run is not proof the live body is right.

If the empty-draft step is missed, the workflow creates the draft with short
fallback notes instead. That fallback is a safety net, not the release notes:
replace it with the approved exact text and verify the live body as above.
Release notes must carry the macOS quarantine warning from the README and
site (`xattr -dr com.apple.quarantine "/Applications/Atlas.app"`), since Atlas
is not notarized.

`distribution/build-tools.json` pins an architecture-independent TerrainProbe adapter from an audited tools prerelease. It includes only the authored DLL and its two runtime metadata files, for each game. Source hashes prevent CI from using an outdated helper. After changing TerrainProbe, rebuild it locally against the installed games, publish a new six-file helper archive, and update the manifest's source/archive hashes and tools tag. Never upload game assemblies to a runner or release.

Packaging and dependency controls for downloaded tools, archive extraction
and pinned Python dependencies are in [SECURITY.md](SECURITY.md).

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
