# Optional terrain colours

Terrain colours are a separate local import. They use the selected game's global
terrain palette and original albedo textures. Geometry does not need rebuilding.
Game material data and images stay in the user's data cache and are excluded from
the authored distribution.

## Import identity and source rules

The world streamer uses the Resources terrain palette. The older local array in
the main scene is not the world palette. Each Resources palette prefab supplies a
`globalId` and a material reference; the importer uses that global ID as the voxel
material number. IDs 0 and 255 are invalid palette entries. Valid duplicate IDs
are rejected. The importer creates a separate neutral record at ID 0 for vertices
whose source terrain could not be sampled.

Material and texture references are resolved using both their serialized source
file and object ID. Numeric object IDs alone are not unique. The existing schema
helper reads each source's external reference table. UnityFS directory metadata
locates the source bundle without decoding unrelated texture payloads. All
referenced texture images must decode successfully before the index is written.

The global prefab parser supports the inspected serialized field layout: a
variable-length aligned MonoBehaviour header followed by 104 bytes containing
placement settings, material/decorative references, and the global ID. It rejects
other object lengths. This is a supported-format check, not a promise that every
future game build preserves this schema. Platform-specific Addressables directory
names and bundle names are discovered from the chosen installation.

## Appearance

The preview applies original material colour multipliers and scalar world-space
texture scales. Triplanar projections use world XZ, YZ and YX coordinates. Their
weights follow the normal components raised to twice the material's blend
sharpness. Capped materials use the cap image's alpha, signed upward normal,
border angle, offset and softness to transition between cap and side textures.
Texture alpha supplies surface-pattern information; it is not treated as ordinary
transparent terrain. Shader property names vary between game builds and material
variants, so the importer accepts the known aliases for the main, side and cap
textures, colours and scales, and records the property names each material
actually carries. A material with only a cap texture shows that texture on
slopes too, and degenerate values from unused properties (near-black colours,
scales that would sample one texel or mip-average flat, implausible cap
angles) are repaired on import and again on load, so already-imported
datasets are fixed without a reimport. Authored high blend sharpness
(values around 67 occur), wide cap borders and derived cap thresholds
above 1 are legitimate game values and are preserved; triplanar weights
are normalised before the sharpness power so diagonal slopes keep their
side texture at any sharpness.

The preview does not reproduce the game's lighting, normal maps, specular effects,
emission or animated lava. Blending between different voxel materials uses mesh
vertex weights; the game's additional texture-alpha-driven border effects are
not reproduced. Unsampled source geometry stays neutral rather than receiving an
invented material.

## Selected-game verification

A full extraction from the inspected local installation produced 233 valid global
material IDs and 95 decoded albedo images. Including the neutral record, the
colour index contains 234 records. All 191 material values used by a 1,771,319
vertex terrain sample were covered, including ID 252. ID 0 accounted for 880,183
vertices whose sampler could not assign an actual source material. These figures
are verification results for that installation, not hard-coded importer limits.

Cave ground selection is resolved from enclosed floor/ceiling intervals before
building the depth map. Texture views clip against a per-pixel cut within the
selected air space, rather than keeping all triangles within a fixed eight-metre
height allowance. This separates low ceilings from floors without changing the
imported geometry or its material bindings.

## Runtime diagnostics

Launching with `--log` (optionally `--log=<path>`) appends structured JSON
lines to `atlas-runtime.log` in the Atlas app folder. Terrain events include
`map.profile.select`, `map.mesh.loaded`/`load_failed`,
`terrain.palette.load_start`/`loaded`/`load_failed` (with material, image,
mapped-vertex and downscaled-image counts, plus per-material texture slots,
effective parameters, texture colour/alpha statistics and any repairs), `map.tiles.index_loaded` and
view changes, `map.tile.load_failed`, and `map.paint_top_down` decisions
(`textured`, or which fallback kept the 2D map). Logging is off by default; `--log` also enables **Settings → Debug →
Runtime Log**, so later launches without the flag keep logging until it is
switched off there. While off, no log is written and the diagnostic fields
are not built.
