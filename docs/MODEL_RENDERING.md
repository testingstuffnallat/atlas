# Static world models

Precursor bases and Degasi bases have separate controls under **Map Options → Object Renders**, each with a model-texture switch. Import **Precursor and Degasi Base Models** in Import Data first. Filled views use teal for Precursor facilities and amber for Degasi bases, at the same opacity as Aurora, without outlines. These controls are shared by 2D/3D; PNG exports snapshot their own selections. Both categories start disabled.

## Where the geometry comes from

`tools/extract_structure_models.py` selects placed architectural prefab families from the imported world metadata and resolves their Addressables dependencies in the selected installation. It reads the original Build18 object trees to recover full parent translation, quaternion rotation and scale. The serialized instance transform replaces the prefab root transform; child transforms remain intact. Static renderer mesh references, UV/material slots and source-qualified texture pointers determine the appearance.

The importer identifies facility families from authored paths (Gun, LostRiverBase, LavaCastleBase, Prison, named caches, and the three Degasi locations). Precursor hallway/forcefield prefabs are reused between sites, so their world instances are assigned to the nearest facility anchor recovered from authored roots; their filename alone does not determine their location. Geometry chunks retain their own source-instance positions for layer filtering. Nested `PrefabPlaceholder` components are expanded through the selected game’s `prefabs.db`, composing parent and child transforms. Controller-only prefabs without static renderer meshes are reported in the generated index. Missing nested hulls are therefore not replaced with invented geometry. No location is sourced from a website. The footprint is derived from the alpha coverage of the depth-tested 0.5 m projection of the source triangles. Internal footprint holes are omitted, matching Aurora's silhouette convention.

Large facilities contain millions of source triangles. Geometry is split into bounded chunks; triangle positions and UVs are retained. UVs use bounded binary sidecars, preserving the authored triangle order rather than passing through terrain-face cleanup. A shared depth buffer produces one 0.5 m/pixel top projection per facility, so a later room chunk cannot paint an interior floor over a higher roof. 2D fills/images and PNG exports draw that projection once per facility. The 3D viewer asynchronously decodes visible room chunks, prioritises those nearest the camera, and draws them against terrain depth. Texture images are shared within a model's material batches. Geometry/templates and shared-bundle exports can be reused on reimport.

Only base-colour materials and static poses are previewed. Doors, animated pillars, dynamic construction, forcefield effects, normal/emissive shaders and scripted activation states do not reproduce the game's rendering or behaviour. Surface projections show the highest visible roof; use the 3D camera to inspect architecture.

## Other model types: assessment

This assessment is based on the selected game's prefab paths, world placement data, and the renderer/mesh/material mechanisms already used by Atlas. Wrecks, lifepods and static props are supported; the remaining candidates describe possible future extensions.

| Type | Feasibility | Work still needed |
| --- | --- | --- |
| Wrecks, wrecked lifepods and static debris props | Implemented as the optional `object-models` dataset | Uses authored nested prefabs and fixed world placements; scripted door states are not simulated. |
| Blueprint fragments | Implemented as the optional `fragment-models` dataset | Every prefab variant of each fragment TechType from planning scan routes (catalog Fragment kind without planning), grouped by tech in `fragment-models/index.json` with omitted variants reported. |
| Rocks, outcrops, deposits and loose items | Strong candidates for static previews | Match actual prefab variants and quantity/state. A possible spawn slot is not evidence that an object exists there. |
| Saved vehicles | Static models are feasible | Compose modules/attachments and save transforms. Authored vehicle positions are not a substitute for the loaded save. |
| Player-built bases | Feasible as modular assemblies | Match saved construction pieces, orientation, build completion and attached objects; avoid showing unbuilt geometry. |
| Flora and coral | Static geometry/material previews are feasible for many prefabs | Alpha cutouts, double-sided leaves, billboards, wind and growth shaders require additional handling. |
| Fauna | Static/rest-pose previews are possible for some meshes | Bone transforms, skin weights, animations and procedural motion need support for faithful live-looking models. Spawn rules remain separate from rendering. |
| Warpers | A creature preview is distinct from a spawner model | Never place a Warper at every WarperSpawner marker. Use verified live/save instances or explicitly labelled possible spawns. |
| Brine, forcefields, fire, particles and other effects | Geometry alone is insufficient | These depend on custom shaders, volumes or particle simulation; plain albedo previews cannot reproduce them. |

Rendering the entire object catalogue would also need shared meshes/textures across instances, instanced draws, spatial streaming and model LOD. Simply drawing every possible slot as a full model would misrepresent random spawns and consume substantial memory.

## Validation snapshot

The supplied installation produced 10 facility groups and 122 geometry chunks: the platform, containment facility, thermal plant, research facility, three named alien caches, and the three Degasi locations. The generated index records 41 omitted prefabs with no usable static renderer mesh. These counts describe this installation, rather than a guaranteed count for every game version. The model dataset is approximately 2.0 GiB; first imports also need temporary/shared-bundle cache space.

## Materials and opacity

`model_materials.py` extracts Unity material mode, alpha cutoff, source/destination blend factors and depth-write state. Opaque textures may store smoothness/specularity in alpha; that channel must not discard their geometry. Masked materials use their cutoff. Transparent materials draw after opaque geometry, back-to-front, using the source blend factors and authored depth-write setting. This applies to base-planner and map models. CPU top projections composite transparent surfaces after every opaque chunk has established the shared depth buffer. Glass is a tint/blending approximation (two-sided, albedo texture not sampled, preview opacity capped); refraction, animated custom shaders, lighting emission and particles are not reproduced.

Old datasets have no opacity metadata. Their geometry defaults to opaque; replace the model import to refresh transparent material policies and the cached top projections. Source template caches automatically invalidate when material extraction changes.

## Wrecks, lifepods and static props

The independent `object-models` import uses the same bounded mesh/UV format and source-qualified textures. Wreck and lifepod roots resolve nested prefab references, including hulls whose class IDs are absent from the placed-object catalogue. Static props select fixed debris, equipment and landmark prefabs from environment/doodad paths, excluding Aurora internals and technical/effect objects. Fauna/flora and random slot contents are not synthesized. Source instances are grouped into 96 m cells for streaming, with 0.25 m top projections. The map and export controls use both `base-models` and `object-models` without requiring either dataset to exist first.


## Visible facility geometry (material format 3)

Base imports distinguish visible surfaces from Unity technical passes. `Unlit/DepthOnly`, shadow-caster-only material batches and `WBOIT-FakeVolumetricLight` volumes are excluded rather than drawn as white solid walls/cones. Material names, shader names and hidden status are retained. The renderer also recognizes these technical material names in older sidecars; old baked 2D projections still require replacement of the model import.

AssetStudio's built-in JSON omits `GameObject.m_IsActive` and `Renderer.m_Enabled`. `SchemaProbe --model-render-state` uses AssetStudio's version-aware readers to reach the corresponding serialized flags without executing game assemblies. GameObject's reader stops after its name; the following tag and active byte are read. A MeshFilter reader reaches the common Component header plus one 12-byte Unity 5+ PPtr; stepping back that pointer exposes Renderer’s enabled byte. Disabled renderers and inactive child branches are excluded from static model assembly. Prefab root activation is replaced by the placed instance, as is its transform. Per-bundle render-state sidecars are reused independently of texture/mesh exports.

LOD paths are grouped by their hierarchy names with the LOD suffix removed. The lowest available active level is selected; an LOD3-only exterior is retained instead of discarding all levels greater than zero. Null material slots are not invented as white visible surfaces. Source templates invalidate when these extraction rules change.

Containment architecture includes authored `Precursor_Prison_*` and aquarium-pipe prefabs that live directly under Doodads/Precursor, not only the Prison subdirectory. This recovers the aquarium floor, antechamber, moonpool and exterior pieces. Thermal, research and containment model chunks use their named facility's main cave layer, while explicit slice/small-cave modes still use spatial interval checks. This avoids losing a large room solely because its pivot lies across a terrain-cell boundary.

Replace **Precursor and Degasi Base Models** in Import Data after upgrading. Terrain, recipes and other imported sections need no replacement. The model index records material format 3; Atlas shows an Out of Date hint for older base indexes.


## Interactive camera performance

Base and prop chunks share content-addressed GPU texture handles owned by the map renderer, rather than allocating the same image for each chunk. Destroying a child surface releases only its own geometry/UV buffers; the owner deletes shared textures after all children are destroyed. The background decoder receives a snapshot of uploaded texture names and skips redundant PNG decoding for those names. Names in these datasets are hashes of image bytes, so identical filenames identify identical image contents.

UV transforms, flipped texture coordinates, upload-ready UV bytes, batch centres and batch bounds are prepared in the existing background decoder. The draw loop uses cached uniform locations and rejects material batches outside the camera frustum. Camera input defers large model uploads until dragging/movement/scrolling stops. Existing models continue rendering; queued model data is retained. This trades a short delay in newly revealed model detail for avoiding synchronous upload stalls during navigation.

Terrain LOD keeps a surrounding ring of recent chunks, with requested chunks prioritized inside the existing 192 MiB budget. Only retained chunks count against that budget. New LOD uploads are deferred during 3D camera input while the overview and existing fine chunks remain visible; fixed-resolution streaming retains its explicit full-detail behaviour. These changes need no data reimport.
