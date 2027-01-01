# Packaging and dependency controls

- Downloaded tool archives retain the catalog's cryptographic checksums.
- ZIP and tar extraction reject escaping paths. Tar additionally uses `filter='data'`; an interpreter without that filter is rejected rather than silently using unsafe extraction. Only regular files, directories and safe runtime links are accepted from tar archives.
- Each archive is limited to **2 GiB unpacked**, **512 MiB per member**, and **100,000 members**. Hardlinks count their referenced logical size. Limits are enforced before extracting each member; ZIP payload sizes are checked while streaming. Failed installations discard their dedicated staging directory.
- Export directories are created atomically with Unix mode **0700**, before request/log files are written. Existing paths are not reused. Windows inherits the per-user TEMP directory's access controls; this does not replace Windows ACLs.
- `distribution/python-requirements.lock` pins NumPy, Shapely and Pillow versions and allowed wheel SHA-256 hashes across supported platforms. Pip uses isolated mode, the PyPI index, hash checking, binary wheels only, and no dependency resolution. Existing environments must match the catalog versions to be reused. This verifies downloaded artifacts; it does not attest to a user's externally supplied Python installation or detect later modification of installed files.
- All third-party GitHub Actions in the release workflow use full commit SHAs. Version comments are informative, not executable pins. Updating one requires reviewing the upstream change and replacing its SHA explicitly.

To update Python dependencies, edit `distribution/tool-catalog.json`, run
`python3 distribution/lock_python_dependencies.py`, review the resulting lock diff,
and verify wheel availability for each supported OS/architecture. The updater is an explicit maintainer operation and is never run by application setup.

Atlas's own code is MIT licensed. Keep LICENSE and THIRD-PARTY in binary distributions.
