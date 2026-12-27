# Atlas assets

The Atlas logo was supplied by the project owner. `atlas-icon.png` is the original supplied PNG, unchanged.

- `Atlas.icns`: macOS icon, generated with Apple's `sips` and `iconutil`, including standard 16–1024 pixel representations.
- `Atlas.ico`: Windows icon container using the same artwork at standard icon sizes.
- `atlas-icon.rgba`: 256 × 256 RGBA version used by the application window on Windows and Linux. macOS keeps the bundled `Atlas.icns` for its running Dock icon.

Windows and Linux use the supplied artwork; only the file format and required icon sizes differ. The macOS conversion uses a standard `.iconset` folder with `icon_NxN.png` and `icon_NxN@2x.png` representations, then `iconutil -c icns Atlas.iconset -o Atlas.icns`.

## Basic Setup images

The eight PNGs under `basic-setup/` were supplied by the project owner and are embedded in the application unchanged. Atlas centre-crops the three map images to a square at draw time; it does not crop the five data-card images.
