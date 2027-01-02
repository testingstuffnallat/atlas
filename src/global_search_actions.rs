//! Hand-registered Atlas actions for global search: every toggle,
//! button and slider that can be flipped or run from the overlay,
//! through the existing state fields and their side effects.
//! Destructive actions (delete, remove, reset, clear wanted,
//! replace plan) are excluded. Missing imports and unavailable
//! features are absent, never shown disabled.

use crate::app::{AppScreen, DistributionApp};
use crate::global_search::{Entry, Section, Target};
use eframe::egui;

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum ActionTarget {
    Toggle(ToggleId),
    Slider(SliderId),
    Button(ButtonId),
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum ToggleId {
    // Map options and overlays.
    BiomeMap,
    DepthMap,
    ColourDepth,
    MeshDepthUse,
    TerrainTextures,
    TerrainLod,
    GroupDenseObjects,
    ShowCompass,
    ShowScaleBar,
    FloatingIsland,
    CurrentLayerOnly,
    ShowFindInSave,
    ShowLegends,
    BiomeHighlights,
    BiomeBorders,
    WorldEdge,
    RadiationRadius,
    ExplosionRadius,
    SeaTreaderPath,
    SeaTreaderGrazing,
    LifepodStartArea,
    VehicleBayExclusion,
    BrinePoolsOverlay,
    PrecursorArchesOverlay,
    AuroraShape,
    AuroraExploded,
    // Map grids.
    Grid,
    BatchGrid,
    CoordinateGrid,
    ScannerTerrainGrid,
    ImportTileGrid,
    CaveBatchGrid,
    HeightSliceGrid,
    ScannerCoverageGrid,
    SpawnDensityGrid,
    WorldEdgeGrid,
    // Object renders.
    PrecursorBases,
    PrecursorBaseTextures,
    DegasiBases,
    DegasiBaseTextures,
    AuroraModelTextures,
    RenderWrecks,
    RenderLifepods,
    RenderProps,
    ObjectModelTextures,
    // Map objects and save data.
    ShowMarkers,
    ShowPlacedObjects,
    ShowSpawnSlots,
    AllSpawnSlots,
    ObjectFilter(String),
    ScannerCoverage,
    TemperatureOverlay,
    SavePlayer,
    SeparateLayers,
    SavedSlots,
    SaveObjectIcons,
    SaveRadiation,
    SaveFloorPlans,
    SaveShowInterior,
    SaveFreestandingPieces,
    SaveStorage,
    SaveLifepod,
    SaveVehicles,
    SavePdaSignals,
    SaveHiddenSignals,
    // 3D Map.
    Map3dFirstPerson,
    CaveOpening,
    HeightCut,
    // Crafting.
    UseSaveInventory,
    PlayerStock,
    StorageStock,
    CraftingIcons,
    CraftingCategories,
    CraftingSelectedOnly,
    CraftingLegacy,
    CraftingOnlyUnused,
    // Encyclopedia.
    EncyclopediaUnused,
    EncyclopediaOnlyUnused,
    EncyclopediaFit,
    // Tools.
    CompletionRemainingOnly,
    WantedOnly,
    BlueprintsUnlockedFirst,
    BlueprintsUnused,
    BlueprintsOnlyUnused,
    FuelPerSlot,
    FuelUnused,
    FuelOnlyUnused,
    CommandsUnregistered,
    CommandsOnlyUnregistered,
    // Base Planning.
    PlannerInspect,
    PlannerGhost,
    PlannerIcons,
    PlannerFloorPlan,
    FloorplanInterior,
    PlannerTextures,
    PlannerTransparency,
    PlannerMaterialSteps,
    PlannerAutoSlot,
    PlannerOrderedRemoval,
    // Settings.
    WrapListEntries,
    HideGameSwitcher,
    TrimMapEdge,
    DisplayTechName,
    DisplayTechId,
    DisplayPrefabInfo,
    DisplayFilePaths,
    UnfinishedMap3d,
    UnfinishedObjectRenders,
    UnfinishedArches,
    UnfinishedBrinePools,
    UnfinishedBlueprintFragments,
    UnfinishedProgression,
    UnfinishedMeshDepth,
    UnfinishedMeshDepthGpu,
    UnfinishedObjectFilterList,
    TemperatureFeature,
    McpFeature,
    McpEnabled,
    McpAllowChanges,
    ResourceMonitor,
    SmallerExportSections,
    EncyclopediaCurvePreviews,
    ShowCounts,
    NearestNeighbourMap,
    PreferIds,
    TestAreaButton,
    ShowOnlyUnusedEnabled,
    RuntimeLog,
    ShowMapToolbar,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SliderId {
    MapMarkerSize,
    BiomeShading,
    ListEntrySize,
    TextSize,
    RadiationRadius,
    TemperatureHour,
    TemperatureOpacity,
    CaveHeight,
    Map3dSpeed,
    CaveOpeningWidth,
    HideAbove,
    EncyclopediaZoom,
    SiteRadius,
    FoodAge,
    GardenHours,
    StartingFood,
    StartingWater,
    FuelLoad,
    FuelHours,
    SolarDepth,
    SolarTime,
    LoadPlannerTarget,
    PlannerDepth,
    PlannerDaylight,
    PlannerLayer,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum ButtonId {
    OpenScreen(AppScreen),
    OpenTool(crate::companion::View),
    OpenSettingsSection(&'static str),
    FitMap,
    ExportMapPng,
    ClearObjectFilters,
    ClearMapSelection,
    PlaceScanner,
    CancelScannerPlacement,
    ResetView3d,
    TopView3d,
    FocusSelectedCave,
    RotatePlanner,
    ImportSection(String),
    LoadSave { name: String, folder: String },
    RefreshSave,
    SwitchGame(crate::game_profile::Game),
    StartWebMap,
    StopWebMap,
    OpenWebMap,
    CopyWebMapUrl,
    SetTheme(crate::ui_polish::ThemeName, bool),
    SetLayer(crate::MapLayer),
    SetSmallCave(usize),
    SetTerrainGrid(Option<String>),
    SetTerrainMesh(Option<String>),
    CraftingView(crate::crafting::ViewMode),
    BlueprintGroup(String),
    FuelGenerator(String),
    CompletionGroup(String),
    ExportProgressView(crate::debug::ExportPreviewDebug),
    MapRenderDebug(crate::debug::MapRenderDebug),
    ShowSetupScreen,
    OpenLogFolder,
    DepthMapSettings,
    CopyMcpConfiguration,
    CopyDebugSummary,
    GoToCoords([f32; 2]),
}

fn crumb(parts: &[&str]) -> String {
    parts
        .iter()
        .filter(|part| !part.is_empty())
        .copied()
        .collect::<Vec<_>>()
        .join(" -> ")
}

fn push_toggle(
    entries: &mut Vec<Entry>,
    app: &DistributionApp,
    id: ToggleId,
    label: &str,
    path: &[&str],
    legacy: bool,
) {
    let Some(on) = toggle_state(app, &id) else {
        return;
    };
    let title = if on {
        format!("Disable {label}")
    } else {
        format!("Enable {label}")
    };
    entries.push(Entry::new(
        title,
        crumb(path),
        Section::Actions,
        None,
        legacy,
        label,
        Target::Action(ActionTarget::Toggle(id)),
    ));
}

fn push_slider(
    entries: &mut Vec<Entry>,
    app: &DistributionApp,
    id: SliderId,
    label: &str,
    path: &[&str],
) {
    if slider_value(app, id).is_none() {
        return;
    }
    entries.push(Entry::new(
        format!("Set {label}"),
        crumb(path),
        Section::Actions,
        None,
        false,
        label,
        Target::Action(ActionTarget::Slider(id)),
    ));
}

fn push_button(entries: &mut Vec<Entry>, title: String, path: &[&str], extra: &str, id: ButtonId) {
    entries.push(Entry::new(
        title,
        crumb(path),
        Section::Actions,
        None,
        false,
        extra,
        Target::Action(ActionTarget::Button(id)),
    ));
}

pub(crate) fn toggle_state(app: &DistributionApp, id: &ToggleId) -> Option<bool> {
    use ToggleId::*;
    let atlas = app.atlas.as_ref();
    let map = |get: &dyn Fn(&crate::map_screen::Atlas) -> bool| atlas.map(get);
    Some(match id {
        BiomeMap => map(&|a| a.biome_map)?,
        DepthMap => map(&|a| a.depth_view)?,
        ColourDepth => map(&|a| a.colour_depth())?,
        MeshDepthUse => map(&|a| a.mesh_depth_use)?,
        TerrainTextures => map(&|a| a.terrain_colours)?,
        TerrainLod => map(&|a| a.terrain_lod)?,
        GroupDenseObjects => map(&|a| a.group_markers)?,
        ShowCompass => map(&|a| a.show_compass)?,
        ShowScaleBar => map(&|a| a.show_scale_bar)?,
        FloatingIsland => map(&|a| a.render_floating_island)?,
        CurrentLayerOnly => map(&|a| a.only_current_layer)?,
        ShowFindInSave => map(&|a| a.show_find_in_save)?,
        ShowLegends => map(&|a| a.show_legends)?,
        BiomeHighlights => map(&|a| a.biome_highlights)?,
        BiomeBorders => map(&|a| a.biome_borders)?,
        WorldEdge => map(&|a| a.crater_outline)?,
        RadiationRadius => map(&|a| a.overlays.radiation)?,
        ExplosionRadius => map(&|a| a.overlays.explosion)?,
        SeaTreaderPath => map(&|a| a.overlays.treaders)?,
        SeaTreaderGrazing => map(&|a| a.overlays.grazing)?,
        LifepodStartArea => map(&|a| a.start_area)?,
        VehicleBayExclusion => map(&|a| a.overlays.build_area)?,
        BrinePoolsOverlay => map(&|a| a.overlays.brine)?,
        PrecursorArchesOverlay => map(&|a| a.overlays.arches)?,
        AuroraShape => map(&|a| a.aurora_visible)?,
        AuroraExploded => map(&|a| a.aurora_exploded)?,
        Grid => map(&|a| a.grids.grid)?,
        BatchGrid => map(&|a| a.grids.batch)?,
        CoordinateGrid => map(&|a| a.grids.coordinate)?,
        ScannerTerrainGrid => map(&|a| a.grids.chunk)?,
        ImportTileGrid => map(&|a| a.grids.import_tile)?,
        CaveBatchGrid => map(&|a| a.grids.cave_batch)?,
        HeightSliceGrid => map(&|a| a.grids.height_slice)?,
        ScannerCoverageGrid => map(&|a| a.grids.scanner_coverage)?,
        SpawnDensityGrid => map(&|a| a.grids.spawn_density)?,
        WorldEdgeGrid => map(&|a| a.grids.world_edge)?,
        PrecursorBases => map(&|a| a.alien_bases)?,
        PrecursorBaseTextures => map(&|a| a.alien_base_textures)?,
        DegasiBases => map(&|a| a.degasi_bases)?,
        DegasiBaseTextures => map(&|a| a.degasi_base_textures)?,
        AuroraModelTextures => map(&|a| a.aurora_texture)?,
        RenderWrecks => map(&|a| a.render_wrecks)?,
        RenderLifepods => map(&|a| a.render_lifepods)?,
        RenderProps => map(&|a| a.render_props)?,
        ObjectModelTextures => map(&|a| a.object_textures)?,
        ShowMarkers => map(&|a| a.show_markers)?,
        ShowPlacedObjects => map(&|a| a.placed)?,
        ShowSpawnSlots => map(&|a| a.spawn)?,
        AllSpawnSlots => map(&|a| a.all_slots)?,
        ObjectFilter(key) => atlas?.filters.selected.contains(key),
        ScannerCoverage => map(&|a| a.planning.enabled)?,
        TemperatureOverlay => map(&|a| a.planning.temperature)?,
        SavePlayer => map(&|a| a.save_player)?,
        SeparateLayers => map(&|a| a.separate_layers)?,
        SavedSlots => map(&|a| a.save_slots)?,
        SaveObjectIcons => map(&|a| a.save_object_icons)?,
        SaveRadiation => map(&|a| a.save_radiation)?,
        SaveFloorPlans => map(&|a| a.save_floor_plans)?,
        SaveShowInterior => map(&|a| a.save_show_interior)?,
        SaveFreestandingPieces => map(&|a| a.save_freestanding)?,
        SaveStorage => map(&|a| a.save_storage)?,
        SaveLifepod => map(&|a| a.save_lifepod)?,
        SaveVehicles => map(&|a| a.save_vehicles)?,
        SavePdaSignals => map(&|a| a.save_pda_signals)?,
        SaveHiddenSignals => map(&|a| a.save_show_hidden_signals)?,
        Map3dFirstPerson => app.map3d.first_person(),
        CaveOpening => app.map3d.cave_cutaway,
        HeightCut => app.map3d.cutaway,
        UseSaveInventory => app.crafting.use_inventory,
        PlayerStock => app.crafting.player_stock,
        StorageStock => app.crafting.storage_stock,
        CraftingIcons => app.crafting.show_icons,
        CraftingCategories => app.crafting.categories,
        CraftingSelectedOnly => app.crafting.selected_only,
        CraftingLegacy => app.crafting.show_legacy,
        CraftingOnlyUnused => app.crafting.show_only_unused,
        EncyclopediaUnused => app.encyclopedia.show_unused,
        EncyclopediaOnlyUnused => app.encyclopedia.show_only_unused,
        EncyclopediaFit => app.encyclopedia.fit,
        CompletionRemainingOnly => app.companion.only_missing,
        WantedOnly => app.companion.wanted_only,
        BlueprintsUnlockedFirst => app.planning_tools.available_first,
        BlueprintsUnused => app.planning_tools.show_unused,
        BlueprintsOnlyUnused => app.planning_tools.show_only_unused,
        FuelPerSlot => app.planning_tools.fuel_per_slot,
        FuelUnused => app.planning_tools.fuel_show_unused,
        FuelOnlyUnused => app.planning_tools.fuel_show_only_unused,
        CommandsUnregistered => app.companion.show_unregistered_commands,
        CommandsOnlyUnregistered => app.companion.show_only_unregistered_commands,
        PlannerInspect => app.base_planner.inspect,
        PlannerGhost => app.base_planner.show_ghost,
        PlannerIcons => app.base_planner.show_icons,
        PlannerFloorPlan => app.base_planner.show_floor_plan,
        FloorplanInterior => app.base_planner.floorplan_show_interior(),
        PlannerTextures => app.base_planner.view.textures,
        PlannerTransparency => app.base_planner.view.transparency,
        PlannerMaterialSteps => app.base_planner.material_steps,
        PlannerAutoSlot => app.base_planner.auto_slot,
        PlannerOrderedRemoval => app.base_planner.ordered_removal,
        WrapListEntries => app.wrap_list_entries,
        HideGameSwitcher => app.hide_game_switcher,
        TrimMapEdge => app.trim_map_edge,
        DisplayTechName => app.display.tech_name,
        DisplayTechId => app.display.tech_id,
        DisplayPrefabInfo => app.display.prefab_info,
        DisplayFilePaths => app.display.file_paths,
        UnfinishedMap3d => app.unfinished.map_3d,
        UnfinishedObjectRenders => app.unfinished.object_renders,
        UnfinishedArches => app.unfinished.alien_arches,
        UnfinishedBrinePools => app.unfinished.brine_pools,
        UnfinishedBlueprintFragments => app.unfinished.blueprint_fragments,
        UnfinishedProgression => app.unfinished.progression,
        UnfinishedMeshDepth => app.unfinished.mesh_depth,
        UnfinishedMeshDepthGpu => app.unfinished.mesh_depth_gpu,
        UnfinishedObjectFilterList => app.unfinished.show_object_filter_list,
        TemperatureFeature => app.show_temperature,
        McpFeature => app.unfinished.mcp,
        McpEnabled => app.ai_control.enabled,
        McpAllowChanges => app.ai_control.allow_changes,
        ResourceMonitor => app.debug.resource_monitor,
        SmallerExportSections => app.debug.small_export_sections,
        EncyclopediaCurvePreviews => app.debug.encyclopedia_curve_previews,
        ShowCounts => app.debug.show_counts,
        NearestNeighbourMap => app.debug.nearest_neighbour_map,
        PreferIds => app.debug.prefer_ids,
        TestAreaButton => app.debug.test_area.show_button,
        ShowOnlyUnusedEnabled => app.debug.show_only_unused_enabled,
        RuntimeLog => app.debug.runtime_log,
        ShowMapToolbar => return None, // needs ctx; handled in entries/state_label
    })
}

fn flip_toggle(app: &mut DistributionApp, ctx: &egui::Context, id: &ToggleId) {
    use ToggleId::*;
    // Map toggles: flip the field, mark dirty, apply the same
    // coupled resets the Display panel applies.
    macro_rules! map_flip {
        ($field:expr) => {
            if let Some(atlas) = &mut app.atlas {
                $field(atlas);
                atlas.dirty = true;
            }
        };
    }
    match id {
        BiomeMap => map_flip!(|a: &mut crate::map_screen::Atlas| {
            let enabled = !a.biome_map;
            a.set_biome_map(enabled);
        }),
        DepthMap => map_flip!(|a: &mut crate::map_screen::Atlas| a.depth_view = !a.depth_view),
        ColourDepth => map_flip!(|a: &mut crate::map_screen::Atlas| {
            let enabled = !a.colour_depth();
            a.set_colour_depth(enabled);
        }),
        MeshDepthUse => {
            map_flip!(|a: &mut crate::map_screen::Atlas| a.mesh_depth_use = !a.mesh_depth_use)
        }
        TerrainTextures => {
            map_flip!(|a: &mut crate::map_screen::Atlas| a.terrain_colours = !a.terrain_colours)
        }
        TerrainLod => {
            map_flip!(|a: &mut crate::map_screen::Atlas| a.terrain_lod = !a.terrain_lod)
        }
        GroupDenseObjects => map_flip!(|a: &mut crate::map_screen::Atlas| {
            a.group_markers = !a.group_markers;
            a.marker_grid = 0.0;
        }),
        ShowCompass => {
            map_flip!(|a: &mut crate::map_screen::Atlas| a.show_compass = !a.show_compass)
        }
        ShowScaleBar => {
            map_flip!(|a: &mut crate::map_screen::Atlas| a.show_scale_bar = !a.show_scale_bar)
        }
        FloatingIsland => map_flip!(|a: &mut crate::map_screen::Atlas| {
            a.render_floating_island = !a.render_floating_island
        }),
        CurrentLayerOnly => map_flip!(|a: &mut crate::map_screen::Atlas| {
            a.only_current_layer = !a.only_current_layer;
            a.reset_map_selection();
        }),
        ShowFindInSave => map_flip!(|a: &mut crate::map_screen::Atlas| {
            a.show_find_in_save = !a.show_find_in_save
        }),
        ShowLegends => map_flip!(|a: &mut crate::map_screen::Atlas| {
            a.show_legends = !a.show_legends;
            if !a.show_legends {
                a.legend_panel = None;
            }
        }),
        BiomeHighlights => {
            if let Some(atlas) = &mut app.atlas {
                let enabled = !atlas.biome_highlights;
                atlas.set_biome_highlights(ctx, enabled);
                atlas.dirty = true;
            }
        }
        BiomeBorders => {
            map_flip!(|a: &mut crate::map_screen::Atlas| a.biome_borders = !a.biome_borders)
        }
        WorldEdge => {
            map_flip!(|a: &mut crate::map_screen::Atlas| a.crater_outline = !a.crater_outline)
        }
        RadiationRadius => {
            map_flip!(
                |a: &mut crate::map_screen::Atlas| a.overlays.radiation = !a.overlays.radiation
            )
        }
        ExplosionRadius => {
            map_flip!(
                |a: &mut crate::map_screen::Atlas| a.overlays.explosion = !a.overlays.explosion
            )
        }
        SeaTreaderPath => {
            map_flip!(|a: &mut crate::map_screen::Atlas| a.overlays.treaders = !a.overlays.treaders)
        }
        SeaTreaderGrazing => {
            map_flip!(|a: &mut crate::map_screen::Atlas| a.overlays.grazing = !a.overlays.grazing)
        }
        LifepodStartArea => {
            map_flip!(|a: &mut crate::map_screen::Atlas| a.start_area = !a.start_area)
        }
        VehicleBayExclusion => {
            map_flip!(
                |a: &mut crate::map_screen::Atlas| a.overlays.build_area = !a.overlays.build_area
            )
        }
        BrinePoolsOverlay => {
            map_flip!(|a: &mut crate::map_screen::Atlas| a.overlays.brine = !a.overlays.brine)
        }
        PrecursorArchesOverlay => {
            map_flip!(|a: &mut crate::map_screen::Atlas| a.overlays.arches = !a.overlays.arches)
        }
        AuroraShape => {
            map_flip!(|a: &mut crate::map_screen::Atlas| a.aurora_visible = !a.aurora_visible)
        }
        AuroraExploded => {
            map_flip!(|a: &mut crate::map_screen::Atlas| a.aurora_exploded = !a.aurora_exploded)
        }
        Grid => map_flip!(|a: &mut crate::map_screen::Atlas| a.grids.grid = !a.grids.grid),
        BatchGrid => map_flip!(|a: &mut crate::map_screen::Atlas| a.grids.batch = !a.grids.batch),
        CoordinateGrid => {
            map_flip!(|a: &mut crate::map_screen::Atlas| a.grids.coordinate = !a.grids.coordinate)
        }
        ScannerTerrainGrid => {
            map_flip!(|a: &mut crate::map_screen::Atlas| a.grids.chunk = !a.grids.chunk)
        }
        ImportTileGrid => {
            map_flip!(|a: &mut crate::map_screen::Atlas| a.grids.import_tile = !a.grids.import_tile)
        }
        CaveBatchGrid => {
            map_flip!(|a: &mut crate::map_screen::Atlas| a.grids.cave_batch = !a.grids.cave_batch)
        }
        HeightSliceGrid => {
            map_flip!(
                |a: &mut crate::map_screen::Atlas| a.grids.height_slice = !a.grids.height_slice
            )
        }
        ScannerCoverageGrid => map_flip!(|a: &mut crate::map_screen::Atlas| {
            a.grids.scanner_coverage = !a.grids.scanner_coverage
        }),
        SpawnDensityGrid => map_flip!(|a: &mut crate::map_screen::Atlas| {
            a.grids.spawn_density = !a.grids.spawn_density
        }),
        WorldEdgeGrid => {
            map_flip!(|a: &mut crate::map_screen::Atlas| a.grids.world_edge = !a.grids.world_edge)
        }
        PrecursorBases => {
            map_flip!(|a: &mut crate::map_screen::Atlas| a.alien_bases = !a.alien_bases)
        }
        PrecursorBaseTextures => map_flip!(|a: &mut crate::map_screen::Atlas| {
            a.alien_base_textures = !a.alien_base_textures
        }),
        DegasiBases => {
            map_flip!(|a: &mut crate::map_screen::Atlas| a.degasi_bases = !a.degasi_bases)
        }
        DegasiBaseTextures => map_flip!(|a: &mut crate::map_screen::Atlas| {
            a.degasi_base_textures = !a.degasi_base_textures
        }),
        AuroraModelTextures => {
            map_flip!(|a: &mut crate::map_screen::Atlas| a.aurora_texture = !a.aurora_texture)
        }
        RenderWrecks => {
            map_flip!(|a: &mut crate::map_screen::Atlas| a.render_wrecks = !a.render_wrecks)
        }
        RenderLifepods => {
            map_flip!(|a: &mut crate::map_screen::Atlas| a.render_lifepods = !a.render_lifepods)
        }
        RenderProps => {
            map_flip!(|a: &mut crate::map_screen::Atlas| a.render_props = !a.render_props)
        }
        ObjectModelTextures => {
            map_flip!(|a: &mut crate::map_screen::Atlas| a.object_textures = !a.object_textures)
        }
        ShowMarkers => {
            map_flip!(|a: &mut crate::map_screen::Atlas| a.show_markers = !a.show_markers)
        }
        ShowPlacedObjects => map_flip!(|a: &mut crate::map_screen::Atlas| a.placed = !a.placed),
        ShowSpawnSlots => map_flip!(|a: &mut crate::map_screen::Atlas| a.spawn = !a.spawn),
        AllSpawnSlots => {
            map_flip!(|a: &mut crate::map_screen::Atlas| a.all_slots = !a.all_slots)
        }
        ObjectFilter(key) => map_flip!(|a: &mut crate::map_screen::Atlas| {
            if !a.filters.selected.remove(key) {
                a.filters.selected.insert(key.clone());
            }
            a.inventory_layer = None;
        }),
        ScannerCoverage => {
            map_flip!(|a: &mut crate::map_screen::Atlas| a.planning.enabled = !a.planning.enabled)
        }
        TemperatureOverlay => map_flip!(|a: &mut crate::map_screen::Atlas| {
            a.planning.temperature = !a.planning.temperature
        }),
        SavePlayer => map_flip!(|a: &mut crate::map_screen::Atlas| a.save_player = !a.save_player),
        SeparateLayers => {
            map_flip!(|a: &mut crate::map_screen::Atlas| a.separate_layers = !a.separate_layers)
        }
        SavedSlots => map_flip!(|a: &mut crate::map_screen::Atlas| a.save_slots = !a.save_slots),
        SaveObjectIcons => {
            map_flip!(|a: &mut crate::map_screen::Atlas| a.save_object_icons = !a.save_object_icons)
        }
        SaveRadiation => {
            map_flip!(|a: &mut crate::map_screen::Atlas| a.save_radiation = !a.save_radiation)
        }
        SaveFloorPlans => {
            map_flip!(|a: &mut crate::map_screen::Atlas| a.save_floor_plans = !a.save_floor_plans)
        }
        SaveShowInterior => map_flip!(|a: &mut crate::map_screen::Atlas| {
            a.save_show_interior = !a.save_show_interior
        }),
        SaveFreestandingPieces => {
            map_flip!(|a: &mut crate::map_screen::Atlas| a.save_freestanding = !a.save_freestanding)
        }
        SaveStorage => {
            map_flip!(|a: &mut crate::map_screen::Atlas| a.save_storage = !a.save_storage)
        }
        SaveLifepod => {
            map_flip!(|a: &mut crate::map_screen::Atlas| a.save_lifepod = !a.save_lifepod)
        }
        SaveVehicles => {
            map_flip!(|a: &mut crate::map_screen::Atlas| a.save_vehicles = !a.save_vehicles)
        }
        SavePdaSignals => {
            map_flip!(|a: &mut crate::map_screen::Atlas| a.save_pda_signals = !a.save_pda_signals)
        }
        SaveHiddenSignals => map_flip!(|a: &mut crate::map_screen::Atlas| {
            a.save_show_hidden_signals = !a.save_show_hidden_signals
        }),
        Map3dFirstPerson => {
            let first_person = !app.map3d.first_person();
            app.map3d.set_first_person(first_person);
        }
        CaveOpening => app.map3d.cave_cutaway = !app.map3d.cave_cutaway,
        HeightCut => app.map3d.cutaway = !app.map3d.cutaway,
        UseSaveInventory => app.crafting.use_inventory = !app.crafting.use_inventory,
        PlayerStock => app.crafting.player_stock = !app.crafting.player_stock,
        StorageStock => app.crafting.storage_stock = !app.crafting.storage_stock,
        CraftingIcons => app.crafting.show_icons = !app.crafting.show_icons,
        CraftingCategories => app.crafting.categories = !app.crafting.categories,
        CraftingSelectedOnly => app.crafting.selected_only = !app.crafting.selected_only,
        CraftingLegacy => {
            app.crafting.show_legacy = !app.crafting.show_legacy;
            if !app.crafting.show_legacy {
                app.crafting.show_only_unused = false;
            }
        }
        CraftingOnlyUnused => {
            app.crafting.show_only_unused = !app.crafting.show_only_unused;
            if app.crafting.show_only_unused {
                app.crafting.show_legacy = true;
            }
        }
        EncyclopediaUnused => app.encyclopedia.show_unused = !app.encyclopedia.show_unused,
        EncyclopediaOnlyUnused => {
            app.encyclopedia.show_only_unused = !app.encyclopedia.show_only_unused
        }
        EncyclopediaFit => app.encyclopedia.fit = !app.encyclopedia.fit,
        CompletionRemainingOnly => app.companion.only_missing = !app.companion.only_missing,
        WantedOnly => app.companion.wanted_only = !app.companion.wanted_only,
        BlueprintsUnlockedFirst => {
            app.planning_tools.available_first = !app.planning_tools.available_first
        }
        BlueprintsUnused => app.planning_tools.show_unused = !app.planning_tools.show_unused,
        BlueprintsOnlyUnused => {
            app.planning_tools.show_only_unused = !app.planning_tools.show_only_unused
        }
        FuelPerSlot => app.planning_tools.fuel_per_slot = !app.planning_tools.fuel_per_slot,
        FuelUnused => app.planning_tools.fuel_show_unused = !app.planning_tools.fuel_show_unused,
        FuelOnlyUnused => {
            app.planning_tools.fuel_show_only_unused = !app.planning_tools.fuel_show_only_unused
        }
        CommandsUnregistered => {
            app.companion.show_unregistered_commands = !app.companion.show_unregistered_commands
        }
        CommandsOnlyUnregistered => {
            app.companion.show_only_unregistered_commands =
                !app.companion.show_only_unregistered_commands
        }
        PlannerInspect => app.base_planner.inspect = !app.base_planner.inspect,
        PlannerGhost => app.base_planner.show_ghost = !app.base_planner.show_ghost,
        PlannerIcons => app.base_planner.show_icons = !app.base_planner.show_icons,
        PlannerFloorPlan => {
            let value = !app.base_planner.show_floor_plan;
            app.base_planner.set_show_floor_plan(value);
        }
        FloorplanInterior => {
            let value = !app.base_planner.floorplan_show_interior();
            app.base_planner.set_floorplan_show_interior(value);
        }
        PlannerTextures => app.base_planner.view.textures = !app.base_planner.view.textures,
        PlannerTransparency => {
            app.base_planner.view.transparency = !app.base_planner.view.transparency
        }
        PlannerMaterialSteps => app.base_planner.material_steps = !app.base_planner.material_steps,
        PlannerAutoSlot => app.base_planner.auto_slot = !app.base_planner.auto_slot,
        PlannerOrderedRemoval => {
            let value = !app.base_planner.ordered_removal;
            app.base_planner.set_ordered_removal(value);
        }
        WrapListEntries => {
            app.wrap_list_entries = !app.wrap_list_entries;
            crate::ui_polish::set_list_entry_options(app.wrap_list_entries, app.list_entry_scale);
            app.save_preferences();
        }
        HideGameSwitcher => {
            app.hide_game_switcher = !app.hide_game_switcher;
            crate::game_profile::set_switcher_hidden(app.hide_game_switcher);
            app.save_preferences();
        }
        TrimMapEdge => {
            app.trim_map_edge = !app.trim_map_edge;
            if let Some(atlas) = &mut app.atlas {
                atlas.trim_map_edge = app.trim_map_edge;
                atlas.dirty = true;
            }
            app.save_preferences();
        }
        DisplayTechName => {
            app.display.tech_name = !app.display.tech_name;
            app.save_preferences();
        }
        DisplayTechId => {
            app.display.tech_id = !app.display.tech_id;
            app.save_preferences();
        }
        DisplayPrefabInfo => {
            app.display.prefab_info = !app.display.prefab_info;
            app.save_preferences();
        }
        DisplayFilePaths => {
            app.display.file_paths = !app.display.file_paths;
            app.save_preferences();
        }
        UnfinishedMap3d => {
            app.unfinished.map_3d = !app.unfinished.map_3d;
            app.save_preferences();
        }
        UnfinishedObjectRenders => {
            app.unfinished.object_renders = !app.unfinished.object_renders;
            if let Some(atlas) = &mut app.atlas {
                atlas.object_renders_enabled = app.unfinished.object_renders;
                atlas.dirty = true;
            }
            app.save_preferences();
        }
        UnfinishedArches => {
            app.unfinished.alien_arches = !app.unfinished.alien_arches;
            if let Some(atlas) = &mut app.atlas {
                atlas.alien_arches_enabled = app.unfinished.alien_arches;
                if !app.unfinished.alien_arches {
                    atlas.overlays.arches = false;
                }
                atlas.dirty = true;
            }
            app.save_preferences();
        }
        UnfinishedBrinePools => {
            app.unfinished.brine_pools = !app.unfinished.brine_pools;
            if let Some(atlas) = &mut app.atlas {
                atlas.brine_pools_enabled = app.unfinished.brine_pools;
                if !app.unfinished.brine_pools {
                    atlas.overlays.brine = false;
                }
                atlas.dirty = true;
            }
            app.save_preferences();
        }
        UnfinishedBlueprintFragments => {
            app.unfinished.blueprint_fragments = !app.unfinished.blueprint_fragments;
            app.save_preferences();
        }
        UnfinishedProgression => {
            app.unfinished.progression = !app.unfinished.progression;
            if !app.unfinished.progression && app.companion.view == crate::companion::View::Timeline
            {
                app.companion.view = crate::companion::View::Completion;
            }
            app.save_preferences();
        }
        UnfinishedMeshDepth => {
            app.unfinished.mesh_depth = !app.unfinished.mesh_depth;
            if !app.unfinished.mesh_depth
                && let Some(atlas) = &mut app.atlas
            {
                atlas.mesh_depth_enabled = false;
                atlas.mesh_depth_gpu_enabled = false;
                atlas.mesh_depth_gpu_status = crate::map_screen::MeshDepthGpuStatus::Idle;
                atlas.refresh_mesh_depth();
            }
            app.save_preferences();
        }
        UnfinishedMeshDepthGpu => {
            app.unfinished.mesh_depth_gpu = !app.unfinished.mesh_depth_gpu;
            if let Some(atlas) = &mut app.atlas {
                // Immediate in both directions, matching the
                // Settings checkbox; the per-frame sync keeps the
                // same value afterwards.
                atlas.mesh_depth_gpu_enabled = app.unfinished.mesh_depth_gpu;
                if !app.unfinished.mesh_depth_gpu {
                    atlas.mesh_depth_gpu_status = crate::map_screen::MeshDepthGpuStatus::Idle;
                }
                atlas.dirty = true;
            }
            app.save_preferences();
        }
        UnfinishedObjectFilterList => {
            app.unfinished.show_object_filter_list = !app.unfinished.show_object_filter_list;
            if let Some(atlas) = &mut app.atlas {
                atlas.show_object_filter_list = app.unfinished.show_object_filter_list;
            }
            app.save_preferences();
        }
        TemperatureFeature => {
            app.show_temperature = !app.show_temperature;
            if !app.show_temperature
                && let Some(atlas) = &mut app.atlas
            {
                atlas.planning.disable_temperature();
            }
            app.save_preferences();
        }
        McpFeature => {
            app.unfinished.mcp = !app.unfinished.mcp;
            if !app.unfinished.mcp {
                app.ai_control.enabled = false;
                app.ai_control.allow_changes = false;
                app.ai_control.save();
            }
            app.save_preferences();
        }
        McpEnabled => {
            app.ai_control.enabled = !app.ai_control.enabled;
            app.ai_control.save();
        }
        McpAllowChanges => {
            app.ai_control.allow_changes = !app.ai_control.allow_changes;
            app.ai_control.save();
        }
        ResourceMonitor => {
            app.debug.resource_monitor = !app.debug.resource_monitor;
            app.debug.save(&crate::setup::app_dir());
        }
        SmallerExportSections => {
            app.debug.small_export_sections = !app.debug.small_export_sections;
            app.debug.save(&crate::setup::app_dir());
        }
        EncyclopediaCurvePreviews => {
            app.debug.encyclopedia_curve_previews = !app.debug.encyclopedia_curve_previews;
            app.debug.save(&crate::setup::app_dir());
        }
        ShowCounts => {
            app.debug.show_counts = !app.debug.show_counts;
            app.debug.save(&crate::setup::app_dir());
        }
        NearestNeighbourMap => {
            app.debug.nearest_neighbour_map = !app.debug.nearest_neighbour_map;
            crate::maps::set_nearest_neighbour_map(app.debug.nearest_neighbour_map);
            app.debug.save(&crate::setup::app_dir());
        }
        PreferIds => {
            app.debug.prefer_ids = !app.debug.prefer_ids;
            app.debug.save(&crate::setup::app_dir());
            app.global_search.invalidate();
        }
        TestAreaButton => {
            app.debug.test_area.show_button = !app.debug.test_area.show_button;
            app.debug.save(&crate::setup::app_dir());
        }
        ShowOnlyUnusedEnabled => {
            app.debug.show_only_unused_enabled = !app.debug.show_only_unused_enabled;
            if !app.debug.show_only_unused_enabled {
                app.encyclopedia.clear_show_only_unused();
                app.crafting.clear_show_only_unused();
                app.planning_tools.clear_show_only_unused();
                app.companion.clear_show_only_unregistered();
            }
            app.debug.save(&crate::setup::app_dir());
        }
        RuntimeLog => {
            app.debug.runtime_log = !app.debug.runtime_log;
            let log_path = app.debug.log_path(&crate::setup::app_dir());
            let on = crate::runtime_log::set_enabled(app.debug.runtime_log, &log_path);
            app.debug_status = if app.debug.runtime_log && !on {
                format!("Could not open {}", log_path.display())
            } else if on {
                format!("Logging to {}", log_path.display())
            } else {
                "Runtime log off.".into()
            };
            app.debug.save(&crate::setup::app_dir());
        }
        ShowMapToolbar => {
            let value = !app.saves.show_map_toolbar_value(ctx);
            app.saves.set_show_map_toolbar(ctx, value);
        }
    }
}

/// Current value, range and display text for a slider, or `None`
/// when its screen/import is unavailable.
fn slider_value(app: &DistributionApp, id: SliderId) -> Option<(f64, f64, f64, String)> {
    use SliderId::*;
    let atlas = app.atlas.as_ref();
    Some(match id {
        MapMarkerSize => (
            app.marker_scale as f64,
            0.5,
            3.0,
            format!("{:.2}×", app.marker_scale),
        ),
        BiomeShading => (
            app.biome_shading as f64 * 100.0,
            0.0,
            100.0,
            format!("{:.0}%", app.biome_shading * 100.0),
        ),
        ListEntrySize => (
            app.list_entry_scale as f64,
            0.75,
            1.75,
            format!("{:.2}×", app.list_entry_scale),
        ),
        TextSize => (
            app.text_size as f64,
            14.0,
            26.0,
            format!("{:.0}", app.text_size),
        ),
        RadiationRadius => {
            let value = atlas?.overlays.radiation_radius;
            (value as f64, 0.0, 2000.0, format!("{value:.0} m"))
        }
        TemperatureHour => {
            let value = atlas?.planning.hour;
            (value as f64, 0.0, 24.0, format!("{value:.1}"))
        }
        TemperatureOpacity => {
            let value = atlas?.planning.opacity;
            (value as f64, 0.1, 0.9, format!("{:.0}%", value * 100.0))
        }
        CaveHeight => {
            let value = atlas?.cave_height;
            (value as f64, -2000.0, 200.0, format!("{value:.0} m"))
        }
        Map3dSpeed => (
            app.map3d.speed as f64,
            5.0,
            400.0,
            format!("{:.0} m/s", app.map3d.speed),
        ),
        CaveOpeningWidth => (
            app.map3d.cut_radius as f64,
            20.0,
            600.0,
            format!("{:.0} m", app.map3d.cut_radius),
        ),
        HideAbove => {
            let (low, high) = app.map3d.height_bounds();
            (
                app.map3d.cut_height as f64,
                low as f64,
                high as f64,
                format!("{:.0} m", app.map3d.cut_height),
            )
        }
        EncyclopediaZoom => (
            app.encyclopedia.zoom as f64,
            0.25,
            4.0,
            format!("{:.2}×", app.encyclopedia.zoom),
        ),
        SiteRadius => (
            app.companion.site_radius as f64,
            50.0,
            1000.0,
            format!("{:.0} m", app.companion.site_radius),
        ),
        FoodAge => (
            app.companion.age,
            0.0,
            120.0,
            format!("{:.0} min", app.companion.age),
        ),
        GardenHours => (
            app.companion.garden_hours,
            0.0,
            24.0,
            format!("{:.1} h", app.companion.garden_hours),
        ),
        StartingFood => (
            app.companion.starting_food,
            0.0,
            100.0,
            format!("{:.0}", app.companion.starting_food),
        ),
        StartingWater => (
            app.companion.starting_water,
            0.0,
            100.0,
            format!("{:.0}", app.companion.starting_water),
        ),
        FuelLoad => (
            app.planning_tools.load,
            0.0,
            1000.0,
            format!("{:.1}", app.planning_tools.load),
        ),
        FuelHours => (
            app.planning_tools.hours,
            0.0,
            100.0,
            format!("{:.1} h", app.planning_tools.hours),
        ),
        SolarDepth => (
            app.planning_tools.solar_depth as f64,
            -10.0,
            2000.0,
            format!("{:.0} m", app.planning_tools.solar_depth),
        ),
        SolarTime => (
            app.planning_tools.solar_time as f64,
            0.0,
            24.0,
            format!("{:.1}", app.planning_tools.solar_time),
        ),
        LoadPlannerTarget => (
            app.planning_tools.planner_target,
            0.0,
            1000.0,
            format!("{:.1}", app.planning_tools.planner_target),
        ),
        PlannerDepth => {
            let value = app.base_planner.plan_depth();
            (value as f64, 0.0, 2000.0, format!("{value:.0} m"))
        }
        PlannerDaylight => {
            let value = app.base_planner.plan_daylight();
            (value as f64, 0.0, 1.0, format!("{:.0}%", value * 100.0))
        }
        PlannerLayer => (
            app.base_planner.level as f64,
            -100.0,
            100.0,
            format!("{}", app.base_planner.level),
        ),
    })
}

fn set_slider_percent(app: &mut DistributionApp, ctx: &egui::Context, id: SliderId, percent: f32) {
    use SliderId::*;
    let Some((_, low, high, _)) = slider_value(app, id) else {
        return;
    };
    let value = low + (high - low) * (percent.clamp(0.0, 100.0) as f64 / 100.0);
    match id {
        MapMarkerSize => {
            app.marker_scale = value as f32;
            if let Some(atlas) = &mut app.atlas {
                atlas.marker_scale = app.marker_scale;
                atlas.dirty = true;
            }
            app.save_preferences();
        }
        BiomeShading => {
            app.biome_shading = crate::maps::sanitize_biome_shading((value / 100.0) as f32);
            crate::maps::set_biome_shading(app.biome_shading);
            app.save_preferences();
        }
        ListEntrySize => {
            app.list_entry_scale = value as f32;
            crate::ui_polish::set_list_entry_options(app.wrap_list_entries, app.list_entry_scale);
            app.save_preferences();
        }
        TextSize => {
            app.text_size = value.round() as f32;
            crate::app::apply_atlas_theme(ctx, app.text_size);
            app.save_preferences();
        }
        RadiationRadius => {
            if let Some(atlas) = &mut app.atlas {
                atlas.overlays.radiation_radius = value as f32;
                atlas.dirty = true;
            }
        }
        TemperatureHour => {
            if let Some(atlas) = &mut app.atlas {
                atlas.planning.hour = value as f32;
                atlas.dirty = true;
            }
        }
        TemperatureOpacity => {
            if let Some(atlas) = &mut app.atlas {
                atlas.planning.opacity = value as f32;
                atlas.dirty = true;
            }
        }
        CaveHeight => {
            if let Some(atlas) = &mut app.atlas {
                atlas.cave_height = value as f32;
                atlas.dirty = true;
            }
        }
        Map3dSpeed => app.map3d.speed = value as f32,
        CaveOpeningWidth => app.map3d.cut_radius = value as f32,
        HideAbove => app.map3d.cut_height = value as f32,
        EncyclopediaZoom => {
            app.encyclopedia.zoom = value as f32;
            app.encyclopedia.fit = false;
        }
        SiteRadius => app.companion.site_radius = value as f32,
        FoodAge => app.companion.age = value,
        GardenHours => app.companion.garden_hours = value,
        StartingFood => app.companion.starting_food = value,
        StartingWater => app.companion.starting_water = value,
        FuelLoad => app.planning_tools.load = value,
        FuelHours => app.planning_tools.hours = value,
        SolarDepth => app.planning_tools.solar_depth = value as f32,
        SolarTime => app.planning_tools.solar_time = value as f32,
        LoadPlannerTarget => app.planning_tools.planner_target = value,
        PlannerDepth => {
            let daylight = app.base_planner.plan_daylight();
            app.base_planner.open_at_site(value as f32, Some(daylight));
        }
        PlannerDaylight => {
            let depth = app.base_planner.plan_depth();
            app.base_planner.open_at_site(depth, Some(value as f32));
        }
        PlannerLayer => app.base_planner.level = value.round() as i32,
    }
}

/// Where a slider lives, for the jump when no percent is given.
fn slider_jump(app: &mut DistributionApp, id: SliderId) {
    use SliderId::*;
    match id {
        MapMarkerSize | BiomeShading | ListEntrySize | TextSize => {
            app.go_to_screen(AppScreen::Settings)
        }
        RadiationRadius | TemperatureHour | TemperatureOpacity | CaveHeight => {
            app.go_to_screen(AppScreen::Map);
            if let Some(atlas) = &mut app.atlas {
                atlas.left_panel.open = true;
            }
        }
        Map3dSpeed | CaveOpeningWidth | HideAbove => app.go_to_screen(AppScreen::Map3d),
        EncyclopediaZoom => app.go_to_screen(AppScreen::Encyclopedia),
        SiteRadius => {
            app.go_to_screen(AppScreen::PlanningTools);
            app.companion.show_tool(crate::companion::View::Sites, "");
        }
        FoodAge | StartingFood | StartingWater => {
            app.go_to_screen(AppScreen::PlanningTools);
            app.companion.show_tool(crate::companion::View::Food, "");
        }
        GardenHours => {
            app.go_to_screen(AppScreen::PlanningTools);
            app.companion.show_tool(crate::companion::View::Garden, "");
        }
        FuelLoad | FuelHours | SolarDepth | SolarTime | LoadPlannerTarget => {
            app.go_to_screen(AppScreen::PlanningTools);
            app.companion.show_tool(crate::companion::View::Fuel, "");
        }
        PlannerDepth | PlannerDaylight | PlannerLayer => app.go_to_screen(AppScreen::BasePlanning),
    }
}

pub(crate) fn action_entries(app: &mut DistributionApp, ctx: &egui::Context) -> Vec<Entry> {
    use ButtonId::*;
    use SliderId as S;
    use ToggleId as T;
    let mut entries = Vec::new();
    let caps = crate::game_profile::capabilities();
    let root = crate::storage::data_dir();
    let planning = crate::planning::load(&root, ctx);
    let atlas_present = app.atlas.is_some();
    let (
        grids,
        mesh,
        textures,
        hazards,
        routes,
        build,
        scanner,
        temperature_data,
        start_area,
        aurora_shape,
    ) = match &app.atlas {
        Some(atlas) => (
            atlas.grids_available,
            atlas.mesh_available,
            atlas.terrain_textures_available,
            atlas.overlays.hazards_available,
            atlas.overlays.routes_available,
            atlas.overlays.build_available,
            planning.scanner_available,
            planning.temperature_available,
            atlas.start_area_available,
            atlas.aurora_shape_available,
        ),
        None => (
            false, false, false, false, false, false, false, false, false, false,
        ),
    };

    // Tabs and tools.
    for (screen, label) in [
        (AppScreen::Map, "Map"),
        (AppScreen::Crafting, "Crafting"),
        (AppScreen::BasePlanning, "Base Planning"),
        (AppScreen::PlanningTools, "Tools"),
        (AppScreen::Encyclopedia, "Encyclopedia"),
        (AppScreen::Events, "Events"),
        (AppScreen::ImportData, "Import Data"),
        (AppScreen::Settings, "Settings"),
    ] {
        push_button(
            &mut entries,
            format!("Open {label}"),
            &[label],
            label,
            OpenScreen(screen),
        );
    }
    if app.unfinished.map_3d && caps.map_3d {
        push_button(
            &mut entries,
            "Open 3D Map".into(),
            &["3D Map"],
            "3D Map",
            OpenScreen(AppScreen::Map3d),
        );
    }
    if caps.save_files {
        push_button(
            &mut entries,
            "Open Saves".into(),
            &["Saves"],
            "Saves",
            OpenScreen(AppScreen::Saves),
        );
    }
    for view in [
        crate::companion::View::Food,
        crate::companion::View::Garden,
        crate::companion::View::Completion,
        crate::companion::View::Sites,
        crate::companion::View::Resources,
        crate::companion::View::SaveBases,
        crate::companion::View::Sharing,
        crate::companion::View::Blueprints,
        crate::companion::View::Fuel,
        crate::companion::View::Commands,
    ] {
        if view.available(caps) {
            push_button(
                &mut entries,
                format!("Open {}", view.title()),
                &["Tools", view.title()],
                view.title(),
                OpenTool(view),
            );
        }
    }
    if app.unfinished.progression {
        push_button(
            &mut entries,
            "Open Progression".into(),
            &["Tools", "Progression"],
            "Progression",
            OpenTool(crate::companion::View::Timeline),
        );
    }
    for section in [
        "Appearance",
        "Import Data Storage",
        "Object Information",
        "Keybinds",
        "Unfinished",
        "Debug",
        "About",
    ] {
        push_button(
            &mut entries,
            format!("Open {section}"),
            &["Settings", section],
            section,
            OpenSettingsSection(section),
        );
    }

    if atlas_present {
        let options = ["Map", "Map Settings", "Options"];
        push_toggle(
            &mut entries,
            app,
            T::ShowFindInSave,
            "Show Find in Save",
            &options,
            false,
        );
        push_toggle(
            &mut entries,
            app,
            T::ShowLegends,
            "Show Legends",
            &options,
            false,
        );
        push_toggle(
            &mut entries,
            app,
            T::GroupDenseObjects,
            "Group Dense Objects",
            &options,
            false,
        );
        push_toggle(
            &mut entries,
            app,
            T::ShowCompass,
            "Show Compass",
            &options,
            false,
        );
        push_toggle(
            &mut entries,
            app,
            T::ShowScaleBar,
            "Show Scale Bar",
            &options,
            false,
        );
        push_toggle(
            &mut entries,
            app,
            T::CurrentLayerOnly,
            "Current Layer Only",
            &options,
            false,
        );
        push_toggle(
            &mut entries,
            app,
            T::BiomeHighlights,
            "Biome Highlights",
            &options,
            false,
        );
        let render = ["Map", "Map Settings", "Render"];
        if grids {
            push_toggle(&mut entries, app, T::BiomeMap, "Biome Map", &render, false);
            push_toggle(&mut entries, app, T::DepthMap, "Depth Map", &render, false);
            push_toggle(
                &mut entries,
                app,
                T::ColourDepth,
                "Colour Depth",
                &render,
                false,
            );
        }
        if app.unfinished.mesh_depth && mesh {
            push_toggle(
                &mut entries,
                app,
                T::MeshDepthUse,
                "Mesh Depth",
                &render,
                false,
            );
        }
        if textures {
            push_toggle(
                &mut entries,
                app,
                T::TerrainTextures,
                "Terrain Textures",
                &render,
                false,
            );
        }
        if mesh {
            push_toggle(
                &mut entries,
                app,
                T::TerrainLod,
                "Terrain LOD",
                &render,
                false,
            );
        }
        if caps.floating_island {
            push_toggle(
                &mut entries,
                app,
                T::FloatingIsland,
                "Render Floating Island",
                &render,
                false,
            );
        }

        let overlays = ["Map", "Map Settings", "Overlays"];
        push_toggle(
            &mut entries,
            app,
            T::BiomeBorders,
            "Biome Borders",
            &overlays,
            false,
        );
        push_toggle(
            &mut entries,
            app,
            T::WorldEdge,
            caps.world_edge_label,
            &overlays,
            false,
        );
        if hazards {
            push_toggle(
                &mut entries,
                app,
                T::RadiationRadius,
                "Radiation Radius",
                &overlays,
                false,
            );
            push_slider(
                &mut entries,
                app,
                S::RadiationRadius,
                "Radiation Radius",
                &overlays,
            );
            push_toggle(
                &mut entries,
                app,
                T::ExplosionRadius,
                "Explosion Damage Radius",
                &overlays,
                false,
            );
        }
        if routes {
            push_toggle(
                &mut entries,
                app,
                T::SeaTreaderPath,
                "Sea Treader Path",
                &overlays,
                false,
            );
            push_toggle(
                &mut entries,
                app,
                T::SeaTreaderGrazing,
                "Sea Treader Grazing Zones",
                &overlays,
                false,
            );
        }
        if caps.lifepod_start && start_area {
            push_toggle(
                &mut entries,
                app,
                T::LifepodStartArea,
                "Lifepod Possible Start Area",
                &overlays,
                false,
            );
        }
        if build {
            push_toggle(
                &mut entries,
                app,
                T::VehicleBayExclusion,
                "Vehicle Bay Exclusion Zone",
                &overlays,
                false,
            );
        }
        if app.unfinished.brine_pools {
            push_toggle(
                &mut entries,
                app,
                T::BrinePoolsOverlay,
                "Brine Pools",
                &overlays,
                false,
            );
        }
        if app.unfinished.alien_arches {
            push_toggle(
                &mut entries,
                app,
                T::PrecursorArchesOverlay,
                "Precursor Arches and Links",
                &overlays,
                false,
            );
        }
        if caps.aurora && aurora_shape {
            push_toggle(
                &mut entries,
                app,
                T::AuroraShape,
                "Aurora Shape",
                &overlays,
                false,
            );
            push_toggle(
                &mut entries,
                app,
                T::AuroraExploded,
                "Aurora Before/After Explosion",
                &overlays,
                false,
            );
        }

        let grids_path = ["Map", "Map Settings", "Grids"];
        for (id, label) in [
            (T::Grid, "Grid"),
            (T::BatchGrid, "Batch Grid"),
            (T::CoordinateGrid, "Coordinate Grid"),
            (T::ScannerTerrainGrid, "Scanner Terrain Grid"),
            (T::ImportTileGrid, "Import Tile Grid"),
            (T::CaveBatchGrid, "Cave Batch Grid"),
            (T::HeightSliceGrid, "Height Slice Grid"),
            (T::ScannerCoverageGrid, "Scanner Coverage Grid"),
            (T::SpawnDensityGrid, "Spawn Slot Density Grid"),
            (T::WorldEdgeGrid, caps.world_edge_label),
        ] {
            push_toggle(&mut entries, app, id, label, &grids_path, false);
        }

        if app.unfinished.object_renders && caps.object_renders {
            let renders = ["Map", "Map Settings", "Object Renders"];
            push_toggle(
                &mut entries,
                app,
                T::PrecursorBases,
                "Precursor Bases",
                &renders,
                false,
            );
            if toggle_state(app, &T::PrecursorBases) == Some(true) {
                push_toggle(
                    &mut entries,
                    app,
                    T::PrecursorBaseTextures,
                    "Precursor Base Textures",
                    &renders,
                    false,
                );
            }
            push_toggle(
                &mut entries,
                app,
                T::DegasiBases,
                "Degasi Bases",
                &renders,
                false,
            );
            if toggle_state(app, &T::DegasiBases) == Some(true) {
                push_toggle(
                    &mut entries,
                    app,
                    T::DegasiBaseTextures,
                    "Degasi Base Textures",
                    &renders,
                    false,
                );
            }
            if caps.aurora {
                push_toggle(
                    &mut entries,
                    app,
                    T::AuroraModelTextures,
                    "Aurora Model Textures",
                    &renders,
                    false,
                );
            }
            push_toggle(
                &mut entries,
                app,
                T::RenderWrecks,
                "Wrecks",
                &renders,
                false,
            );
            push_toggle(
                &mut entries,
                app,
                T::RenderLifepods,
                "Lifepods",
                &renders,
                false,
            );
            push_toggle(&mut entries, app, T::RenderProps, "Props", &renders, false);
            push_toggle(
                &mut entries,
                app,
                T::ObjectModelTextures,
                "Object Model Textures",
                &renders,
                false,
            );
        }

        if scanner {
            let path = ["Map", "Map Settings", "Scanner Room Coverage"];
            push_toggle(
                &mut entries,
                app,
                T::ScannerCoverage,
                "Scanner Coverage",
                &path,
                false,
            );
            if app.atlas.as_ref().is_some_and(|a| a.planning.placing) {
                push_button(
                    &mut entries,
                    "Cancel Scanner Placement".into(),
                    &path,
                    "Scanner",
                    CancelScannerPlacement,
                );
            } else {
                push_button(
                    &mut entries,
                    "Place Scanner on Map".into(),
                    &path,
                    "Scanner",
                    PlaceScanner,
                );
            }
        }
        if app.show_temperature && temperature_data {
            let path = ["Map", "Map Settings", "Temperature"];
            push_toggle(
                &mut entries,
                app,
                T::TemperatureOverlay,
                "Temperature Overlay",
                &path,
                false,
            );
            push_slider(&mut entries, app, S::TemperatureHour, "Time of Day", &path);
            push_slider(&mut entries, app, S::TemperatureOpacity, "Opacity", &path);
        }

        push_toggle(
            &mut entries,
            app,
            T::ShowMarkers,
            "Markers",
            &["Map", "Markers"],
            false,
        );
        let objects = ["Map", "Objects"];
        push_toggle(
            &mut entries,
            app,
            T::ShowPlacedObjects,
            "Show Placed Objects",
            &objects,
            false,
        );
        push_toggle(
            &mut entries,
            app,
            T::ShowSpawnSlots,
            "Show Spawn Slots",
            &objects,
            false,
        );
        push_toggle(
            &mut entries,
            app,
            T::AllSpawnSlots,
            "All Spawn Slots",
            &objects,
            false,
        );
        push_button(
            &mut entries,
            "Clear Map Selection".into(),
            &objects,
            "Selection",
            ClearMapSelection,
        );
        let filters = ["Map", "Object Filters"];
        for (key, label) in crate::filters::TypeFilters::options() {
            push_toggle(
                &mut entries,
                app,
                T::ObjectFilter(key.to_owned()),
                label,
                &filters,
                false,
            );
        }
        push_button(
            &mut entries,
            "Clear Object Filters".into(),
            &filters,
            "Filters",
            ClearObjectFilters,
        );
        push_slider(
            &mut entries,
            app,
            S::CaveHeight,
            "Cave Y",
            &["Map", "Map Settings", "Height Slice"],
        );

        if caps.save_files {
            let save = ["Map", "Save Data"];
            for (id, label) in [
                (T::SavePlayer, "Player"),
                (T::SeparateLayers, "Separate Layers"),
                (T::SavedSlots, "Saved Slots"),
                (T::SaveObjectIcons, "Object Icons"),
                (T::SaveRadiation, "Current Radiation Radius"),
                (T::SaveFloorPlans, "Floor Plans"),
                (T::SaveShowInterior, "Show Interior"),
                (T::SaveFreestandingPieces, "Freestanding Pieces"),
                (T::SaveStorage, "Storage"),
                (T::SaveLifepod, "Lifepod"),
                (T::SaveVehicles, "Vehicles"),
                (T::SavePdaSignals, "PDA Signals"),
                (T::SaveHiddenSignals, "Show Hidden Signals"),
            ] {
                push_toggle(&mut entries, app, id, label, &save, false);
            }
        }

        // Map layers, imported names.
        if let Some(atlas) = &app.atlas {
            for layer in crate::MapLayer::BIOME {
                let name = atlas.meta.layer_name(layer);
                push_button(
                    &mut entries,
                    format!("Set Map Layer to {name}"),
                    &["Map", "Map Settings", "Biomes", &name],
                    &name,
                    SetLayer(layer),
                );
            }
            for (index, name) in atlas.meta.small_cave_names().iter().enumerate() {
                push_button(
                    &mut entries,
                    format!("Set Map Layer to {name}"),
                    &["Map", "Map Settings", "Small Caves", name],
                    name,
                    SetSmallCave(index),
                );
            }
            push_button(
                &mut entries,
                "Set Map Layer to Height Slice".into(),
                &["Map", "Map Settings", "Height Slice"],
                "Height Slice",
                SetSmallCave(atlas.meta.small_cave_names().len()),
            );
        }
        push_button(&mut entries, "Fit Map".into(), &["Map"], "Fit", FitMap);
        push_button(
            &mut entries,
            "Export Map PNG".into(),
            &["Map"],
            "Export PNG",
            ExportMapPng,
        );
    }

    // Terrain grid/mesh choices (ready choices only).
    if let Some((grid_choices, mesh_choices)) = &app.map_choices {
        for choice in grid_choices {
            let label = crate::app::terrain_grids_label(choice);
            push_button(
                &mut entries,
                format!("Set Terrain Grid to {label}"),
                &["Map", "Terrain Grid", &label],
                &label,
                SetTerrainGrid(Some(choice.clone())),
            );
        }
        for choice in mesh_choices {
            let label = crate::app::terrain_mesh_label(choice);
            push_button(
                &mut entries,
                format!("Set Terrain Mesh to {label}"),
                &["Map", "Terrain Mesh", &label],
                &label,
                SetTerrainMesh(Some(choice.clone())),
            );
        }
    }

    if app.unfinished.map_3d && caps.map_3d {
        let path = ["3D Map"];
        push_toggle(
            &mut entries,
            app,
            T::Map3dFirstPerson,
            "First Person",
            &path,
            false,
        );
        if app.map3d.first_person() {
            push_slider(&mut entries, app, S::Map3dSpeed, "Speed", &path);
        }
        if grids {
            push_toggle(
                &mut entries,
                app,
                T::CaveOpening,
                "Cave Opening",
                &path,
                false,
            );
            if app.map3d.cave_cutaway {
                push_slider(&mut entries, app, S::CaveOpeningWidth, "Width", &path);
            }
        }
        push_toggle(&mut entries, app, T::HeightCut, "Height Cut", &path, false);
        if app.map3d.cutaway {
            push_slider(&mut entries, app, S::HideAbove, "Hide Above", &path);
        }
        push_button(
            &mut entries,
            "Reset View".into(),
            &path,
            "View",
            ResetView3d,
        );
        push_button(&mut entries, "Top View".into(), &path, "View", TopView3d);
        if grids {
            push_button(
                &mut entries,
                "Focus Selected Cave".into(),
                &path,
                "Cave",
                FocusSelectedCave,
            );
        }
    }

    // Crafting.
    {
        let path = ["Crafting"];
        if caps.save_files {
            push_toggle(
                &mut entries,
                app,
                T::UseSaveInventory,
                "Use Save Inventory",
                &path,
                false,
            );
            if app.crafting.use_inventory {
                push_toggle(&mut entries, app, T::PlayerStock, "Player", &path, false);
                push_toggle(
                    &mut entries,
                    app,
                    T::StorageStock,
                    "Storage and Vehicles",
                    &path,
                    false,
                );
            }
        }
        push_toggle(
            &mut entries,
            app,
            T::CraftingIcons,
            "Show Icons",
            &path,
            false,
        );
        push_toggle(
            &mut entries,
            app,
            T::CraftingCategories,
            "By Category",
            &path,
            false,
        );
        push_toggle(
            &mut entries,
            app,
            T::CraftingSelectedOnly,
            "Show Selected Only",
            &path,
            false,
        );
        push_toggle(
            &mut entries,
            app,
            T::CraftingLegacy,
            "Show Legacy Recipes",
            &path,
            true,
        );
        if app.debug.show_only_unused_enabled {
            push_toggle(
                &mut entries,
                app,
                T::CraftingOnlyUnused,
                "Show Only Unused",
                &path,
                true,
            );
        }
        for (mode, label) in [
            (crate::crafting::ViewMode::Hierarchy, "Hierarchy"),
            (
                crate::crafting::ViewMode::MaterialsByStep,
                "Materials by Step",
            ),
            (crate::crafting::ViewMode::Both, "Both"),
        ] {
            push_button(
                &mut entries,
                format!("Set Crafting View to {label}"),
                &path,
                label,
                CraftingView(mode),
            );
        }
    }

    // Encyclopedia.
    {
        let path = ["Encyclopedia"];
        push_toggle(
            &mut entries,
            app,
            T::EncyclopediaUnused,
            "Show Unused Entries",
            &path,
            true,
        );
        if app.debug.show_only_unused_enabled {
            push_toggle(
                &mut entries,
                app,
                T::EncyclopediaOnlyUnused,
                "Show Only Unused",
                &path,
                true,
            );
        }
        push_toggle(&mut entries, app, T::EncyclopediaFit, "Fit", &path, false);
        push_slider(&mut entries, app, S::EncyclopediaZoom, "Zoom", &path);
    }

    // Tools.
    {
        push_toggle(
            &mut entries,
            app,
            T::CompletionRemainingOnly,
            "Show Remaining Only",
            &["Tools", "Completion"],
            false,
        );
        for group in ["PDA Entries", "Blueprints", "Events", "PDAs", "Data Boxes"] {
            push_button(
                &mut entries,
                format!("Set Completion Group to {group}"),
                &["Tools", "Completion", group],
                group,
                CompletionGroup(group.to_owned()),
            );
        }
        push_slider(
            &mut entries,
            app,
            S::SiteRadius,
            "Search Radius",
            &["Tools", "Base Locations"],
        );
        push_toggle(
            &mut entries,
            app,
            T::WantedOnly,
            "Wanted Only",
            &["Tools", "Base Locations"],
            false,
        );
        push_slider(&mut entries, app, S::FoodAge, "Age", &["Tools", "Food"]);
        push_slider(
            &mut entries,
            app,
            S::StartingFood,
            "Starting Food",
            &["Tools", "Food"],
        );
        push_slider(
            &mut entries,
            app,
            S::StartingWater,
            "Starting Water",
            &["Tools", "Food"],
        );
        push_slider(
            &mut entries,
            app,
            S::GardenHours,
            "Hours",
            &["Tools", "Garden"],
        );
        if planning.blueprint_available {
            let path = ["Tools", "Blueprints"];
            for group in ["Unlock Type", "Construction", "Availability", "None"] {
                push_button(
                    &mut entries,
                    format!("Set Blueprint Group to {group}"),
                    &path,
                    group,
                    BlueprintGroup(group.to_owned()),
                );
            }
            push_toggle(
                &mut entries,
                app,
                T::BlueprintsUnlockedFirst,
                "Unlocked First",
                &path,
                false,
            );
            push_toggle(
                &mut entries,
                app,
                T::BlueprintsUnused,
                "Show Unused",
                &path,
                true,
            );
            if app.debug.show_only_unused_enabled {
                push_toggle(
                    &mut entries,
                    app,
                    T::BlueprintsOnlyUnused,
                    "Show Only Unused",
                    &path,
                    true,
                );
            }
        }
        if planning.fuel_power_available {
            let path = ["Tools", "Power Generation"];
            for (kind, label) in [
                ("bioreactor", "Bioreactor"),
                ("nuclear", "Nuclear Reactor"),
                ("thermal", "Thermal Plant"),
                ("solar", "Solar Panel"),
                ("planner", "Load Planner"),
            ] {
                push_button(
                    &mut entries,
                    format!("Set Generator to {label}"),
                    &path,
                    label,
                    FuelGenerator(kind.to_owned()),
                );
            }
            push_toggle(&mut entries, app, T::FuelPerSlot, "Per Slot", &path, false);
            push_toggle(&mut entries, app, T::FuelUnused, "Show Unused", &path, true);
            if app.debug.show_only_unused_enabled {
                push_toggle(
                    &mut entries,
                    app,
                    T::FuelOnlyUnused,
                    "Show Only Unused",
                    &path,
                    true,
                );
            }
            push_slider(&mut entries, app, S::FuelLoad, "Load", &path);
            push_slider(&mut entries, app, S::FuelHours, "Hours", &path);
            push_slider(&mut entries, app, S::SolarDepth, "Solar Depth", &path);
            push_slider(&mut entries, app, S::SolarTime, "Solar Time", &path);
            push_slider(
                &mut entries,
                app,
                S::LoadPlannerTarget,
                "Load Planner Target",
                &path,
            );
        }
        push_toggle(
            &mut entries,
            app,
            T::CommandsUnregistered,
            "Show Unregistered",
            &["Tools", "Commands"],
            true,
        );
        if app.debug.show_only_unused_enabled {
            push_toggle(
                &mut entries,
                app,
                T::CommandsOnlyUnregistered,
                "Show Only Unregistered",
                &["Tools", "Commands"],
                true,
            );
        }
    }

    // Base Planning.
    {
        let path = ["Base Planning"];
        push_toggle(
            &mut entries,
            app,
            T::PlannerInspect,
            "Inspect Mode",
            &path,
            false,
        );
        push_toggle(
            &mut entries,
            app,
            T::PlannerGhost,
            "Placement Preview",
            &path,
            false,
        );
        push_toggle(
            &mut entries,
            app,
            T::PlannerIcons,
            "Show Icons",
            &path,
            false,
        );
        push_toggle(
            &mut entries,
            app,
            T::PlannerFloorPlan,
            "Show Floor Plan",
            &path,
            false,
        );
        if app.base_planner.show_floor_plan {
            push_toggle(
                &mut entries,
                app,
                T::FloorplanInterior,
                "Show Interior",
                &["Base Planning", "Floor Plan"],
                false,
            );
        }
        push_toggle(
            &mut entries,
            app,
            T::PlannerTextures,
            "Base Textures",
            &path,
            false,
        );
        push_toggle(
            &mut entries,
            app,
            T::PlannerTransparency,
            "Transparency",
            &path,
            false,
        );
        push_toggle(
            &mut entries,
            app,
            T::PlannerMaterialSteps,
            "Material Steps",
            &path,
            false,
        );
        push_toggle(
            &mut entries,
            app,
            T::PlannerAutoSlot,
            "Automatic Slot",
            &path,
            false,
        );
        push_toggle(
            &mut entries,
            app,
            T::PlannerOrderedRemoval,
            "Ordered Removal",
            &path,
            false,
        );
        push_slider(&mut entries, app, S::PlannerLayer, "Layer", &path);
        push_slider(&mut entries, app, S::PlannerDepth, "Depth", &path);
        push_slider(&mut entries, app, S::PlannerDaylight, "Sunlight", &path);
        push_button(
            &mut entries,
            "Rotate".into(),
            &path,
            "Rotate",
            RotatePlanner,
        );
    }

    // Settings: Appearance.
    {
        let path = ["Settings", "Appearance"];
        for theme in crate::ui_polish::ThemeName::ALL {
            for dark in [true, false] {
                let label = format!("{} {}", theme.label(), if dark { "Dark" } else { "Light" });
                push_button(
                    &mut entries,
                    format!("Set Theme to {label}"),
                    &["Settings", "Appearance", "Theme", &label],
                    &label,
                    SetTheme(theme, dark),
                );
            }
        }
        push_toggle(
            &mut entries,
            app,
            T::WrapListEntries,
            "Wrap List Entry Text",
            &path,
            false,
        );
        push_toggle(
            &mut entries,
            app,
            T::HideGameSwitcher,
            "Hide Game Switcher",
            &path,
            false,
        );
        push_toggle(
            &mut entries,
            app,
            T::TrimMapEdge,
            "Trim Map Edge",
            &path,
            false,
        );
        push_slider(
            &mut entries,
            app,
            S::MapMarkerSize,
            "Map Marker Size",
            &path,
        );
        push_slider(&mut entries, app, S::BiomeShading, "Biome Shading", &path);
        push_slider(
            &mut entries,
            app,
            S::ListEntrySize,
            "List Entry Size",
            &path,
        );
        push_slider(&mut entries, app, S::TextSize, "Text Size", &path);
    }
    // Settings: Object Information.
    {
        let path = ["Settings", "Object Information"];
        push_toggle(
            &mut entries,
            app,
            T::DisplayTechName,
            "Show Internal Name",
            &path,
            false,
        );
        push_toggle(
            &mut entries,
            app,
            T::DisplayTechId,
            "Show Internal ID",
            &path,
            false,
        );
        push_toggle(
            &mut entries,
            app,
            T::DisplayPrefabInfo,
            "Show Prefab Information",
            &path,
            false,
        );
        push_toggle(
            &mut entries,
            app,
            T::DisplayFilePaths,
            "Show Object File Paths",
            &path,
            false,
        );
    }
    // Settings: Unfinished.
    {
        let path = ["Settings", "Unfinished"];
        if caps.map_3d {
            push_toggle(
                &mut entries,
                app,
                T::UnfinishedMap3d,
                "3D Map",
                &path,
                false,
            );
        }
        if caps.object_renders {
            push_toggle(
                &mut entries,
                app,
                T::UnfinishedObjectRenders,
                "Object Renders",
                &path,
                false,
            );
        }
        push_toggle(
            &mut entries,
            app,
            T::UnfinishedArches,
            "Precursor Arches",
            &path,
            false,
        );
        if crate::game_profile::active() == crate::game_profile::Game::Subnautica {
            push_toggle(
                &mut entries,
                app,
                T::UnfinishedBrinePools,
                "Brine Pools",
                &path,
                false,
            );
        }
        push_toggle(
            &mut entries,
            app,
            T::UnfinishedBlueprintFragments,
            "Blueprint Fragments",
            &path,
            false,
        );
        push_toggle(
            &mut entries,
            app,
            T::UnfinishedProgression,
            "Progression",
            &path,
            false,
        );
        push_toggle(
            &mut entries,
            app,
            T::UnfinishedMeshDepth,
            "Mesh Depth",
            &path,
            false,
        );
        if app.unfinished.mesh_depth {
            push_toggle(
                &mut entries,
                app,
                T::UnfinishedMeshDepthGpu,
                "Mesh Depth GPU",
                &path,
                false,
            );
        }
        push_toggle(
            &mut entries,
            app,
            T::UnfinishedObjectFilterList,
            "Show Object Filter List",
            &path,
            false,
        );
        push_toggle(
            &mut entries,
            app,
            T::TemperatureFeature,
            "Temperature",
            &path,
            false,
        );
    }
    // Settings: Debug.
    {
        let path = ["Settings", "Debug"];
        push_toggle(
            &mut entries,
            app,
            T::ResourceMonitor,
            "Resource Monitor",
            &path,
            false,
        );
        push_toggle(
            &mut entries,
            app,
            T::SmallerExportSections,
            "Smaller Export Sections",
            &path,
            false,
        );
        push_toggle(
            &mut entries,
            app,
            T::EncyclopediaCurvePreviews,
            "Encyclopedia Curve Previews",
            &path,
            false,
        );
        push_toggle(
            &mut entries,
            app,
            T::ShowCounts,
            "Show Counts",
            &path,
            false,
        );
        push_toggle(
            &mut entries,
            app,
            T::NearestNeighbourMap,
            "Nearest Neighbour Map",
            &path,
            false,
        );
        push_toggle(&mut entries, app, T::PreferIds, "Prefer IDs", &path, false);
        push_toggle(
            &mut entries,
            app,
            T::TestAreaButton,
            "Show Test Area Button",
            &path,
            false,
        );
        push_toggle(
            &mut entries,
            app,
            T::ShowOnlyUnusedEnabled,
            "Enable Show Only Unused",
            &path,
            true,
        );
        push_toggle(&mut entries, app, T::McpFeature, "MCP", &path, false);
        if app.unfinished.mcp {
            push_toggle(
                &mut entries,
                app,
                T::McpEnabled,
                "Enable Local MCP",
                &["Settings", "Debug", "MCP"],
                false,
            );
            if app.ai_control.enabled {
                push_toggle(
                    &mut entries,
                    app,
                    T::McpAllowChanges,
                    "Allow Changes",
                    &["Settings", "Debug", "MCP"],
                    false,
                );
            }
            push_button(
                &mut entries,
                "Copy MCP Configuration".into(),
                &["Settings", "Debug", "MCP"],
                "MCP",
                CopyMcpConfiguration,
            );
        }
        push_toggle(
            &mut entries,
            app,
            T::RuntimeLog,
            "Runtime Log",
            &path,
            false,
        );
        push_button(
            &mut entries,
            "Show Setup Screen".into(),
            &path,
            "Setup",
            ShowSetupScreen,
        );
        push_button(
            &mut entries,
            "Open Log Folder".into(),
            &path,
            "Log",
            OpenLogFolder,
        );
        push_button(
            &mut entries,
            "Depth Map Settings".into(),
            &path,
            "Depth",
            DepthMapSettings,
        );
        for mode in [
            crate::debug::ExportPreviewDebug::Off,
            crate::debug::ExportPreviewDebug::Minimal,
            crate::debug::ExportPreviewDebug::Full,
        ] {
            push_button(
                &mut entries,
                format!("Set Export Progress View to {}", mode.label()),
                &["Settings", "Debug", "Export Progress View", mode.label()],
                mode.label(),
                ExportProgressView(mode),
            );
        }
        for mode in [
            crate::debug::MapRenderDebug::Off,
            crate::debug::MapRenderDebug::Minimal,
            crate::debug::MapRenderDebug::Full,
        ] {
            push_button(
                &mut entries,
                format!("Set Map Render Debug to {}", mode.label()),
                &["Settings", "Debug", "Map Render Debug", mode.label()],
                mode.label(),
                MapRenderDebug(mode),
            );
        }
        push_button(
            &mut entries,
            "Copy Debug Summary".into(),
            &path,
            "Debug Summary",
            CopyDebugSummary,
        );
        // Web map lives in Debug; start needs a terrain grid.
        if app.web_map.is_none() {
            if app.selected_terrain_grids.is_some() {
                push_button(
                    &mut entries,
                    "Start Web Map".into(),
                    &["Settings", "Debug", "Web Map"],
                    "Web Map",
                    StartWebMap,
                );
            }
        } else {
            push_button(
                &mut entries,
                "Stop Web Map".into(),
                &["Settings", "Debug", "Web Map"],
                "Web Map",
                StopWebMap,
            );
            push_button(
                &mut entries,
                "Open Web Map".into(),
                &["Settings", "Debug", "Web Map"],
                "Web Map",
                OpenWebMap,
            );
            push_button(
                &mut entries,
                "Copy Web Map URL".into(),
                &["Settings", "Debug", "Web Map"],
                "Web Map",
                CopyWebMapUrl,
            );
        }
    }

    // Saves.
    if caps.save_files {
        let on = app.saves.show_map_toolbar_value(ctx);
        entries.push(Entry::new(
            if on {
                "Disable Show Map Toolbar".into()
            } else {
                "Enable Show Map Toolbar".into()
            },
            crumb(&["Saves", "Show Map Toolbar"]),
            Section::Actions,
            None,
            false,
            "Show Map Toolbar",
            Target::Action(ActionTarget::Toggle(T::ShowMapToolbar)),
        ));
        for (name, folder, loadable) in app.saves.search_slots() {
            if loadable {
                push_button(
                    &mut entries,
                    format!("Load Save {name}"),
                    &["Saves", &name],
                    &name,
                    LoadSave {
                        name: name.clone(),
                        folder,
                    },
                );
            }
        }
        if app.saves.snapshot_for_active().is_some() {
            push_button(
                &mut entries,
                "Refresh Save".into(),
                &["Saves"],
                "Refresh",
                RefreshSave,
            );
        }
    }

    // Import / Reimport per section of the current game.
    {
        let game = crate::game_profile::active();
        let statuses = crate::data_manager::section_statuses_cached(game, &root);
        for part in crate::data_manager::parts_for(game) {
            let imported = statuses.get(&part.key).is_some_and(|state| {
                state.status != crate::data_manager::SectionStatus::NotImported
            });
            let verb = if imported { "Reimport" } else { "Import" };
            push_button(
                &mut entries,
                format!("{verb} {}", part.label),
                &["Import Data", &part.group, &part.label],
                &part.label,
                ImportSection(part.key.clone()),
            );
        }
    }

    // Switch game (the other game only).
    for game in crate::game_profile::Game::ALL {
        if game != crate::game_profile::active() {
            push_button(
                &mut entries,
                format!("Switch to {}", game.label()),
                &["Game", game.label()],
                game.label(),
                SwitchGame(game),
            );
        }
    }

    entries
}

pub(crate) fn stay_open(entry: &Entry, parsed: &crate::global_search_query::ParsedQuery) -> bool {
    match &entry.target {
        Target::Action(ActionTarget::Toggle(_)) => true,
        Target::Action(ActionTarget::Slider(_)) => parsed.percent.is_some(),
        _ => false,
    }
}

pub(crate) fn state_label(
    app: &mut DistributionApp,
    ctx: &egui::Context,
    entry: &Entry,
) -> Option<String> {
    match &entry.target {
        Target::Action(ActionTarget::Toggle(ToggleId::ShowMapToolbar)) => {
            Some(if app.saves.show_map_toolbar_value(ctx) {
                "On".into()
            } else {
                "Off".into()
            })
        }
        Target::Action(ActionTarget::Toggle(id)) => {
            toggle_state(app, id).map(|on| if on { "On".into() } else { "Off".into() })
        }
        Target::Action(ActionTarget::Slider(id)) => {
            slider_value(app, *id).map(|(_, _, _, display)| display)
        }
        Target::Action(ActionTarget::Button(ButtonId::SetTheme(theme, dark))) => {
            (app.theme_name == *theme && app.theme_dark == *dark).then(|| "Current".into())
        }
        Target::Action(ActionTarget::Button(ButtonId::SetLayer(layer))) => app
            .atlas
            .as_ref()
            .is_some_and(|atlas| !atlas.small_caves && atlas.layer == *layer)
            .then(|| "Current".into()),
        Target::Action(ActionTarget::Button(ButtonId::SetSmallCave(index))) => app
            .atlas
            .as_ref()
            .is_some_and(|atlas| atlas.small_caves && atlas.cave_step == *index)
            .then(|| "Current".into()),
        Target::Action(ActionTarget::Button(ButtonId::SetTerrainGrid(choice))) => {
            (app.selected_terrain_grids == *choice).then(|| "Current".into())
        }
        Target::Action(ActionTarget::Button(ButtonId::SetTerrainMesh(choice))) => {
            (app.selected_terrain_mesh == *choice).then(|| "Current".into())
        }
        Target::Action(ActionTarget::Button(ButtonId::CraftingView(mode))) => {
            (app.crafting.view_mode == *mode).then(|| "Current".into())
        }
        Target::Action(ActionTarget::Button(ButtonId::BlueprintGroup(group))) => {
            (app.planning_tools.group == *group).then(|| "Current".into())
        }
        Target::Action(ActionTarget::Button(ButtonId::FuelGenerator(kind))) => {
            (app.planning_tools.fuel_kind == *kind).then(|| "Current".into())
        }
        Target::Action(ActionTarget::Button(ButtonId::CompletionGroup(group))) => {
            (app.companion.completion_group == *group).then(|| "Current".into())
        }
        Target::Action(ActionTarget::Button(ButtonId::ExportProgressView(mode))) => {
            (app.debug.export_view == *mode).then(|| "Current".into())
        }
        Target::Action(ActionTarget::Button(ButtonId::MapRenderDebug(mode))) => {
            (app.debug.map_render == *mode).then(|| "Current".into())
        }
        _ => None,
    }
}

pub(crate) fn activate(
    app: &mut DistributionApp,
    ctx: &egui::Context,
    entry: &Entry,
    parsed: &crate::global_search_query::ParsedQuery,
) {
    match &entry.target {
        Target::Action(ActionTarget::Toggle(id)) => flip_toggle(app, ctx, id),
        Target::Action(ActionTarget::Slider(id)) => match parsed.percent {
            Some(percent) => set_slider_percent(app, ctx, *id, percent),
            None => slider_jump(app, *id),
        },
        Target::Action(ActionTarget::Button(id)) => run_button(app, ctx, id),
        _ => crate::global_search::activate_content(app, ctx, entry, parsed.quantity),
    }
}

fn run_button(app: &mut DistributionApp, ctx: &egui::Context, id: &ButtonId) {
    use ButtonId::*;
    match id {
        OpenScreen(screen) => app.go_to_screen(*screen),
        OpenTool(view) => {
            app.go_to_screen(AppScreen::PlanningTools);
            app.companion.show_tool(*view, "");
        }
        OpenSettingsSection(_) => app.go_to_screen(AppScreen::Settings),
        FitMap => {
            if let Some(atlas) = &mut app.atlas {
                atlas.center = [0.0, 0.0];
                atlas.zoom = 1.0;
                atlas.dirty = true;
            }
            app.map3d.reset();
            app.go_to_screen(AppScreen::Map);
        }
        ExportMapPng => {
            if let Some(atlas) = &app.atlas {
                app.map3d.request_export(atlas);
            }
        }
        ClearObjectFilters => {
            if let Some(atlas) = &mut app.atlas {
                atlas.filters.selected.clear();
                atlas.inventory_layer = None;
                atlas.dirty = true;
            }
            app.go_to_screen(AppScreen::Map);
        }
        ClearMapSelection => {
            if let Some(atlas) = &mut app.atlas {
                atlas.selected.clear();
                atlas.dirty = true;
            }
            app.go_to_screen(AppScreen::Map);
        }
        PlaceScanner => {
            app.go_to_screen(AppScreen::Map);
            if let Some(atlas) = &mut app.atlas {
                atlas.left_panel.open = true;
                atlas.planning.placing = true;
            }
        }
        CancelScannerPlacement => {
            if let Some(atlas) = &mut app.atlas {
                atlas.planning.placing = false;
            }
        }
        ResetView3d => {
            app.go_to_screen(AppScreen::Map3d);
            app.map3d.reset();
        }
        TopView3d => {
            app.go_to_screen(AppScreen::Map3d);
            app.map3d.top_view();
        }
        FocusSelectedCave => {
            app.go_to_screen(AppScreen::Map3d);
            if let Some(atlas) = &app.atlas {
                app.map3d.focus_cave(atlas);
            }
        }
        RotatePlanner => {
            app.go_to_screen(AppScreen::BasePlanning);
            app.base_planner.rotate();
        }
        ImportSection(key) => {
            app.open_setup_screen(crate::setup::Setup::section_import(key.clone()));
        }
        LoadSave { folder, .. } => {
            app.saves.load_folder(ctx, folder);
            app.go_to_screen(AppScreen::Saves);
        }
        RefreshSave => app.saves.refresh(ctx),
        SwitchGame(game) => app.pending_game_switch = Some(*game),
        StartWebMap => {
            let web_root = match &app.selected_terrain_grids {
                Some(grids) => crate::map_artifacts::compose_view(
                    &crate::storage::data_dir(),
                    Some(grids),
                    None,
                ),
                None => Err("No Terrain Grid".into()),
            };
            match web_root.and_then(crate::web_map::Server::start) {
                Ok(server) => {
                    app.debug_status = format!("Web map running at {}", server.url());
                    app.web_map = Some(server);
                }
                Err(error) => {
                    app.debug_status = format!("Web map could not start: {error}");
                }
            }
        }
        StopWebMap => {
            app.web_map = None;
            app.debug_status = "Web map stopped.".into();
        }
        OpenWebMap => {
            if let Some(server) = &app.web_map {
                server.open_in_browser();
            }
        }
        CopyWebMapUrl => {
            if let Some(server) = &app.web_map {
                ctx.copy_text(server.url().to_owned());
                app.debug_status = "Web map URL copied.".into();
            }
        }
        SetTheme(theme, dark) => {
            app.theme_name = *theme;
            app.theme_dark = *dark;
            crate::app::apply_theme(ctx, app.text_size, app.theme_name, app.theme_dark);
            app.save_preferences();
        }
        SetLayer(layer) => {
            app.go_to_screen(AppScreen::Map);
            if let Some(atlas) = &mut app.atlas {
                atlas.set_biome_layer(*layer);
                atlas.reset_map_selection();
            }
        }
        SetSmallCave(index) => {
            app.go_to_screen(AppScreen::Map);
            if let Some(atlas) = &mut app.atlas {
                atlas.small_caves = true;
                atlas.cave_step = *index;
                atlas.layer = if *index >= atlas.meta.small_cave_names().len() {
                    crate::MapLayer::HeightSlice
                } else {
                    crate::MapLayer::SmallCaves
                };
                atlas.reset_map_selection();
            }
        }
        SetTerrainGrid(choice) => {
            let pair = (choice.clone(), app.selected_terrain_mesh.clone());
            app.select_terrain_pair(ctx, pair);
        }
        SetTerrainMesh(choice) => {
            let pair = (app.selected_terrain_grids.clone(), choice.clone());
            app.select_terrain_pair(ctx, pair);
        }
        CraftingView(mode) => {
            app.crafting.view_mode = *mode;
            app.go_to_screen(AppScreen::Crafting);
        }
        BlueprintGroup(group) => {
            app.planning_tools.group = group.clone();
            app.go_to_screen(AppScreen::PlanningTools);
            app.companion
                .show_tool(crate::companion::View::Blueprints, "");
        }
        FuelGenerator(kind) => {
            app.planning_tools.fuel_kind = kind.clone();
            app.go_to_screen(AppScreen::PlanningTools);
            app.companion.show_tool(crate::companion::View::Fuel, "");
        }
        CompletionGroup(group) => {
            app.companion.completion_group = group.clone();
            app.go_to_screen(AppScreen::PlanningTools);
            app.companion
                .show_tool(crate::companion::View::Completion, "");
        }
        ExportProgressView(mode) => {
            app.debug.export_view = *mode;
            app.debug.save(&crate::setup::app_dir());
        }
        MapRenderDebug(mode) => {
            app.debug.map_render = *mode;
            app.debug.save(&crate::setup::app_dir());
        }
        ShowSetupScreen => app.show_setup_from_debug(),
        OpenLogFolder => {
            let log_path = app.debug.log_path(&crate::setup::app_dir());
            if let Some(folder) = log_path.parent() {
                let _ = std::fs::create_dir_all(folder);
                crate::debug::open_folder(folder);
            }
        }
        DepthMapSettings => {
            app.go_to_screen(AppScreen::Settings);
            app.depth_window_open = true;
        }
        CopyMcpConfiguration => {
            if let Ok(exe) = std::env::current_exe() {
                ctx.copy_text(
                    serde_json::json!({"mcpServers":{"atlas":{"command":exe,"args":["--mcp"],"env":{"ATLAS_HOME":crate::setup::app_dir()}}}})
                        .to_string(),
                );
            }
        }
        CopyDebugSummary => {
            let log_path = app.debug.log_path(&crate::setup::app_dir());
            ctx.copy_text(format!(
                "Atlas {}\nGame: {}\nResource Monitor: {}\nSmaller Export Sections: {}\nEncyclopedia Curve Previews: {}\nEnable Show Only Unused: {}\nPrefer IDs: {}\nRuntime Log: {} ({})\nExport Progress View: {}\nMap Render Debug: {}\nApp folder: {}\nTerrain Grid: {}\nTerrain Mesh: {}",
                env!("CARGO_PKG_VERSION"),
                crate::game_profile::active().label(),
                app.debug.resource_monitor,
                app.debug.small_export_sections,
                app.debug.encyclopedia_curve_previews,
                app.debug.show_only_unused_enabled,
                app.debug.prefer_ids,
                app.debug.runtime_log,
                log_path.display(),
                app.debug.export_view.label(),
                app.debug.map_render.label(),
                crate::setup::app_dir().display(),
                app.selected_terrain_grids.as_deref().unwrap_or("None"),
                app.selected_terrain_mesh.as_deref().unwrap_or("None"),
            ));
        }
        GoToCoords(coords) => {
            app.go_to_screen(AppScreen::Map);
            if let Some(atlas) = &mut app.atlas {
                atlas.center = *coords;
                atlas.goto = *coords;
                atlas.goto_marker = Some(*coords);
                atlas.goto_text = [format!("{}", coords[0]), format!("{}", coords[1])];
                atlas.dirty = true;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(target: Target) -> Entry {
        Entry::new(
            "Enable Current Layer Only".into(),
            crumb(&["Map", "Map Settings", "Options", "Current Layer Only"]),
            Section::Actions,
            None,
            false,
            "Current Layer Only",
            target,
        )
    }

    #[test]
    fn breadcrumb_matches_map_options_path() {
        let entry = entry(Target::Action(ActionTarget::Toggle(
            ToggleId::CurrentLayerOnly,
        )));
        assert_eq!(
            entry.breadcrumb,
            "Map -> Map Settings -> Options -> Current Layer Only"
        );
    }

    #[test]
    fn render_category_contains_only_the_directed_items() {
        let source = include_str!("map_screen/interaction.rs");
        let render = source
            .split("collapsing_header(ui, \"Render\")")
            .nth(1)
            .unwrap()
            .split("collapsing_header(ui, \"Overlays\")")
            .next()
            .unwrap();
        let labels = [
            "Biome Map",
            "Depth Map",
            "Colour Depth",
            "Mesh Depth",
            "Terrain Textures",
            "Terrain LOD",
            "Render Floating Island",
        ];
        let mut last = 0;
        for label in labels {
            let at = render[last..].find(label).unwrap() + last;
            last = at + label.len();
        }
        for restored in [
            "Group Dense Objects",
            "Show Compass",
            "Show Scale Bar",
            "Current Layer Only",
        ] {
            assert!(!render.contains(restored), "{restored} belongs in Options");
        }
    }

    #[test]
    fn toggles_and_set_sliders_stay_open() {
        let plain = crate::global_search_query::ParsedQuery::default();
        let toggle = entry(Target::Action(ActionTarget::Toggle(
            ToggleId::CurrentLayerOnly,
        )));
        assert!(stay_open(&toggle, &plain));
        let slider = entry(Target::Action(ActionTarget::Slider(SliderId::BiomeShading)));
        assert!(!stay_open(&slider, &plain));
        let set = crate::global_search_query::ParsedQuery {
            percent: Some(50.0),
            ..Default::default()
        };
        assert!(stay_open(&slider, &set));
        let button = entry(Target::Action(ActionTarget::Button(ButtonId::FitMap)));
        assert!(!stay_open(&button, &plain));
    }
}
