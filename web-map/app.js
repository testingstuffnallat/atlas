"use strict";
// Atlas web map: 2D biome/depth map served locally by the desktop app
// from already-imported data. Terrain textures, object models, save
// data, themes, Small Caves, brine pools, temperature,
// alien arches and export are excluded; everything else mirrors the
// desktop Map panel, Object Filters, Objects grouping and inspector.
const $ = (id) => document.getElementById(id);
const canvas = $("map");
const ctx = canvas.getContext("2d");

const MARKER_STORAGE_KEY = "atlas-web-markers";
const SCANNER_STORAGE_KEY = "atlas-web-scanners";
const VISITED_STORAGE_KEY = "atlas-web-visited";
const VIEW_STORAGE_KEY = "atlas-web-view";
const MAX_MARKERS = 500;
const MAX_MARKER_NAME = 80;
const DEFAULT_MARKER_COLOUR = "#f8c55f";
const VISITED_COLOUR = "#8c9ba5";
const GOLD = "#e8c877";
const ACCENT = "#57b7d6";
// Outline widths in CSS pixels. The canvas transform scales these by
// devicePixelRatio. At fit-to-world zoom the exact staircase needs a
// heavier stroke to read as a continuous border instead of thin
// dashes; as the user zooms in it eases back so it does not cover
// the cells it outlines. This is the same zoom curve as desktop:
// fit width at zoom 1, close width from zoom 8.
const BIOME_BORDER_WIDTH_FIT = 3.6;
const BIOME_BORDER_WIDTH_CLOSE = 2.9;
const CRATER_OUTLINE_WIDTH_FIT = 2.0;
const CRATER_OUTLINE_WIDTH_CLOSE = 1.7;
function outlineWidth(fit, close) {
  if (!Number.isFinite(state.zoom) || state.zoom <= 1) return fit;
  const t = Math.min(1, Math.max(0, Math.log(state.zoom) / Math.log(8)));
  return fit + (close - fit) * t;
}

function validMarker(value) {
  if (!value || typeof value !== "object" || typeof value.name !== "string") return null;
  const name = value.name.trim().slice(0, MAX_MARKER_NAME);
  if (!name || !Number.isFinite(value.x) || !Number.isFinite(value.z) ||
      Math.abs(value.x) > 1e6 || Math.abs(value.z) > 1e6) return null;
  const colour = typeof value.colour === "string" &&
    /^#[0-9a-f]{6}$/i.test(value.colour) ? value.colour : DEFAULT_MARKER_COLOUR;
  const hasY = value.hasY === true && Number.isFinite(value.y) ||
    value.hasY === undefined && Number.isFinite(value.y) && value.y !== 0;
  return { name, x: value.x, z: value.z, y: hasY ? value.y : null, colour };
}
function loadMarkers() {
  try {
    const parsed = JSON.parse(localStorage.getItem(MARKER_STORAGE_KEY) || "[]");
    return Array.isArray(parsed)
      ? parsed.map(validMarker).filter(Boolean).slice(0, MAX_MARKERS) : [];
  } catch { return []; }
}
function saveMarkers(next) {
  const text = JSON.stringify(next);
  if (text.length > 256 * 1024) { setStatus("Too many markers to save"); return false; }
  try { localStorage.setItem(MARKER_STORAGE_KEY, text); }
  catch { setStatus("Could not save markers, storage is full or unavailable"); return false; }
  state.markers = next;
  return true;
}
function loadScanners() {
  try {
    const parsed = JSON.parse(localStorage.getItem(SCANNER_STORAGE_KEY) || "[]");
    if (!Array.isArray(parsed)) return [];
    return parsed.filter((scanner) => scanner &&
      [scanner.x, scanner.y, scanner.z].every(Number.isFinite))
      .slice(0, 512)
      .map((scanner) => ({
        x: scanner.x, y: scanner.y, z: scanner.z,
        range: Math.min(100, Math.max(0, Math.trunc(scanner.range) || 0)),
        speed: Math.min(100, Math.max(0, Math.trunc(scanner.speed) || 0)),
      }));
  } catch { return []; }
}
function saveScanners() {
  try { localStorage.setItem(SCANNER_STORAGE_KEY, JSON.stringify(state.scanners)); } catch {}
}
function loadVisited() {
  try {
    const parsed = JSON.parse(localStorage.getItem(VISITED_STORAGE_KEY) || "[]");
    return new Set(Array.isArray(parsed)
      ? parsed.filter((key) => typeof key === "string").slice(0, 200000) : []);
  } catch { return new Set(); }
}
function saveVisited() {
  try { localStorage.setItem(VISITED_STORAGE_KEY, JSON.stringify([...state.visited])); } catch {}
}

const state = {
  meta: null,
  objects: [],
  byEntity: new Map(),
  sites: [],
  siteLinkedObjects: new Set(),
  slots: [],
  layer: "surface",
  image: null,
  bordersByLayer: new Map(),
  bordersPending: new Map(),
  center: [0, 0],
  zoom: 1,
  scale: 0.2,
  visible: new Set(),
  filters: new Set(),
  categoryOpen: new Map(),
  biomeCategoryOpen: new Map(),
  searchSavedOpen: null,
  inspectEntity: null,
  pick: null,
  inspectHistory: { back: [], forward: [] },
  selectedBiome: null,
  selectedBiomePoint: null,
  hoverBiomeRegion: null,
  highlightImages: new Map(),
  markers: loadMarkers(),
  placingMarker: false,
  visited: loadVisited(),
  gotoMarker: null,
  overlays: null,
  lifepodImage: null,
  vehicleImage: null,
  auroraExploded: true,
  scanners: loadScanners(),
  placingScanner: false,
  scannerTarget: "",
  scannerTargets: [],
  preferIds: false,
  desktopColourDepth: null,
  depthLegend: null,
  entityProperties: new Map(),
  slotCountsByBiomeMask: new Map(),
  drawnCount: 0,
  visibleObjectCount: 0,
  visibleSlotCount: 0,
};

function setStatus(text) { $("status").textContent = text; }
let layerGeneration = 0;
let depthVersion = null;
let layerDepthVersion = null;
let readoutGeneration = 0;
let biomeGeneration = 0;

function layerIndex(id = state.layer) {
  return state.meta ? state.meta.layers.findIndex((layer) => layer.id === id) : -1;
}
function layerId(index) {
  return state.meta?.layers[index]?.id || "";
}
function inCurrentLayer(itemLayerIndex) {
  if (!$("opt-current-layer").checked) return true;
  const id = layerId(itemLayerIndex);
  return id === state.layer || (state.layer === "surface" && id === "land");
}
function exactLayer(itemLayerIndex) {
  return layerId(itemLayerIndex) === state.layer;
}
function entityName(entity) {
  const type = state.meta?.types[entity];
  if (!type) return `Entity ${entity}`;
  // Prefer IDs mirrors the desktop debug option: the server sends the
  // preferred (TechType/internal, numeric ID in brackets) label beside
  // the title, and the polled depth payload carries the toggle.
  if (state.preferIds) return type.preferred || type.internal || type.tech || type.display;
  return type.display || type.name || type.tech || type.id;
}
function preferredRowName(row) {
  if (!state.preferIds) return row.name;
  const labels = [...new Set(row.ids.map((id) => entityName(id)))];
  let name = labels.join(" / ");
  const variant = row.name.split(", Variant ")[1];
  if (variant && !name.includes(", Variant ")) name += `, Variant ${variant}`;
  return name || row.name;
}
function siteName(site) {
  if (!state.preferIds) return site.name;
  const linked = site.linkedObject !== undefined
    ? state.objects[site.linkedObject] : null;
  if (linked) return entityName(linked.entity);
  const prefab = (site.prefab || "").split("/").at(-1).replace(/\.prefab$/, "");
  return prefab || site.id || site.name;
}
function biomeLabel(name, index) {
  return state.preferIds && Number.isInteger(index) ? `${name} [${index}]` : name;
}
function applyPreferIds(payload) {
  if (!payload || typeof payload.prefer_ids !== "boolean") return;
  if (payload.prefer_ids === state.preferIds) return;
  state.preferIds = payload.prefer_ids;
  if (!state.meta) return;
  renderObjectList();
  renderBiome();
  renderObjectData();
  renderLegendAndColours();
  renderScannerTargets();
  const selected = state.scannerTargets.find((target) => target.tech === state.scannerTarget);
  if (selected) $("scanner-target").value = scannerTargetLabel(selected);
}
// Colour Depth and Biome Map are mutually exclusive here as on
// desktop. The page toggles are page-local, like Biome Map and
// Depth Map: enabling Colour Depth bakes the Colour Depth preset
// and disabling it, or enabling Biome Map, bakes the previous
// parameters again, without changing desktop state. When the
// desktop Colour Depth state itself changes, the page follows it.
function applyColourDepth(payload) {
  if (!payload || typeof payload.colour_depth !== "boolean") return false;
  if (payload.colour_depth === state.desktopColourDepth) return false;
  state.desktopColourDepth = payload.colour_depth;
  $("mode-colour-depth").checked = payload.colour_depth;
  if (payload.colour_depth) {
    $("mode-biome").checked = false;
    $("mode-depth").checked = true;
  }
  updateDepthLegend();
  return true;
}
// Colour Depth legend bar, mirroring desktop: the page receives
// the legend stops for the colour parameters it would bake and
// draws the same scale while Colour Depth and Depth Map are on.
function applyDepthLegend(payload) {
  if (!payload || !("depth_legend" in payload)) return;
  const legend = payload.depth_legend;
  const valid = legend && Number.isFinite(legend.min_y) &&
    Number.isFinite(legend.max_y) && legend.max_y > legend.min_y &&
    Array.isArray(legend.stops) && legend.stops.length > 1 &&
    legend.stops.every((stop) => Array.isArray(stop) &&
      Number.isFinite(stop[0]) && Array.isArray(stop[1]) &&
      stop[1].length === 3 && stop[1].every((v) => Number.isFinite(v)));
  state.depthLegend = valid ? legend : null;
  updateDepthLegend();
}
function depthLegendLabel(y) {
  return y > 0 ? `+${Math.round(y)} m` : `${Math.round(y)} m`;
}
function updateDepthLegend() {
  const box = $("depth-legend");
  const legend = state.depthLegend;
  if (!legend || !$("mode-depth").checked || !$("mode-colour-depth").checked) {
    box.hidden = true;
    return;
  }
  const span = legend.max_y - legend.min_y;
  const gradient = legend.stops.map(([y, rgb]) => {
    const percent = ((legend.max_y - y) / span * 100).toFixed(2);
    return `rgb(${rgb[0]}, ${rgb[1]}, ${rgb[2]}) ${percent}%`;
  }).join(", ");
  $("depth-legend-bar").style.background = `linear-gradient(to right, ${gradient})`;
  const labels = $("depth-legend-labels");
  labels.textContent = "";
  const addLabel = (y, percent, transform) => {
    const label = document.createElement("span");
    label.textContent = depthLegendLabel(y);
    label.style.left = `${percent}%`;
    label.style.transform = transform;
    labels.append(label);
  };
  addLabel(legend.max_y, 0, "none");
  addLabel(legend.min_y, 100, "translateX(-100%)");
  if (legend.min_y < 0 && legend.max_y > 0) {
    const zero = legend.max_y / span * 100;
    if (zero > 15 && zero < 85) addLabel(0, zero, "translateX(-50%)");
  }
  box.hidden = false;
}
function filterMatches(entity) {
  if (!state.filters.size) return true;
  const capabilities = state.meta.types[entity]?.capabilities || [];
  return capabilities.some((key) => state.filters.has(key));
}
function selectedPrefabs() {
  const prefabs = new Set();
  if (!$("opt-objects").checked) return prefabs;
  for (const entity of state.visible) {
    if (filterMatches(entity)) prefabs.add(state.meta.types[entity].prefab);
  }
  return prefabs;
}
function siteEnabled(site, prefabs = selectedPrefabs()) {
  return prefabs.has(site.prefab);
}
function siteVisitKey(site) {
  if (site.visitKey) return site.visitKey;
  return site.id?.startsWith("object:") ? site.id : `site:${site.id || site.name}`;
}
function visibleObjectIndices() {
  if (!$("opt-objects").checked) return [];
  const indices = [];
  for (const entity of state.visible) {
    if (!filterMatches(entity)) continue;
    for (const index of state.byEntity.get(entity) || []) {
      if (inCurrentLayer(state.objects[index].layer)) indices.push(index);
    }
  }
  return indices;
}
function slotCandidates(slot) {
  return state.meta.candidates[String(slot.biome)] || [];
}
function slotEligible(candidate, slot) {
  return slot.density > 0 && (slot.mask & (1 << candidate.slot)) !== 0;
}
// Desktop spawn probabilities: each compatible weight divided by
// density, preserving an empty outcome below total 1 and
// normalizing above it. Count-zero entries still consume roll
// weight; callers displaying contents filter them out.
function slotProbabilities(slot) {
  if (!Number.isFinite(slot.density) || slot.density <= 0) return [];
  const compatible = slotCandidates(slot).filter((candidate) =>
    candidate.slot < 32 && (slot.mask & (1 << candidate.slot)) !== 0 &&
    Number.isFinite(candidate.weight) && candidate.weight > 0);
  const denominator = Math.max(1,
    compatible.reduce((sum, candidate) => sum + candidate.weight / slot.density, 0));
  return compatible.map((candidate) => ({
    candidate,
    probability: candidate.weight / slot.density / denominator,
  }));
}
function visibleSlotIndices() {
  if (!$("opt-slots").checked) return [];
  const all = $("opt-all-slots").checked;
  const indices = [];
  for (const slot of state.slots) {
    if (!inCurrentLayer(slot.layer)) continue;
    if (all || slotCandidates(slot).some((candidate) =>
      state.visible.has(candidate.entity) && filterMatches(candidate.entity) &&
      slotEligible(candidate, slot))) indices.push(slot.index);
  }
  return indices;
}
function stableMarkers(indices, position) {
  if (!$("opt-group-dense").checked) return indices;
  const cell = Math.max(0.25, 2 ** Math.ceil(Math.log2(5 / state.scale)));
  const seen = new Set();
  return indices.filter((index) => {
    const [x, z] = position(index);
    const key = `${Math.floor(x / cell)},${Math.floor(z / cell)}`;
    if (seen.has(key)) return false;
    seen.add(key);
    return true;
  });
}

const SITE_COLOURS = {
  ThermalVent: "#dc9266",
  Geyser: "#68b0de",
  PDA: "#96c4e4",
  DataBox: "#eed79a",
};
// Panning must not rescan every object and spawn slot per frame:
// a real import has over a million slots. The visible selection is
// cached until the layer, toggles, filters or visible types change,
// and spatial grids cull drawing and picking to the viewport.
let selectionCache = null;
const GRID_CELL = 128;
function spatialGrid(indices, position) {
  const grid = new Map();
  for (const index of indices) {
    const [x, z] = position(index);
    const key = `${Math.floor(x / GRID_CELL)},${Math.floor(z / GRID_CELL)}`;
    if (!grid.has(key)) grid.set(key, []);
    grid.get(key).push(index);
  }
  return grid;
}
function gridCandidates(grid, marginPx = 20) {
  const margin = marginPx / Math.max(state.scale, 1e-6);
  const [minX, maxZ] = screenToWorld(0, 0);
  const [maxX, minZ] = screenToWorld(canvas.clientWidth, canvas.clientHeight);
  return queryGrid(grid, minX - margin, minZ - margin,
    maxX + margin, maxZ + margin);
}
function queryGrid(grid, minX, minZ, maxX, maxZ) {
  if (!grid.size) return [];
  const candidates = [];
  for (let cx = Math.floor(minX / GRID_CELL);
       cx <= Math.floor(maxX / GRID_CELL); cx += 1) {
    for (let cz = Math.floor(minZ / GRID_CELL);
         cz <= Math.floor(maxZ / GRID_CELL); cz += 1) {
      const cell = grid.get(`${cx},${cz}`);
      if (cell) candidates.push(...cell);
    }
  }
  return candidates;
}
function gridCandidatesAround(grid, px, py, radiusPx) {
  const radius = radiusPx / Math.max(state.scale, 1e-6);
  const [x, z] = screenToWorld(px, py);
  return queryGrid(grid, x - radius, z - radius, x + radius, z + radius);
}
function selectionData() {
  const key = [
    state.layer,
    $("opt-objects").checked, $("opt-slots").checked,
    $("opt-all-slots").checked, $("opt-current-layer").checked,
    [...state.visible].sort((a, b) => a - b).join(","),
    [...state.filters].sort().join(","),
  ].join("|");
  if (selectionCache?.key === key) return selectionCache;
  const prefabs = selectedPrefabs();
  const objectIndices = visibleObjectIndices();
  const slotIndices = visibleSlotIndices();
  const siteIndices = [];
  state.sites.forEach((site, index) => {
    if (SITE_COLOURS[site.kind] && siteEnabled(site, prefabs) &&
        exactLayer(site.layer)) siteIndices.push(index);
  });
  const suppressed = new Set(siteIndices
    .map((index) => state.sites[index].linkedObject)
    .filter((index) => index !== undefined));
  selectionCache = {
    key, prefabs, objectIndices, slotIndices, siteIndices, suppressed,
    siteGrid: spatialGrid(siteIndices,
      (index) => [state.sites[index].position_xyz[0],
                  state.sites[index].position_xyz[2]]),
    objectGrid: spatialGrid(objectIndices,
      (index) => [state.objects[index].x, state.objects[index].z]),
    slotGrid: spatialGrid(slotIndices,
      (index) => [state.slots[index].x, state.slots[index].z]),
    stable: new Map(),
  };
  state.visibleObjectCount = objectIndices.length;
  state.visibleSlotCount = slotIndices.length;
  return selectionCache;
}
function stableSelection(data, type, indices, position) {
  const grouped = $("opt-group-dense").checked;
  const cell = grouped
    ? Math.max(0.25, 2 ** Math.ceil(Math.log2(5 / state.scale))) : 0;
  const key = `${type}:${cell}`;
  if (!data.stable.has(key)) {
    const stable = stableMarkers(indices, position);
    data.stable.set(key, {
      indices: stable,
      grid: stable === indices
        ? (type === "object" ? data.objectGrid : data.slotGrid)
        : spatialGrid(stable, position),
    });
  }
  return data.stable.get(key);
}

function validMeta(meta) {
  const finite = (value) => typeof value === "number" && Number.isFinite(value);
  const stringArray = (value) => Array.isArray(value) &&
    value.every((item) => typeof item === "string");
  if (!meta || typeof meta !== "object" || !finite(meta.world_size) || meta.world_size <= 0 ||
      !Array.isArray(meta.origin) || meta.origin.length !== 3 || !meta.origin.every(finite) ||
      typeof meta.game !== "string" || !stringArray(meta.biomes) || !stringArray(meta.sources) ||
      !Array.isArray(meta.layers) || meta.layers.length !== 6 ||
      !meta.layers.every((layer) => layer && typeof layer.id === "string" &&
        typeof layer.name === "string" && stringArray(layer.regions) &&
        stringArray(layer.region_colours)) ||
      !Array.isArray(meta.types) || !meta.types.every((type) => type &&
        ["id", "name", "display", "tech", "prefab", "kind", "colour", "internal", "preferred", "pickupable"]
          .every((key) => typeof type[key] === "string") &&
        Number.isInteger(type.kind_index) && stringArray(type.capabilities)) ||
      !Array.isArray(meta.groups) || !meta.groups.every((group) => group &&
        typeof group.kind === "string" && typeof group.colour === "string" &&
        typeof group.name === "string" && typeof group.search === "string" &&
        Number.isInteger(group.kind_index) && Number.isInteger(group.placed) &&
        Number.isInteger(group.slots) && Array.isArray(group.ids) &&
        group.ids.every((id) => Number.isInteger(id) && id >= 0 && id < meta.types.length)) ||
      !Array.isArray(meta.categories) || !meta.categories.every((category) =>
        category && typeof category.label === "string" && typeof category.colour === "string") ||
      !Array.isArray(meta.filters) || !meta.filters.every((filter) =>
        filter && typeof filter.key === "string" && typeof filter.label === "string") ||
      !meta.slot_biomes || typeof meta.slot_biomes !== "object" ||
      !meta.candidates || typeof meta.candidates !== "object" ||
      !Number.isInteger(meta.object_total) || !Number.isInteger(meta.slot_total)) {
    throw new Error("Imported map metadata is invalid");
  }
  if (!meta.layers.some((layer) => layer.id === state.layer)) state.layer = "surface";
  return meta;
}
function validSite(site) {
  return site && typeof site.name === "string" && site.name !== "" &&
    typeof site.kind === "string" && typeof site.prefab === "string" &&
    Array.isArray(site.position_xyz) && site.position_xyz.length === 3 &&
    site.position_xyz.every(Number.isFinite) &&
    Number.isInteger(site.layer) && site.layer >= 0 &&
    site.layer < state.meta.layers.length &&
    (!site.properties || typeof site.properties === "object");
}
async function fetchJson(url) {
  const response = await fetch(url);
  if (!response.ok) throw new Error(`${url}: ${response.status}`);
  return response.json();
}
function loadImage(url) {
  return new Promise((resolve, reject) => {
    const image = new Image();
    image.onload = () => resolve(image);
    image.onerror = () => reject(new Error(`Could not load ${url}`));
    image.src = url;
  });
}
// Desktop defaults: Trim Map Edge off, Terrain LOD on. With LOD
// on, Layer Resolution picks the baked layer size; with LOD off
// the layer loads at the full detail the server serves (4096px)
// and the selector is disabled, mirroring the desktop toggle.
function effectiveLayerResolution() {
  return $("opt-terrain-lod").checked ? $("layer-resolution").value : "4096";
}
function updateTerrainLodControl() {
  $("layer-resolution").disabled = !$("opt-terrain-lod").checked;
}
function layerImageMode() {
  if ($("mode-depth").checked) {
    if ($("mode-colour-depth").checked) return "colour";
    // Colour Depth off on the page while it is on on the desktop
    // restores the previous parameters for this page's bake.
    if (state.desktopColourDepth) {
      return $("mode-biome").checked ? "previous-depth" : "previous-neutral";
    }
    return $("mode-biome").checked ? "depth" : "neutral";
  }
  return $("mode-biome").checked ? "biome" : null;
}
async function loadLayerImage() {
  if (!state.meta) return false;
  const generation = ++layerGeneration;
  const layer = state.layer;
  const mode = layerImageMode();
  const version = `${depthVersion ?? 0}`;
  setStatus("Loading layer…");
  try {
    const island = $("opt-floating-island").checked ? 1 : 0;
    const size = effectiveLayerResolution();
    const trim = $("opt-trim-map-edge").checked ? 1 : 0;
    // The version query is the cache buster: the URL otherwise
    // stays identical when depth settings change, and browsers
    // may serve the previous PNG from their image cache even
    // though the server sends no-store and rebakes by version.
    const image = mode
      ? await loadImage(`api/layer/${layer}/${mode}.png?size=${size}&island=${island}&trim=${trim}&v=${version}`)
      : null;
    if (generation !== layerGeneration) return false;
    state.image = image;
    layerDepthVersion = version;
    setStatus("");
    scheduleDraw();
    if ($("opt-borders").checked) void ensureBorders(layer);
    return true;
  } catch (error) {
    if (generation !== layerGeneration) return false;
    setStatus(`Could not load layer: ${error.message}`);
    scheduleDraw();
    return false;
  }
}
// Borders are opt-in and can be a large payload, so fetch them
// only when Biome Borders is on. Cache per layer for the page
// session; the server also caches its baked JSON. A failed layer
// is remembered as unavailable until the toggle is cycled, rather
// than refetching on every draw or layer visit.
async function ensureBorders(layer = state.layer) {
  if (!$("opt-borders").checked || state.bordersByLayer.has(layer)) {
    if ($("opt-borders").checked && state.bordersByLayer.get(layer) === null &&
        layer === state.layer) {
      setStatus("Biome borders unavailable");
    }
    scheduleDraw();
    return;
  }
  let pending = state.bordersPending.get(layer);
  if (!pending) {
    pending = fetchJson(`api/layer/${layer}/borders.json`)
      .then((segments) => Array.isArray(segments) ? segments : null)
      .catch(() => null)
      .then((segments) => {
        state.bordersByLayer.set(layer, segments);
        state.bordersPending.delete(layer);
        return segments;
      });
    state.bordersPending.set(layer, pending);
  }
  const segments = await pending;
  if (layer === state.layer && $("opt-borders").checked) {
    setStatus(segments ? "" : "Biome borders unavailable");
    scheduleDraw();
  }
}
function updateScale() {
  if (!state.meta || !canvas.clientWidth || !canvas.clientHeight) return;
  const base = Math.min(canvas.clientWidth, canvas.clientHeight) / state.meta.world_size;
  state.scale = base * state.zoom;
}
function worldToScreen(x, z) {
  return [
    canvas.clientWidth / 2 + (x - state.center[0]) * state.scale,
    canvas.clientHeight / 2 - (z - state.center[1]) * state.scale,
  ];
}
function screenToWorld(px, py) {
  return [
    state.center[0] + (px - canvas.clientWidth / 2) / state.scale,
    state.center[1] - (py - canvas.clientHeight / 2) / state.scale,
  ];
}
function inView(px, py, margin = 20) {
  return px >= -margin && py >= -margin &&
    px <= canvas.clientWidth + margin && py <= canvas.clientHeight + margin;
}
let drawFrame = null;
function scheduleDraw() {
  if (drawFrame !== null) return;
  drawFrame = requestAnimationFrame(() => { drawFrame = null; draw(); });
}

function draw() {
  const ratio = window.devicePixelRatio || 1;
  const width = canvas.clientWidth, height = canvas.clientHeight;
  if (!width || !height) return;
  updateScale();
  const pixelWidth = Math.max(1, Math.round(width * ratio));
  const pixelHeight = Math.max(1, Math.round(height * ratio));
  if (canvas.width !== pixelWidth || canvas.height !== pixelHeight) {
    canvas.width = pixelWidth;
    canvas.height = pixelHeight;
  }
  ctx.setTransform(pixelWidth / width, 0, 0, pixelHeight / height, 0, 0);
  // Round caps and joins stop short outline segments leaving gaps
  // or spikes at their joints, which read as choppy dotted lines.
  ctx.lineCap = "round";
  ctx.lineJoin = "round";
  ctx.fillStyle = "#061521";
  ctx.fillRect(0, 0, width, height);
  if (!state.meta) return;
  const meta = state.meta;
  const [left, top] = worldToScreen(meta.origin[0], meta.origin[2] + meta.world_size);
  const size = meta.world_size * state.scale;
  ctx.imageSmoothingEnabled = true;
  if (state.image) ctx.drawImage(state.image, left, top, size, size);
  // Desktop order: terrain, biome borders and highlights,
  // overlays, grids, objects and markers, then the
  // crater/world outline.
  if ($("opt-borders").checked && state.bordersByLayer.get(state.layer)) {
    drawBiomeBorders();
  }
  drawBiomeHighlights(left, top, size);
  drawOverlays();
  drawGrids();
  state.drawnCount = drawSitesAndObjects();
  if ($("opt-markers").checked) drawMarkers();
  drawCraterOutline();
  drawPickAndGoto();
  updateCounts();
  const bar = $("scale-bar");
  const barWidth = 100 * state.scale;
  bar.hidden = !($("opt-scale-bar").checked && barWidth < width * 0.8);
  $("compass").hidden = !$("opt-compass").checked;
  updateDepthLegend();
  const barSpan = bar.querySelector("span");
  if (Math.abs(parseFloat(barSpan.style.width) - barWidth) > 0.5) {
    barSpan.style.width = `${barWidth}px`;
  }
  scheduleSaveView();
}
let lastCountsText = "";
function updateCounts() {
  const text = `${state.visibleObjectCount.toLocaleString()} Objects – ` +
    `${state.visibleSlotCount.toLocaleString()} Spawn Slots – ` +
    `${state.drawnCount.toLocaleString()} Shown`;
  if (text === lastCountsText) return;
  lastCountsText = text;
  $("counts").textContent = text;
  $("counts").title = text;
  $("info-counts").textContent =
    `${state.meta.object_total.toLocaleString()} ${state.meta.object_total === 1 ? "Object" : "Objects"} – ` +
    `${state.meta.slot_total.toLocaleString()} ${state.meta.slot_total === 1 ? "Spawn Slot" : "Spawn Slots"}`;
}
function overlayCircle(x, z, radius, fill, stroke) {
  if (!(radius > 0)) return;
  const [px, py] = worldToScreen(x, z);
  ctx.beginPath();
  ctx.arc(px, py, radius * state.scale, 0, Math.PI * 2);
  if (fill) { ctx.fillStyle = fill; ctx.fill(); }
  if (stroke) { ctx.strokeStyle = stroke; ctx.stroke(); }
}
// Stroke world-coordinate segments at a constant CSS-pixel width,
// culling segments wholly outside the canvas. One path for the
// whole set keeps coincident segments from double-darkening.
function strokeSegments(segments, colour, width) {
  const margin = width + 2;
  ctx.strokeStyle = colour;
  ctx.lineWidth = width;
  ctx.beginPath();
  for (const segment of segments) {
    const [ax, ay] = worldToScreen(segment[0][0], segment[0][1]);
    const [bx, by] = worldToScreen(segment[1][0], segment[1][1]);
    if (Math.max(ax, bx) < -margin || Math.min(ax, bx) > canvas.clientWidth + margin ||
        Math.max(ay, by) < -margin || Math.min(ay, by) > canvas.clientHeight + margin) {
      continue;
    }
    ctx.moveTo(ax, ay);
    ctx.lineTo(bx, by);
  }
  ctx.stroke();
  ctx.lineWidth = 1;
}
function drawBiomeBorders() {
  // Desktop gold at alpha 247/255, emitted once per boundary.
  strokeSegments(state.bordersByLayer.get(state.layer),
    "rgba(248,197,95,0.969)",
    outlineWidth(BIOME_BORDER_WIDTH_FIT, BIOME_BORDER_WIDTH_CLOSE));
}
function drawCraterOutline() {
  if ($("opt-crater").checked && Array.isArray(state.overlays?.crater)) {
    strokeSegments(state.overlays.crater, "rgba(248,197,95,1)",
      outlineWidth(CRATER_OUTLINE_WIDTH_FIT, CRATER_OUTLINE_WIDTH_CLOSE));
  }
}
function biomeHighlightKey(region) {
  return `${state.layer}/${region}/${effectiveLayerResolution()}`;
}
function loadBiomeHighlight(region) {
  if (!$("opt-biome-highlights").checked || !Number.isInteger(region)) return;
  const key = biomeHighlightKey(region);
  const existing = state.highlightImages.get(key);
  if (existing) {
    // Refresh recency so the bounded cache keeps current regions.
    state.highlightImages.delete(key);
    state.highlightImages.set(key, existing);
    return;
  }
  while (state.highlightImages.size >= 16) {
    state.highlightImages.delete(state.highlightImages.keys().next().value);
  }
  const entry = { image: new Image(), loaded: false };
  state.highlightImages.set(key, entry);
  entry.image.onload = () => { entry.loaded = true; scheduleDraw(); };
  entry.image.onerror = () => { entry.loaded = false; };
  entry.image.src =
    `api/layer/${state.layer}/highlight/${region}.png?size=${effectiveLayerResolution()}`;
}
function loadBiomeHighlights() {
  loadBiomeHighlight(state.hoverBiomeRegion);
  loadBiomeHighlight(state.selectedBiome?.region);
}
function drawBiomeHighlights(left, top, size) {
  if (!$("opt-biome-highlights").checked) return;
  const drawRegion = (region, alpha) => {
    if (!Number.isInteger(region)) return;
    const entry = state.highlightImages.get(biomeHighlightKey(region));
    if (!entry?.loaded) return;
    ctx.save();
    ctx.globalAlpha = alpha;
    ctx.drawImage(entry.image, left, top, size, size);
    ctx.restore();
  };
  // Desktop alphas: hover 22, selected 55, with no double
  // highlight when the pointer is over the selected biome.
  if (state.hoverBiomeRegion !== state.selectedBiome?.region) {
    drawRegion(state.hoverBiomeRegion, 22 / 255);
  }
  drawRegion(state.selectedBiome?.region, 55 / 255);
}
function drawOverlays() {
  const overlays = state.overlays;
  if (!overlays || !state.meta) return;
  const meta = state.meta;
  const [left, top] = worldToScreen(meta.origin[0], meta.origin[2] + meta.world_size);
  const size = meta.world_size * state.scale;
  const surfaceOrLand = state.layer === "surface" || state.layer === "land";
  if ($("opt-vehicle").checked && state.layer === "surface" &&
      state.vehicleImage && overlays.vehicle) {
    const vehicle = overlays.vehicle;
    const [vx, vy] = worldToScreen(vehicle.origin_xz[0], vehicle.origin_xz[1] + vehicle.world_size);
    ctx.drawImage(state.vehicleImage, vx, vy,
      vehicle.world_size * state.scale, vehicle.world_size * state.scale);
  }
  if ($("opt-lifepod").checked && state.layer === "surface" && state.lifepodImage) {
    ctx.drawImage(state.lifepodImage, left, top, size, size);
  }
  if ($("opt-aurora").checked && surfaceOrLand && overlays.aurora) {
    const rings = state.auroraExploded || !overlays.aurora.intact_polygons?.length
      ? overlays.aurora.polygons : overlays.aurora.intact_polygons;
    ctx.fillStyle = "rgba(248,197,95,0.30)";
    ctx.strokeStyle = "rgba(248,197,95,0.8)";
    for (const ring of rings || []) {
      ctx.beginPath();
      ring.forEach((point, index) => {
        const [px, py] = worldToScreen(point[0], point[1]);
        if (index === 0) ctx.moveTo(px, py); else ctx.lineTo(px, py);
      });
      ctx.closePath(); ctx.fill(); ctx.stroke();
    }
  }
  if (surfaceOrLand && overlays.hazards) {
    if ($("opt-radiation").checked) {
      const radiation = overlays.hazards.radiation;
      overlayCircle(radiation.center_xyz[0], radiation.center_xyz[2],
        Number($("radiation-radius").value), "rgba(216,150,216,0.10)", "#d896d8");
    }
    if ($("opt-explosion").checked) {
      const explosion = overlays.hazards.explosion;
      overlayCircle(explosion.center_xyz[0], explosion.center_xyz[2],
        explosion.damage_radius, "rgba(232,140,124,0.10)", "#e88c7c");
    }
  }
  if (state.layer === "surface" && overlays.treaders) {
    const colours = ["#eed48c", "#e8b080"];
    if ($("opt-grazing").checked) {
      overlays.treaders.paths.forEach((path, index) => {
        path.points_xyz.forEach((point, pointIndex) => {
          const radius = Math.max(path.grazing_ranges?.[pointIndex] || 0,
            overlays.treaders.min_leash_distance || 0);
          overlayCircle(point[0], point[2], radius,
            index === 0 ? "rgba(238,212,140,0.10)" : "rgba(232,176,128,0.10)",
            colours[Math.min(index, 1)]);
        });
      });
    }
    if ($("opt-treaders").checked) {
      overlays.treaders.paths.forEach((path, index) => {
        ctx.strokeStyle = colours[Math.min(index, 1)];
        ctx.lineWidth = 1.6;
        ctx.beginPath();
        path.points_xyz.forEach((point, pointIndex) => {
          const [px, py] = worldToScreen(point[0], point[2]);
          if (pointIndex === 0) ctx.moveTo(px, py); else ctx.lineTo(px, py);
        });
        ctx.stroke(); ctx.lineWidth = 1;
      });
    }
  }
  drawScanners();
}
function scannerRules(scanner) {
  const rules = state.overlays?.scanner;
  if (!rules) return null;
  return {
    range: Math.min(rules.range[0], rules.range[1] + scanner.range * rules.range[2]),
    interval: Math.max(rules.interval[0], rules.interval[1] - scanner.speed * rules.interval[2]),
  };
}
function scannerCovered(position) {
  return state.scanners.some((scanner) => {
    const rules = scannerRules(scanner);
    return rules && Math.hypot(position[0] - scanner.x,
      position[1] - scanner.y, position[2] - scanner.z) <= rules.range;
  });
}
function scannerEntityMatches(entity) {
  const type = state.meta.types[entity];
  return type?.tech === state.scannerTarget ||
    (state.overlays?.scanner?.target_entities?.[type?.id] || [])
      .includes(state.scannerTarget);
}
function scannerSlotExpected(slot) {
  const candidates = slotCandidates(slot).filter((candidate) =>
    scannerEntityMatches(candidate.entity) &&
    slotEligible(candidate, slot));
  if (!candidates.length || slot.density <= 0) return 0;
  const all = slotCandidates(slot).filter((candidate) => slotEligible(candidate, slot));
  const totalWeight = all.reduce((sum, candidate) => sum + candidate.weight, 0);
  if (!(totalWeight > 0)) return 0;
  return candidates.reduce((sum, candidate) =>
    sum + candidate.weight / totalWeight * candidate.count, 0);
}
let scannerCache = null;
function scannerData() {
  const key = `${state.scannerTarget}|${JSON.stringify(state.scanners)}`;
  if (scannerCache?.key === key) return scannerCache;
  const objects = [], slots = [];
  let expected = 0;
  if (state.scannerTarget && state.scanners.length) {
    for (const [entity, indices] of state.byEntity) {
      if (!scannerEntityMatches(entity)) continue;
      for (const index of indices) {
        const object = state.objects[index];
        if (scannerCovered([object.x, object.y, object.z])) objects.push(index);
      }
    }
    for (const slot of state.slots) {
      if (!scannerCovered([slot.x, slot.y, slot.z])) continue;
      const value = scannerSlotExpected(slot);
      if (value > 0) { slots.push(slot.index); expected += value; }
    }
  }
  scannerCache = { key, objects, slots, expected };
  return scannerCache;
}
function drawScanners() {
  if (!$("opt-scanner").checked) return;
  for (const scanner of state.scanners) {
    const rules = scannerRules(scanner);
    if (!rules) continue;
    overlayCircle(scanner.x, scanner.z, rules.range,
      "rgba(65,211,223,0.07)", ACCENT);
    const [px, py] = worldToScreen(scanner.x, scanner.z);
    ctx.fillStyle = "#ffffff";
    ctx.beginPath(); ctx.arc(px, py, 4, 0, Math.PI * 2); ctx.fill();
  }
  if (!state.scannerTarget) return;
  const covered = scannerData();
  ctx.fillStyle = "#7dd87d";
  for (const index of covered.objects) {
    const object = state.objects[index];
    const [px, py] = worldToScreen(object.x, object.z);
    if (!inView(px, py)) continue;
    ctx.beginPath(); ctx.arc(px, py, 2.5, 0, Math.PI * 2); ctx.fill();
  }
  ctx.fillStyle = GOLD;
  for (const index of covered.slots) {
    const slot = state.slots[index];
    const [px, py] = worldToScreen(slot.x, slot.z);
    if (!inView(px, py)) continue;
    ctx.beginPath(); ctx.arc(px, py, 1.5, 0, Math.PI * 2); ctx.fill();
  }
}
function renderScanners() {
  const list = $("scanner-list");
  list.textContent = "";
  const capacity = state.overlays?.scanner?.upgrade_slots || 0;
  $("scanner-capacity").hidden = capacity !== 0;
  state.scanners.forEach((scanner, index) => {
    scanner.range = Math.min(scanner.range, capacity);
    scanner.speed = Math.min(scanner.speed, capacity - scanner.range);
    const row = document.createElement("div");
    row.className = "scanner-row";
    const heading = document.createElement("div");
    heading.className = "scanner-heading";
    const title = document.createElement("strong");
    title.textContent = `Scanner ${index + 1}`;
    const remove = document.createElement("button");
    remove.type = "button"; remove.className = "danger"; remove.textContent = "Remove";
    remove.addEventListener("click", () => {
      state.scanners.splice(index, 1);
      saveScanners(); renderScanners(); updateScannerCount(); scheduleDraw();
    });
    heading.append(title, remove);
    row.append(heading);
    const coordinates = document.createElement("div");
    coordinates.className = "scanner-coordinate-row";
    for (const axis of ["x", "y", "z"]) {
      const label = document.createElement("label");
      label.textContent = `${axis.toUpperCase()} `;
      const input = document.createElement("input");
      input.type = "number"; input.step = "1"; input.value = String(Math.round(scanner[axis]));
      input.addEventListener("change", () => {
        const value = Number(input.value);
        if (!Number.isFinite(value)) { input.value = String(Math.round(scanner[axis])); return; }
        scanner[axis] = value;
        saveScanners(); updateScannerCount(); scheduleDraw();
      });
      label.append(input); coordinates.append(label);
    }
    row.append(coordinates);
    for (const key of ["range", "speed"]) {
      const label = document.createElement("label");
      label.textContent = key === "range" ? "Range Upgrades" : "Speed Upgrades";
      const input = document.createElement("input");
      input.type = "range"; input.min = "0";
      input.max = String(key === "range" ? capacity : capacity - scanner.range);
      input.value = String(scanner[key]);
      input.addEventListener("input", () => {
        scanner[key] = Number(input.value);
        scanner.range = Math.min(scanner.range, capacity);
        scanner.speed = Math.min(scanner.speed, capacity - scanner.range);
        saveScanners(); renderScanners(); updateScannerCount(); scheduleDraw();
      });
      label.append(input); row.append(label);
    }
    const rules = scannerRules(scanner);
    if (rules) {
      const detail = document.createElement("div");
      detail.className = "note";
      detail.textContent = `${Math.round(rules.range)} m range, ${Math.round(rules.interval)}s scan interval`;
      row.append(detail);
    }
    list.append(row);
  });
  $("scanner-grid-empty").hidden =
    !$("opt-grid-scanner-coverage").checked || state.scanners.length > 0;
  const removeAll = $("remove-scanners");
  removeAll.disabled = state.scanners.length === 0;
  removeAll.title = removeAll.disabled ? "No Scanners Placed" : "";
  $("scanner-placing").hidden = !state.placingScanner;
}
function updateScannerCount() {
  if (!state.scannerTarget) {
    $("scanner-count").textContent = "Expected in coverage: 0";
    return;
  }
  const covered = scannerData();
  const placed = covered.objects.length, expected = covered.expected;
  $("scanner-count").textContent =
    `Expected in coverage: ${Math.floor(placed + expected + 1e-7).toLocaleString()}`;
}
function applyOverlays(overlays) {
  state.overlays = overlays && typeof overlays === "object" ? overlays : null;
  if (!state.overlays) return;
  $("crater-label").textContent = overlays.world_edge_label || "Outline Crater";
  // Grid availability matches the desktop map: a grid this import
  // cannot draw (missing or empty data) is disabled upfront with
  // its note visible, and unticked so it cannot claim to be on.
  const gridAvailable = (id, noteId, available) => {
    const input = $(id);
    input.disabled = !available;
    if (!available) input.checked = false;
    $(noteId).hidden = available;
  };
  const importTiles = overlays.grids?.import_tiles;
  gridAvailable("opt-grid-import-tile", "import-tile-unavailable",
    Array.isArray(importTiles) && importTiles.length > 0);
  const caveBatches = overlays.grids?.cave_batches;
  gridAvailable("opt-grid-cave-batch", "cave-batch-unavailable",
    Array.isArray(caveBatches) && caveBatches.length > 0);
  const heightCells = overlays.grids?.height_slice_cells;
  gridAvailable("opt-grid-height-slice", "height-slice-unavailable",
    Array.isArray(heightCells) && heightCells.length > 0);
  // Eligible means the same test the density grid draws with:
  // positive density inside the world bounds.
  const spawnAvailable = state.meta != null && state.slots.some((slot) =>
    slot.density > 0 &&
    slot.x >= state.meta.origin[0] &&
    slot.x < state.meta.origin[0] + state.meta.world_size &&
    slot.z >= state.meta.origin[2] &&
    slot.z < state.meta.origin[2] + state.meta.world_size);
  gridAvailable("opt-grid-spawn-density", "spawn-density-unavailable",
    spawnAvailable);
  const worldEdgeCells = overlays.grids?.world_edge_cells;
  gridAvailable("opt-grid-world-edge", "world-edge-unavailable",
    Array.isArray(worldEdgeCells) && worldEdgeCells.length > 0);
  $("opt-grid-scanner-coverage").disabled = !overlays.scanner;
  $("scanner-grid-unavailable").hidden = Boolean(overlays.scanner);
  $("floating-island-row").hidden = !overlays.floating_island;
  $("hazard-controls").hidden = !overlays.hazards;
  $("treader-controls").hidden = !overlays.treaders;
  $("lifepod-row").hidden = !overlays.lifepod_available;
  $("opt-lifepod").disabled = !overlays.lifepod;
  $("vehicle-controls").hidden = !overlays.vehicle;
  $("vehicle-unavailable").hidden =
    Boolean(overlays.vehicle) || !overlays.vehicle_available;
  $("aurora-controls-wrap").hidden = !overlays.aurora_available;
  $("opt-aurora").disabled = !overlays.aurora;
  $("opt-aurora").checked = Boolean(overlays.aurora);
  updateAuroraControls();
  if (overlays.hazards) {
    const slider = $("radiation-radius");
    slider.max = String(overlays.hazards.radiation.max_radius);
    slider.value = String(overlays.hazards.radiation.max_radius);
    $("radiation-value").textContent = `${Math.round(Number(slider.value))} m`;
  }
  const scannerAvailable = Boolean(overlays.scanner);
  $("scanner-unavailable").hidden = scannerAvailable;
  $("scanner-controls").hidden = !scannerAvailable;
  if (scannerAvailable) {
    const allowed = new Set(overlays.scanner.targets || []);
    const targets = new Map();
    for (const type of state.meta.types) {
      if (type.tech && allowed.has(type.tech) && !targets.has(type.tech)) {
        targets.set(type.tech, {
          name: type.display || type.tech,
          preferred: type.preferred || type.tech,
        });
      }
    }
    state.scannerTargets = [...targets]
      .map(([tech, target]) => ({ tech, ...target }))
      .sort((a, b) => a.name.localeCompare(b.name));
    renderScannerTargets();
    $("scanner-target-count").textContent = state.scannerTargets.length ? `${state.scannerTargets.length.toLocaleString()} targets` : "Reimport Scanner to read scanner targets.";
  }
  renderScanners(); updateScannerCount();
  if (overlays.lifepod) loadImage("api/overlay/lifepod.png")
    .then((image) => { state.lifepodImage = image; scheduleDraw(); }).catch(() => {});
  if (overlays.vehicle) loadImage("api/overlay/vehicle.png")
    .then((image) => { state.vehicleImage = image; scheduleDraw(); }).catch(() => {});
}
function updateAuroraControls() {
  const show = $("opt-aurora").checked &&
    Boolean(state.overlays?.aurora?.intact_polygons?.length);
  $("aurora-controls").hidden = !show;
  $("aurora-before").classList.toggle("selected", !state.auroraExploded);
  $("aurora-before").setAttribute("aria-pressed", String(!state.auroraExploded));
  $("aurora-after").classList.toggle("selected", state.auroraExploded);
  $("aurora-after").setAttribute("aria-pressed", String(state.auroraExploded));
}
function gridLines(min, max, size, phase) {
  const lines = [];
  if (!(size > 0) || max < min) return lines;
  const first = phase + Math.ceil((min - phase) / size) * size;
  for (let value = first; value <= max; value += size) lines.push(value);
  return lines;
}
// Scanner Coverage Grid geometry, mirroring src/grids.rs. A cell
// is included when a scanner disc reaches it with positive area,
// not only when the disc covers the cell centre. The label value
// counts scanners reaching the cell; share is the fraction of the
// cell covered by at least one disc, with overlaps counted once.
function scannerCircleReachesRect(circle, bounds) {
  const closestX = Math.min(bounds[2], Math.max(bounds[0], circle.x));
  const closestZ = Math.min(bounds[3], Math.max(bounds[1], circle.z));
  return (circle.x - closestX) ** 2 + (circle.z - closestZ) ** 2 <
    circle.range ** 2;
}
function scannerUnionShare(bounds, circles) {
  const width = bounds[2] - bounds[0], height = bounds[3] - bounds[1];
  if (!(width > 0) || !(height > 0) || !circles.length) return 0;
  const sorted = [...circles].sort((a, b) => b.range - a.range);
  const unionCircles = [];
  for (const circle of sorted) {
    const contained = unionCircles.some((kept) =>
      kept.range > circle.range + 1e-9 &&
      Math.hypot(circle.x - kept.x, circle.z - kept.z) + circle.range <=
        kept.range + 1e-9);
    if (!contained) unionCircles.push(circle);
  }
  const corners = [[bounds[0], bounds[1]], [bounds[0], bounds[3]],
    [bounds[2], bounds[1]], [bounds[2], bounds[3]]];
  if (unionCircles.some((circle) => corners.every(([x, z]) =>
    (x - circle.x) ** 2 + (z - circle.z) ** 2 <= circle.range ** 2))) {
    return 1;
  }
  const coveredSpan = (x) => {
    const intervals = [];
    for (const circle of unionCircles) {
      const remaining = circle.range ** 2 - (x - circle.x) ** 2;
      if (!(remaining > 0)) continue;
      const dz = Math.sqrt(remaining);
      const start = Math.max(bounds[1], circle.z - dz);
      const end = Math.min(bounds[3], circle.z + dz);
      if (end > start) intervals.push([start, end]);
    }
    intervals.sort((a, b) => a[0] - b[0]);
    let total = 0, current = null;
    for (const interval of intervals) {
      if (current && interval[0] <= current[1]) {
        current[1] = Math.max(current[1], interval[1]);
      } else {
        if (current) total += current[1] - current[0];
        current = [...interval];
      }
    }
    if (current) total += current[1] - current[0];
    return total;
  };
  const breakpoints = [bounds[0], bounds[2]];
  // Mirror the desktop breakpoint bound: many large discs use
  // adaptive Simpson over the cell, while small discs keep edge
  // breakpoints so narrow slivers cannot be missed.
  const breakpointCircles = unionCircles.length <= 32 ||
    unionCircles.every((circle) => circle.range < width) ? unionCircles : [];
  for (const circle of breakpointCircles) {
    for (const x of [circle.x - circle.range, circle.x + circle.range]) {
      if (x > bounds[0] && x < bounds[2]) breakpoints.push(x);
    }
    for (const z of [bounds[1], bounds[3]]) {
      const remaining = circle.range ** 2 - (z - circle.z) ** 2;
      if (!(remaining > 0)) continue;
      for (const x of [circle.x - Math.sqrt(remaining),
        circle.x + Math.sqrt(remaining)]) {
        if (x > bounds[0] && x < bounds[2]) breakpoints.push(x);
      }
    }
  }
  breakpoints.sort((a, b) => a - b);
  const uniqueBreakpoints = breakpoints.filter((x, index) =>
    index === 0 || Math.abs(x - breakpoints[index - 1]) >= 1e-9);
  const adaptiveSimpson = (start, end, tolerance, depth) => {
    const middle = (start + end) / 2;
    const whole = (end - start) / 6 *
      (coveredSpan(start) + 4 * coveredSpan(middle) + coveredSpan(end));
    const left = (middle - start) / 6 *
      (coveredSpan(start) + 4 * coveredSpan((start + middle) / 2) +
        coveredSpan(middle));
    const right = (end - middle) / 6 *
      (coveredSpan(middle) + 4 * coveredSpan((middle + end) / 2) +
        coveredSpan(end));
    if (depth === 0 || Math.abs(left + right - whole) <= 15 * tolerance) {
      return left + right + (left + right - whole) / 15;
    }
    return adaptiveSimpson(start, middle, tolerance / 2, depth - 1) +
      adaptiveSimpson(middle, end, tolerance / 2, depth - 1);
  };
  let area = 0;
  for (let index = 0; index + 1 < uniqueBreakpoints.length; index += 1) {
    const start = uniqueBreakpoints[index], end = uniqueBreakpoints[index + 1];
    area += adaptiveSimpson(start, end, (end - start) * height * 1e-7, 14);
  }
  return Math.min(1, Math.max(0, area / (width * height)));
}
function scannerCoverageLabel(cell) {
  const percent = cell.share >= 1 ? "100%" :
    cell.share >= 0.995 ? ">99%" :
    cell.share < 0.005 ? "<1%" : `${Math.round(cell.share * 100)}%`;
  return `${cell.value}, ${percent}`;
}
let scannerCoverageGridCache = null;
function scannerCoverageCells(circles, minX, minZ, maxX, maxZ, optionalSize) {
  const key = JSON.stringify([circles, minX, minZ, maxX, maxZ, optionalSize]);
  if (scannerCoverageGridCache?.key === key) {
    return scannerCoverageGridCache.cells;
  }
  const unique = new Map();
  for (const circle of circles) {
    if (![circle.x, circle.z, circle.range].every(Number.isFinite) ||
        !(circle.range > 0)) continue;
    const circleKey = `${circle.x}|${circle.z}|${circle.range}`;
    const entry = unique.get(circleKey) || { circle, count: 0 };
    entry.count += 1;
    unique.set(circleKey, entry);
  }
  const valid = [...unique.values()];
  const side = Math.ceil((maxX - minX) / optionalSize);
  const boundsFor = (column, row) => [
    minX + column * optionalSize,
    minZ + row * optionalSize,
    Math.min(minX + (column + 1) * optionalSize, maxX),
    Math.min(minZ + (row + 1) * optionalSize, maxZ),
  ];
  const reaching = new Map();
  valid.forEach(({ circle }, index) => {
    const firstColumn = Math.min(side - 1, Math.max(0,
      Math.floor((circle.x - circle.range - minX) / optionalSize)));
    const lastColumn = Math.min(side - 1, Math.max(0,
      Math.floor((circle.x + circle.range - minX) / optionalSize)));
    const firstRow = Math.min(side - 1, Math.max(0,
      Math.floor((circle.z - circle.range - minZ) / optionalSize)));
    const lastRow = Math.min(side - 1, Math.max(0,
      Math.floor((circle.z + circle.range - minZ) / optionalSize)));
    for (let row = firstRow; row <= lastRow; row += 1) {
      for (let column = firstColumn; column <= lastColumn; column += 1) {
        if (!scannerCircleReachesRect(circle, boundsFor(column, row))) continue;
        const cellKey = row * side + column;
        if (!reaching.has(cellKey)) reaching.set(cellKey, []);
        reaching.get(cellKey).push(index);
      }
    }
  });
  const cells = [...reaching].sort((a, b) => a[0] - b[0]).flatMap(([cell, indices]) => {
    const bounds = boundsFor(cell % side, Math.floor(cell / side));
    const share = scannerUnionShare(
      bounds, indices.map((index) => valid[index].circle));
    const value = indices.reduce((sum, index) => sum + valid[index].count, 0);
    return share > 0 ? [{ bounds, value, share }] : [];
  });
  scannerCoverageGridCache = { key, cells };
  return cells;
}
// Grids section, mirroring the desktop map: one CSS-pixel lines at
// every zoom and devicePixelRatio, labels once cells are wide
// enough on screen. Sizes and cell data come from the server
// payload, which shares definitions with the desktop map.
function drawGrids() {
  if (!state.meta) return;
  $("scanner-grid-empty").hidden =
    !$("opt-grid-scanner-coverage").checked || state.scanners.length > 0;
  const grids = state.overlays?.grids || {};
  const batchSize = grids.batch_size || 160;
  const chunkSize = grids.chunk_size || 128;
  const coordinateSize = grids.coordinate_size || 500;
  const minX = state.meta.origin[0], minZ = state.meta.origin[2];
  const maxX = minX + state.meta.world_size;
  const maxZ = minZ + state.meta.world_size;
  ctx.font = "10px system-ui";
  const [worldLeft, worldTop] = worldToScreen(minX, maxZ);
  const [worldRight, worldBottom] = worldToScreen(maxX, minZ);
  const clipLeft = Math.max(0, worldLeft);
  const clipRight = Math.min(canvas.clientWidth, worldRight);
  const clipTop = Math.max(0, worldTop);
  const clipBottom = Math.min(canvas.clientHeight, worldBottom);
  const lattice = (size, phaseX, phaseZ, colour, label) => {
    if (clipRight < clipLeft || clipBottom < clipTop) return;
    ctx.strokeStyle = colour;
    ctx.fillStyle = colour;
    ctx.lineWidth = 1;
    ctx.beginPath();
    for (const x of gridLines(minX, maxX, size, phaseX)) {
      const [px] = worldToScreen(x, 0);
      if (px < clipLeft - 1 || px > clipRight + 1) continue;
      ctx.moveTo(px, clipTop); ctx.lineTo(px, clipBottom);
    }
    for (const z of gridLines(minZ, maxZ, size, phaseZ)) {
      const [, py] = worldToScreen(0, z);
      if (py < clipTop - 1 || py > clipBottom + 1) continue;
      ctx.moveTo(clipLeft, py); ctx.lineTo(clipRight, py);
    }
    ctx.stroke();
    if (!label) return;
    for (const x of gridLines(minX, maxX, size, phaseX)) {
      const [px] = worldToScreen(x, 0);
      if (px > 2 && px < canvas.clientWidth - 30) {
        ctx.fillText(label(true, x), px + 3, 13);
      }
    }
    for (const z of gridLines(minZ, maxZ, size, phaseZ)) {
      const [, py] = worldToScreen(0, z);
      if (py > 14 && py < canvas.clientHeight - 2) {
        ctx.fillText(label(false, z), 3, py - 3);
      }
    }
  };
  const rect = (bounds, colour, width, label) => {
    const [ax, ay] = worldToScreen(bounds[0], bounds[3]);
    const [bx, by] = worldToScreen(bounds[2], bounds[1]);
    if (bx < 0 || ax > canvas.clientWidth || by < 0 || ay > canvas.clientHeight) return;
    ctx.strokeStyle = colour;
    ctx.lineWidth = width;
    ctx.strokeRect(ax, ay, bx - ax, by - ay);
    if (label && bx - ax >= 72 && by - ay >= 18) {
      ctx.fillStyle = colour;
      ctx.fillText(label, ax + 3, ay + 13);
    }
  };
  const derived = (cells, colour, label) => {
    for (const cell of cells) {
      const [ax, ay] = worldToScreen(cell.bounds[0], cell.bounds[3]);
      const [bx, by] = worldToScreen(cell.bounds[2], cell.bounds[1]);
      if (bx < 0 || ax > canvas.clientWidth || by < 0 || ay > canvas.clientHeight) continue;
      ctx.fillStyle = colour(cell);
      ctx.fillRect(ax, ay, bx - ax, by - ay);
      ctx.strokeStyle = colour(cell);
      ctx.lineWidth = 1;
      ctx.strokeRect(ax, ay, bx - ax, by - ay);
      if (bx - ax >= 56 && by - ay >= 18) {
        ctx.fillStyle = "rgba(255,255,255,0.86)";
        ctx.fillText(label(cell), ax + 3, ay + 13);
      }
    }
  };
  const optionalSize = grids.optional_size || 128;
  const optionalBounds = (column, row) => [
    minX + column * optionalSize,
    minZ + row * optionalSize,
    Math.min(minX + (column + 1) * optionalSize, maxX),
    Math.min(minZ + (row + 1) * optionalSize, maxZ),
  ];
  if ($("opt-grid-height-slice").checked && Array.isArray(grids.height_slice_cells)) {
    const band = grids.height_slice_band || 100;
    derived(grids.height_slice_cells, (cell) => {
      const rgb = cell.value <= -600 ? "120,90,220" :
        cell.value <= -500 ? "70,120,230" :
        cell.value <= -400 ? "50,180,210" :
        cell.value <= -300 ? "60,200,150" :
        cell.value <= -200 ? "130,210,90" :
        cell.value <= -100 ? "230,210,80" :
        cell.value < 0 ? "240,150,70" : "245,240,220";
      return `rgba(${rgb},${(45 + cell.share * 55) / 255})`;
    }, (cell) => `${cell.value} to ${cell.value + band}`);
  }
  if ($("opt-grid-scanner-coverage").checked) {
    const circles = state.scanners.map((scanner) => {
      const rules = scannerRules(scanner);
      return rules ? { x: scanner.x, z: scanner.z, range: rules.range } : null;
    }).filter(Boolean);
    const cells = scannerCoverageCells(
      circles, minX, minZ, maxX, maxZ, optionalSize);
    // Fill the actual horizontal discs, clipped to the world, so
    // partial cells are only shaded where coverage reaches. Each
    // disc uses the same alpha, so overlaps darken. Cell outlines
    // and labels are drawn above the fill.
    const [worldLeft, worldTop] = worldToScreen(minX, maxZ);
    const [worldRight, worldBottom] = worldToScreen(maxX, minZ);
    ctx.save();
    ctx.beginPath();
    ctx.rect(worldLeft, worldTop, worldRight - worldLeft,
      worldBottom - worldTop);
    ctx.clip();
    ctx.fillStyle = `rgba(65,211,223,${64 / 255})`;
    for (const circle of circles) {
      if (![circle.x, circle.z, circle.range].every(Number.isFinite) ||
          !(circle.range > 0)) continue;
      const [px, py] = worldToScreen(circle.x, circle.z);
      const radius = circle.range * state.scale;
      if (px + radius < 0 || px - radius > canvas.clientWidth ||
          py + radius < 0 || py - radius > canvas.clientHeight) continue;
      ctx.beginPath();
      ctx.arc(px, py, radius, 0, Math.PI * 2);
      ctx.fill();
    }
    ctx.restore();
    for (const cell of cells) {
      const [ax, ay] = worldToScreen(cell.bounds[0], cell.bounds[3]);
      const [bx, by] = worldToScreen(cell.bounds[2], cell.bounds[1]);
      if (bx < 0 || ax > canvas.clientWidth ||
          by < 0 || ay > canvas.clientHeight) continue;
      ctx.strokeStyle = "rgba(65,211,223,0.75)";
      ctx.lineWidth = 1;
      ctx.strokeRect(ax, ay, bx - ax, by - ay);
      if (bx - ax >= 56 && by - ay >= 18) {
        const label = scannerCoverageLabel(cell);
        ctx.fillStyle = "rgba(6,21,33,0.72)";
        ctx.fillRect(ax + 1, ay + 1, ctx.measureText(label).width + 6, 15);
        ctx.fillStyle = "rgba(255,255,255,0.92)";
        ctx.fillText(label, ax + 4, ay + 13);
      }
    }
  }
  if ($("opt-grid-spawn-density").checked) {
    if (!state.spawnDensityCells || state.spawnDensitySlotCount !== state.slots.length) {
      const counts = new Map();
      for (const slot of state.slots) {
        if (!(slot.density > 0)) continue;
        const column = Math.floor((slot.x - minX) / optionalSize);
        const row = Math.floor((slot.z - minZ) / optionalSize);
        const side = Math.ceil(state.meta.world_size / optionalSize);
        if (column < 0 || row < 0 || column >= side || row >= side) continue;
        const key = `${column},${row}`;
        counts.set(key, (counts.get(key) || 0) + 1);
      }
      state.spawnDensityCells = [...counts].map(([key, value]) => {
        const [column, row] = key.split(",").map(Number);
        return { bounds: optionalBounds(column, row), value };
      });
      state.spawnDensitySlotCount = state.slots.length;
    }
    derived(state.spawnDensityCells,
      (cell) => `rgba(248,197,95,${Math.min(150, 30 + 25 * Math.log(cell.value + 1)) / 255})`,
      (cell) => String(cell.value));
  }
  if ($("opt-grid-world-edge").checked && Array.isArray(grids.world_edge_cells)) {
    derived(grids.world_edge_cells,
      (cell) => `rgba(235,80,80,${(35 + cell.value * 110) / 255})`,
      (cell) => `${Math.round(cell.value * 100)}%`);
  }
  if ($("opt-grid").checked) {
    const step = state.zoom > 12 ? 50 : state.zoom > 4 ? 100 : 500;
    lattice(step, 0, 0, "rgba(255,255,255,0.12)", null);
  }
  if ($("opt-grid-coordinate").checked) {
    lattice(coordinateSize, 0, 0, "rgba(87,183,214,0.43)",
      (vertical, value) => `${vertical ? "X" : "Z"} ${Math.round(value)}`);
    ctx.strokeStyle = "rgba(87,183,214,0.75)";
    ctx.lineWidth = 1.5;
    ctx.beginPath();
    const [axisX] = worldToScreen(0, 0);
    const [, axisY] = worldToScreen(0, 0);
    const [worldLeft, worldTop] = worldToScreen(minX, maxZ);
    const [worldRight, worldBottom] = worldToScreen(maxX, minZ);
    if (axisX >= worldLeft && axisX <= worldRight) {
      ctx.moveTo(axisX, Math.max(0, worldTop));
      ctx.lineTo(axisX, Math.min(canvas.clientHeight, worldBottom));
    }
    if (axisY >= worldTop && axisY <= worldBottom) {
      ctx.moveTo(Math.max(0, worldLeft), axisY);
      ctx.lineTo(Math.min(canvas.clientWidth, worldRight), axisY);
    }
    ctx.stroke();
  }
  if ($("opt-grid-batch").checked) {
    const labelled = batchSize * state.scale >= 36;
    lattice(batchSize, minX, minZ, "rgba(248,197,95,0.55)",
      labelled ? (vertical, value) =>
        `${vertical ? "Batch X" : "Batch Z"} ${Math.round((value - (vertical ? minX : minZ)) / batchSize)}`
        : null);
  }
  if ($("opt-grid-chunk").checked) {
    const labelled = chunkSize * state.scale >= 36;
    lattice(chunkSize, minX, minZ, "rgba(178,140,255,0.50)",
      labelled ? (vertical, value) =>
        `${vertical ? "Chunk X" : "Chunk Z"} ${Math.round((value - (vertical ? minX : minZ)) / chunkSize)}`
        : null);
  }
  if ($("opt-grid-cave-batch").checked && Array.isArray(grids.cave_batches)) {
    const labelled = batchSize * state.scale >= 72;
    for (const cell of grids.cave_batches) {
      const cellMinX = minX + cell.batch[0] * batchSize;
      const cellMinZ = minZ + cell.batch[1] * batchSize;
      rect([cellMinX, cellMinZ, cellMinX + batchSize, cellMinZ + batchSize],
        "rgba(255,140,190,0.67)", 1.25,
        labelled ? (cell.biome || cell.layer || "") : "");
    }
  }
  if ($("opt-grid-import-tile").checked && Array.isArray(grids.import_tiles)) {
    for (const tile of grids.import_tiles) {
      rect(tile.bounds, "rgba(120,230,160,0.59)", 1, tile.key);
    }
  }
  ctx.lineWidth = 1;
}
function drawSitesAndObjects() {
  const data = selectionData();
  let drawn = 0;
  for (const index of gridCandidates(data.siteGrid, 8)) {
    const site = state.sites[index];
    const [px, py] = worldToScreen(site.position_xyz[0], site.position_xyz[2]);
    if (!inView(px, py, 8)) continue;
    ctx.fillStyle = state.visited.has(siteVisitKey(site))
      ? VISITED_COLOUR : SITE_COLOURS[site.kind];
    if (site.kind === "ThermalVent") {
      ctx.beginPath();
      ctx.moveTo(px, py - 3.5); ctx.lineTo(px - 3, py + 2.5); ctx.lineTo(px + 3, py + 2.5);
      ctx.closePath(); ctx.fill();
    } else if (site.kind === "Geyser") {
      ctx.beginPath(); ctx.arc(px, py, 3, 0, Math.PI * 2); ctx.fill();
    } else {
      const height = site.kind === "PDA" ? 7 : 5;
      ctx.fillRect(px - 2.5, py - height / 2, 5, height);
    }
    drawn += 1;
  }
  const drawObjects = stableSelection(data, "object", data.objectIndices,
    (index) => [state.objects[index].x, state.objects[index].z]);
  const drawSlots = stableSelection(data, "slot", data.slotIndices,
    (index) => [state.slots[index].x, state.slots[index].z]);
  for (const index of gridCandidates(drawObjects.grid, 4)) {
    if (data.suppressed.has(index)) continue;
    const object = state.objects[index];
    const [px, py] = worldToScreen(object.x, object.z);
    if (!inView(px, py, 4)) continue;
    ctx.fillStyle = state.visited.has(`object:${index}`)
      ? VISITED_COLOUR : state.meta.types[object.entity].colour;
    ctx.beginPath(); ctx.arc(px, py, 1.8, 0, Math.PI * 2); ctx.fill();
    drawn += 1;
  }
  for (const index of gridCandidates(drawSlots.grid, 4)) {
    const slot = state.slots[index];
    const [px, py] = worldToScreen(slot.x, slot.z);
    if (!inView(px, py, 4)) continue;
    let colour = GOLD;
    if (!state.visited.has(`slot:${index}`)) {
      const kinds = new Set(slotCandidates(slot)
        .filter((candidate) => slotEligible(candidate, slot) &&
          (state.visible.has(candidate.entity) || $("opt-all-slots").checked))
        .map((candidate) => state.meta.types[candidate.entity].kind));
      if (kinds.size === 1) {
        const kind = [...kinds][0];
        colour = state.meta.categories.find((category) => category.label === kind)?.colour || GOLD;
      }
    } else colour = VISITED_COLOUR;
    ctx.fillStyle = colour;
    ctx.fillRect(px - 1.2, py - 1.2, 2.4, 2.4);
    drawn += 1;
  }
  return drawn;
}
function drawMarkers() {
  ctx.font = "12px system-ui";
  state.markers.forEach((marker, index) => {
    const [px, py] = worldToScreen(marker.x, marker.z);
    if (!inView(px, py, 24)) return;
    const selected = state.pick?.type === "marker" && state.pick.index === index;
    ctx.fillStyle = marker.colour;
    ctx.beginPath();
    ctx.moveTo(px, py); ctx.lineTo(px - 5, py - 9); ctx.lineTo(px + 5, py - 9);
    ctx.closePath(); ctx.fill();
    ctx.beginPath(); ctx.arc(px, py - 10, selected ? 7.5 : 6, 0, Math.PI * 2); ctx.fill();
    ctx.fillStyle = "#0d1b26";
    ctx.beginPath(); ctx.arc(px, py - 10, 2.3, 0, Math.PI * 2); ctx.fill();
    ctx.fillStyle = marker.colour;
    ctx.fillText(marker.name, px + 9, py - 6);
  });
}
function pickPosition() {
  if (!state.pick) return null;
  if (state.pick.type === "marker") {
    const marker = state.markers[state.pick.index];
    return marker ? [marker.x, marker.z] : null;
  }
  if (state.pick.type === "object") {
    const object = state.objects[state.pick.index];
    return object ? [object.x, object.z] : null;
  }
  if (state.pick.type === "slot") {
    const slot = state.slots[state.pick.index];
    return slot ? [slot.x, slot.z] : null;
  }
  if (state.pick.type === "site") {
    const site = state.sites[state.pick.index];
    return site ? [site.position_xyz[0], site.position_xyz[2]] : null;
  }
  return null;
}
function drawPickAndGoto() {
  if (state.gotoMarker) {
    const [px, py] = worldToScreen(state.gotoMarker[0], state.gotoMarker[1]);
    ctx.strokeStyle = "#ffffff"; ctx.lineWidth = 2; ctx.beginPath();
    for (const x of [-1, 1]) for (const y of [-1, 1]) {
      ctx.moveTo(px + x * 4, py + y * 4);
      ctx.lineTo(px + x * 10, py + y * 10);
    }
    ctx.stroke(); ctx.lineWidth = 1;
  }
  if (state.pick?.type === "marker" && !$("opt-markers").checked) return;
  const position = pickPosition();
  if (!position) return;
  const [px, py] = worldToScreen(position[0], position[1]);
  ctx.strokeStyle = "rgba(0,12,20,0.86)"; ctx.lineWidth = 4;
  ctx.beginPath(); ctx.arc(px, py, 8, 0, Math.PI * 2); ctx.stroke();
  ctx.strokeStyle = ACCENT; ctx.lineWidth = 2;
  ctx.beginPath(); ctx.arc(px, py, 8, 0, Math.PI * 2); ctx.stroke();
  ctx.strokeStyle = "#000000"; ctx.lineWidth = 3; ctx.beginPath();
  ctx.moveTo(px - 4, py); ctx.lineTo(px + 4, py);
  ctx.moveTo(px, py - 4); ctx.lineTo(px, py + 4); ctx.stroke();
  ctx.strokeStyle = "#ffffff"; ctx.lineWidth = 1; ctx.beginPath();
  ctx.moveTo(px - 4, py); ctx.lineTo(px + 4, py);
  ctx.moveTo(px, py - 4); ctx.lineTo(px, py + 4); ctx.stroke();
}
let saveViewTimer = null;
function scheduleSaveView() {
  clearTimeout(saveViewTimer);
  saveViewTimer = setTimeout(saveView, 250);
}
function saveView() {
  if (!state.meta) return;
  try {
    localStorage.setItem(VIEW_STORAGE_KEY, JSON.stringify({
      layer: state.layer, center: state.center, zoom: state.zoom,
      visible: [...state.visible], resolution: $("layer-resolution").value,
      trimMapEdge: $("opt-trim-map-edge").checked,
      terrainLod: $("opt-terrain-lod").checked,
      compass: $("opt-compass").checked,
      scaleBar: $("opt-scale-bar").checked,
    }));
  } catch {}
}
function renderMarkers() {
  const list = $("marker-list");
  list.textContent = "";
  state.markers.forEach((marker, index) => {
    const row = document.createElement("div");
    row.className = "marker-row" +
      (state.pick?.type === "marker" && state.pick.index === index ? " selected" : "");
    const dot = document.createElement("span");
    dot.className = "marker-dot"; dot.style.background = marker.colour;
    const name = document.createElement("button");
    name.type = "button"; name.className = "marker-name";
    name.textContent = marker.name; name.title = "Select";
    name.addEventListener("click", () => selectMarker(index, false));
    const show = document.createElement("button");
    show.type = "button"; show.className = "marker-icon";
    show.append(svgIcon([], [[12, 12, 7, false], [12, 12, 2, true]])); show.title = "Show"; show.setAttribute("aria-label", `Show ${marker.name}`);
    show.addEventListener("click", () => {
      $("opt-markers").checked = true;
      state.center = [marker.x, marker.z];
      state.zoom = 5;
      selectMarker(index, false);
      scheduleDraw();
    });
    const remove = document.createElement("button");
    remove.type = "button"; remove.className = "marker-icon marker-remove";
    remove.append(svgIcon(["M5 5 L19 19", "M19 5 L5 19"])); remove.title = "Remove";
    remove.setAttribute("aria-label", `Remove ${marker.name}`);
    remove.addEventListener("click", () => removeMarker(index));
    row.append(dot, name, show, remove);
    list.append(row);
  });
  const placing = $("add-marker");
  placing.classList.toggle("active", state.placingMarker);
  placing.setAttribute("aria-pressed", String(state.placingMarker));
}
// Browser-style Inspect history, mirroring desktop: a new
// navigation records the state it leaves and clears forward;
// navigating to the current state is a no-op. Saved-data
// Inspect stays desktop-only, so web states are Object Data,
// Slot Data, Marker Data, marker and entity selections only.
function navState() {
  return {
    pick: state.pick ? { ...state.pick } : null,
    inspectEntity: state.inspectEntity,
  };
}
function sameNav(a, b) {
  return JSON.stringify(a) === JSON.stringify(b);
}
function navigateTo(next) {
  const current = navState();
  if (sameNav(current, next)) return;
  state.inspectHistory.back.push(current);
  state.inspectHistory.forward = [];
  state.pick = next.pick;
  state.inspectEntity = next.inspectEntity;
}
function applyNav(next) {
  state.pick = next.pick;
  state.inspectEntity = next.inspectEntity;
  renderMarkers(); renderObjectData(); renderObjectList(); scheduleDraw();
}
function historyBack() {
  const previous = state.inspectHistory.back.pop();
  if (!previous) return;
  state.inspectHistory.forward.push(navState());
  applyNav(previous);
}
function historyForward() {
  const next = state.inspectHistory.forward.pop();
  if (!next) return;
  state.inspectHistory.back.push(navState());
  applyNav(next);
}
// Drawn SVG icon, not a font glyph: arrow/triangle/target
// symbols are not guaranteed in system fonts.
function svgIcon(paths, circles = []) {
  const svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
  svg.setAttribute("viewBox", "0 0 24 24");
  svg.setAttribute("aria-hidden", "true");
  svg.classList.add("svg-icon");
  for (const d of paths) {
    const path = document.createElementNS("http://www.w3.org/2000/svg", "path");
    path.setAttribute("d", d);
    svg.append(path);
  }
  for (const [cx, cy, r, filled] of circles) {
    const circle = document.createElementNS("http://www.w3.org/2000/svg", "circle");
    circle.setAttribute("cx", cx); circle.setAttribute("cy", cy);
    circle.setAttribute("r", r);
    if (filled) circle.classList.add("filled");
    svg.append(circle);
  }
  return svg;
}
// Subheading beneath the Inspect header, as text never a
// badge at the left, with Back/Forward arrows pinned to the
// far right edge of the card on the same row.
function historyRow(subheading) {
  const row = element("div", undefined, "history-row");
  if (subheading) row.append(element("strong", subheading));
  const arrows = element("div", undefined, "history-arrows");
  const back = element("button", undefined, "history-arrow");
  back.type = "button";
  back.append(svgIcon(["M20 12 H5", "M11 5 L4 12 L11 19"]));
  back.title = "Back";
  back.setAttribute("aria-label", "Back");
  back.disabled = state.inspectHistory.back.length === 0;
  back.addEventListener("click", historyBack);
  const forward = element("button", undefined, "history-arrow");
  forward.type = "button";
  forward.append(svgIcon(["M4 12 H19", "M13 5 L20 12 L13 19"]));
  forward.title = "Forward";
  forward.setAttribute("aria-label", "Forward");
  forward.disabled = state.inspectHistory.forward.length === 0;
  forward.addEventListener("click", historyForward);
  arrows.append(back, forward);
  row.append(arrows);
  return row;
}
function selectMarker(index, reveal = true) {
  if (!state.markers[index]) return;
  navigateTo({ pick: { type: "marker", index }, inspectEntity: null });
  if (reveal) $("markers-section").open = true;
  renderMarkers();
  renderObjectData();
  renderObjectList();
  scheduleDraw();
}
function removeMarker(index) {
  const next = state.markers.filter((_, other) => other !== index);
  if (!saveMarkers(next)) return;
  const fixMarkerPick = (nav) => {
    if (nav?.pick?.type !== "marker") return nav;
    if (nav.pick.index === index) return { pick: null, inspectEntity: null };
    if (nav.pick.index > index) nav.pick.index -= 1;
    return nav;
  };
  state.inspectHistory.back = state.inspectHistory.back.map(fixMarkerPick);
  state.inspectHistory.forward = state.inspectHistory.forward.map(fixMarkerPick);
  if (state.pick?.type === "marker") {
    if (state.pick.index === index) state.pick = null;
    else if (state.pick.index > index) state.pick.index -= 1;
  }
  renderMarkers();
  renderObjectData();
  scheduleDraw();
}
function coordinatesText(position) {
  return position.map((value) => value.toFixed(1)).join(" ");
}
function copyCoordinates(position) {
  if (navigator.clipboard) navigator.clipboard.writeText(coordinatesText(position));
}
function element(tag, text, className) {
  const node = document.createElement(tag);
  if (text !== undefined) node.textContent = text;
  if (className) node.className = className;
  return node;
}
function visitedCheckbox(key) {
  const label = element("label");
  const input = document.createElement("input");
  input.type = "checkbox"; input.checked = state.visited.has(key);
  input.addEventListener("change", () => {
    if (input.checked) state.visited.add(key); else state.visited.delete(key);
    saveVisited(); scheduleDraw();
  });
  label.append(input, document.createTextNode(" Visited and Collected"));
  return label;
}
function copyButton(position) {
  const button = element("button", "Copy Coordinates");
  button.type = "button";
  button.addEventListener("click", () => copyCoordinates(position));
  return button;
}
async function loadEntityProperties(entity) {
  if (state.entityProperties.has(entity)) return state.entityProperties.get(entity);
  try {
    const data = await fetchJson(`api/entity?entity=${entity}`);
    const properties = data && typeof data.properties === "object" ? data.properties : {};
    state.entityProperties.set(entity, properties);
    return properties;
  } catch {
    state.entityProperties.set(entity, {});
    return {};
  }
}
function renderTechnicalDetails(container, entity) {
  const details = element("details", undefined, "technical-details");
  details.append(element("summary", "Technical Details"));
  const body = element("div");
  body.append(element("div", "Loading…", "note"));
  details.append(body);
  container.append(details);
  loadEntityProperties(entity).then((properties) => {
    if (!details.isConnected) return;
    body.textContent = "";
    const type = state.meta.types[entity];
    const variants = state.meta.groups.find((group) => group.ids.includes(entity))?.ids || [entity];
    if (variants.length > 1) {
      const label = element("label", "Object Variant ");
      const select = document.createElement("select");
      variants.forEach((variant, index) => {
        const option = element("option", `Variant ${index + 1}`);
        option.value = String(variant);
        option.selected = variant === entity;
        select.append(option);
      });
      select.addEventListener("change", () => {
        state.inspectEntity = Number(select.value);
        renderObjectData(); renderObjectList(); scheduleDraw();
      });
      label.append(select); body.append(label);
    }
    body.append(element("strong", entityName(entity)));
    const pickupable = element("div", `Pickupable: ${type.pickupable}`);
    pickupable.title = "The game's default for this object. Scripts, containment and inventory room can change whether pickup succeeds.";
    body.append(pickupable);
    const entries = Object.entries(properties)
      .filter(([, value]) => typeof value !== "string" || value.trim() !== "");
    if (!entries.length) body.append(element("div", "No additional properties.", "note"));
    else {
      const grid = element("div", undefined, "stat-grid");
      for (const [key, value] of entries) {
        let label = key;
        if (key.includes("WaterParkCreatureData · ")) label = key.split(" · ").at(-1);
        else label = key.replace("FleeOnDamage · ", "Escape, ")
          .replace("DropTool · Bleeder damage", "Damage to attached bleeders");
        const keyNode = element("div", label.replaceAll(" · ", ", "));
        keyNode.title = key.replaceAll(" · ", ", ");
        grid.append(keyNode, element("div", String(value)));
      }
      body.append(grid);
    }
    const site = state.sites.find((candidate) => candidate.prefab === type.prefab);
    if (site?.properties) {
      for (const [key, value] of Object.entries(site.properties)) {
        body.append(element("div", `${key.replaceAll(" · ", ", ")}: ${value}`));
      }
    }
  });
}
// Every placement of the entity's display-name group, matching
// the type-row count, virtualised with no cap: only rows near
// the scroll position exist in the DOM.
function entityPlacements(entity) {
  const group = state.meta.groups.find((g) => g.ids.includes(entity));
  const ids = group ? group.ids : [entity];
  const indices = ids.flatMap((id) => state.byEntity.get(id) || [])
    .sort((a, b) => a - b);
  const wrapper = element("div");
  wrapper.append(element("strong", `Placements (${indices.length})`));
  if (!indices.length) {
    wrapper.append(element("div", "No placements.", "note"));
    return wrapper;
  }
  const rowHeight = 92;
  const list = element("div", undefined, "placement-list");
  const inner = element("div", undefined, "placement-inner");
  inner.style.height = `${indices.length * rowHeight}px`;
  list.append(inner);
  const renderWindow = () => {
    const start = Math.max(0, Math.floor(list.scrollTop / rowHeight) - 4);
    const end = Math.min(indices.length,
      Math.ceil((list.scrollTop + list.clientHeight) / rowHeight) + 4);
    inner.textContent = "";
    for (let row = start; row < end; row++) {
      const index = indices[row];
      const object = state.objects[index];
      const node = element("div", undefined, "placement-row");
      node.style.top = `${row * rowHeight}px`;
      node.style.height = `${rowHeight}px`;
      const coords = element("button",
        `X ${object.x.toFixed(1)}, Y ${object.y.toFixed(1)}, Z ${object.z.toFixed(1)}`,
        "placement-coords");
      coords.type = "button";
      coords.addEventListener("click", () => {
        navigateTo({ pick: { type: "object", index }, inspectEntity: object.entity });
        renderObjectData(); renderObjectList(); scheduleDraw();
      });
      const depth = element("div",
        `${object.y > 0 ? "Elevation" : "Depth"}: ${Math.abs(object.y).toFixed(1)} m`);
      const actions = element("div", undefined, "button-row");
      actions.append(copyButton([object.x, object.y, object.z]),
        visitedCheckbox(`object:${index}`));
      node.append(coords, depth, actions);
      inner.append(node);
    }
  };
  list.addEventListener("scroll", renderWindow);
  wrapper.append(list);
  requestAnimationFrame(renderWindow);
  return wrapper;
}
function renderObjectData() {
  const container = $("object-data");
  container.textContent = "";
  if (state.pick?.type === "marker") {
    const index = state.pick.index;
    const marker = state.markers[index];
    if (!marker) {
      container.append(historyRow(), element("div", "Select a marker to inspect it."));
      return;
    }
    container.append(historyRow("Marker Data"), element("h3", marker.name));
    const nameRow = element("div", undefined, "marker-edit-row");
    const nameInput = document.createElement("input");
    nameInput.type = "text"; nameInput.value = marker.name; nameInput.maxLength = MAX_MARKER_NAME;
    nameInput.setAttribute("aria-label", "Marker name");
    nameInput.addEventListener("change", () => {
      const renamed = validMarker({ ...marker, name: nameInput.value });
      if (!renamed) { nameInput.value = marker.name; return; }
      const next = [...state.markers]; next[index] = renamed;
      if (saveMarkers(next)) { renderMarkers(); renderObjectData(); scheduleDraw(); }
    });
    nameRow.append(nameInput);
    const colourLabel = element("label", "Colour ");
    const colourInput = document.createElement("input");
    colourInput.type = "color"; colourInput.value = marker.colour;
    colourInput.addEventListener("input", () => {
      const next = [...state.markers];
      next[index] = { ...state.markers[index], colour: colourInput.value };
      if (saveMarkers(next)) { renderMarkers(); scheduleDraw(); }
    });
    colourLabel.append(colourInput);
    nameRow.append(colourLabel);
    container.append(nameRow);
    const coordinates = element("div", undefined, "coordinate-row");
    const axes = [["X", "x"], ...(marker.y === null ? [] : [["Y", "y"]]), ["Z", "z"]];
    for (const [labelText, axis] of axes) {
      const label = element("label", `${labelText} `);
      const input = document.createElement("input");
      input.type = "number"; input.step = "1"; input.value = String(marker[axis]);
      input.addEventListener("change", () => {
        const value = Number(input.value);
        if (!Number.isFinite(value)) { input.value = String(marker[axis]); return; }
        const next = [...state.markers];
        next[index] = { ...state.markers[index], [axis]: value };
        if (saveMarkers(next)) { renderObjectData(); scheduleDraw(); }
      });
      label.append(input); coordinates.append(label);
    }
    container.append(coordinates);
    container.append(element("div", `X ${marker.x.toFixed(1)}, Z ${marker.z.toFixed(1)}`));
    const actions = element("div", undefined, "button-row");
    actions.append(copyButton([marker.x, marker.y || 0, marker.z]));
    const remove = element("button", "Remove", "danger");
    remove.type = "button";
    remove.addEventListener("click", () => removeMarker(index));
    actions.append(remove);
    container.append(actions);
    return;
  }
  if (state.pick?.type === "site") {
    const site = state.sites[state.pick.index];
    if (!site) {
      container.append(historyRow(), element("div", "Select a marker to inspect it."));
      return;
    }
    container.append(historyRow("Object Data"), element("h3", siteName(site)));
    container.append(element("div",
      `X ${site.position_xyz[0].toFixed(1)}, Y ${site.position_xyz[1].toFixed(1)}, Z ${site.position_xyz[2].toFixed(1)}`));
    container.append(visitedCheckbox(siteVisitKey(site)), copyButton(site.position_xyz));
    const details = element("details", undefined, "technical-details");
    details.append(element("summary", "Technical Details"));
    details.append(element("strong", siteName(site)));
    for (const [key, value] of Object.entries(site.properties || {})) {
      details.append(element("div", `${key.replaceAll(" · ", ", ")}: ${value}`));
    }
    container.append(details);
    return;
  }
  if (!state.pick && state.inspectEntity === null) {
    container.append(historyRow(), element("div", "Select a marker to inspect it."));
    return;
  }
  if (state.pick?.type === "object") {
    const object = state.objects[state.pick.index];
    container.append(historyRow("Object Data"),
      element("h3", entityName(object.entity)));
    container.append(element("div",
      `X ${object.x.toFixed(1)}, Y ${object.y.toFixed(1)}, Z ${object.z.toFixed(1)}`));
    container.append(visitedCheckbox(`object:${state.pick.index}`),
      copyButton([object.x, object.y, object.z]));
  } else if (state.pick?.type === "slot") {
    const slot = state.slots[state.pick.index];
    container.append(historyRow("Slot Data"),
      element("h3", "Possible Spawn Slot"));
    container.append(element("div", biomeLabel(
      state.meta.slot_biomes[String(slot.biome)] || String(slot.biome), slot.biome)));
    const allowed = ["Small", "Medium", "Large", "Tall", "Creature"]
      .filter((_, index) => slot.mask & (1 << index)).join(", ");
    container.append(element("div", `Allowed Types: ${allowed}, Density ${slot.density.toFixed(3)}`));
    container.append(element("div",
      `X ${slot.x.toFixed(1)}, Y ${slot.y.toFixed(1)}, Z ${slot.z.toFixed(1)}`));
    container.append(copyButton([slot.x, slot.y, slot.z]));
    container.append(element("hr"));
    const heading = element("strong", "Possible Contents");
    heading.style.color = GOLD;
    container.append(heading);
    container.append(element("span", "Unrestricted, Fresh-World", "badge"));
    const probabilities = slotProbabilities(slot);
    const total = probabilities.reduce((sum, entry) => sum + entry.probability, 0);
    for (const { candidate, probability } of probabilities) {
      if (candidate.count <= 0) continue;
      const name = entityName(candidate.entity);
      const quantity = candidate.count > 1 ? `${name} × ${candidate.count}` : name;
      const button = element("button",
        `${quantity}, Spawn Chance ${(probability * 100).toFixed(1)}%`);
      button.type = "button";
      if (state.inspectEntity === candidate.entity) button.classList.add("selected");
      button.addEventListener("click", () => {
        navigateTo({ pick: null, inspectEntity: candidate.entity });
        renderObjectData(); renderObjectList(); scheduleDraw();
      });
      container.append(button);
    }
    if (total < 0.999) {
      container.append(element("div",
        `Empty, Spawn Chance ${((1 - total) * 100).toFixed(1)}%`, "note"));
    }
  } else if (state.inspectEntity !== null) {
    container.append(historyRow("Object Data"),
      element("h3", entityName(state.inspectEntity)));
    container.append(entityPlacements(state.inspectEntity));
  } else {
    container.append(historyRow());
  }
  if (state.inspectEntity !== null) renderTechnicalDetails(container, state.inspectEntity);
}

const FILTER_HELP = {
  Item: "The object has a pickup component, though scripts may currently prevent pickup.",
  Pickupable: "The object starts out pickupable.",
  Scannable: "Has a matching entry in the game's scanner table. Objects with no known type are omitted.",
  Interactive: "The object can be interacted with by hand.",
  SceneryTechnical: "Scenery and technical objects, from the game's prefab paths and extracted components.",
};
function renderFilters() {
  const list = $("filter-list");
  list.textContent = "";
  for (const filter of state.meta.filters) {
    const label = element("label");
    label.title = FILTER_HELP[filter.key] ||
      "Match this type in the object browser and biome inventory.";
    const input = document.createElement("input");
    input.type = "checkbox";
    input.checked = state.filters.has(filter.key);
    input.addEventListener("change", () => {
      if (input.checked) state.filters.add(filter.key);
      else state.filters.delete(filter.key);
      renderObjectList();
      renderBiome();
      scheduleDraw();
    });
    label.append(input, document.createTextNode(` ${filter.label}`));
    list.append(label);
  }
}
function filteredGroupRow(group) {
  const ids = group.ids.filter(filterMatches);
  if (!ids.length) return null;
  let placed = group.placed, slots = group.slots;
  if (ids.length !== group.ids.length) {
    placed = ids.reduce((sum, entity) => sum + (state.byEntity.get(entity)?.length || 0), 0);
    slots = 0;
    for (const [key, count] of state.slotCountsByBiomeMask) {
      const [biome, mask] = key.split(",").map(Number);
      const candidates = state.meta.candidates[String(biome)] || [];
      if (candidates.some((candidate) => ids.includes(candidate.entity) &&
          (mask & (1 << candidate.slot)) !== 0)) slots += count;
    }
  }
  return { name: group.name, displayName: preferredRowName({ name: group.name, ids }), ids, placed, slots };
}
function categoryElement({ label, colour, ids, rows, open, onToggle, scope }) {
  const wrapper = element("div", undefined, "category");
  const header = element("div", undefined, "category-header");
  const toggle = element("button", undefined, "category-toggle");
  toggle.append(svgIcon([open ? "M5 8 L12 16 L19 8" : "M8 5 L16 12 L8 19"]));
  toggle.type = "button";
  toggle.setAttribute("aria-expanded", String(open));
  toggle.setAttribute("aria-label", `${open ? "Collapse" : "Expand"} ${label}`);
  const name = element("button", label, "category-name");
  name.type = "button";
  name.style.color = colour;
  const hint = scope === "objects"
    ? "Click name to expand or collapse; checkbox shows or hides the whole category"
    : "Click name to expand or collapse; checkbox shows or hides the whole category";
  name.title = `${label}\n${hint}`;
  const checkbox = document.createElement("input");
  checkbox.type = "checkbox";
  checkbox.checked = ids.length > 0 && ids.every((id) => state.visible.has(id));
  checkbox.title = hint;
  checkbox.setAttribute("aria-label", `Show or hide ${label}`);
  const toggleOpen = () => onToggle(!open);
  toggle.addEventListener("click", toggleOpen);
  name.addEventListener("click", toggleOpen);
  checkbox.addEventListener("change", () => {
    for (const id of ids) {
      if (checkbox.checked) state.visible.add(id); else state.visible.delete(id);
    }
    renderObjectList(); renderBiome(); scheduleDraw();
  });
  header.append(toggle, name, checkbox);
  wrapper.append(header);
  if (open) {
    const children = element("div", undefined, "category-children");
    for (const row of rows) children.append(objectRowElement(row));
    wrapper.append(children);
  }
  return wrapper;
}
function objectRowElement(row) {
  const wrapper = element("div", undefined, "object-row");
  const label = `${row.displayName || row.name} (${row.placed}/${row.slots})`;
  const name = element("button", label, "object-name" +
    (row.ids.includes(state.inspectEntity) ? " inspected" : ""));
  name.type = "button";
  name.title = `${label}\nClick name to inspect; checkbox shows or hides on the map`;
  name.addEventListener("click", () => {
    navigateTo({ pick: null, inspectEntity: row.ids[0] });
    renderObjectData(); renderObjectList(); renderBiome(); scheduleDraw();
  });
  const checkbox = document.createElement("input");
  checkbox.type = "checkbox";
  checkbox.checked = row.ids.length > 0 && row.ids.every((id) => state.visible.has(id));
  checkbox.title = "Click name to inspect; checkbox shows or hides on the map";
  checkbox.setAttribute("aria-label", `Show or hide ${row.displayName || row.name}`);
  checkbox.addEventListener("change", () => {
    navigateTo({ pick: state.pick, inspectEntity: row.ids[0] });
    for (const id of row.ids) {
      if (checkbox.checked) state.visible.add(id); else state.visible.delete(id);
    }
    renderObjectData(); renderObjectList(); renderBiome(); scheduleDraw();
  });
  wrapper.append(name, checkbox);
  return wrapper;
}
function renderObjectList() {
  if (!state.meta) return;
  const query = $("search").value.trim().toLowerCase();
  const searching = query.length > 0;
  if (searching && state.searchSavedOpen === null) {
    state.searchSavedOpen = new Map(state.categoryOpen);
  }
  if (!searching && state.searchSavedOpen !== null) {
    state.categoryOpen = state.searchSavedOpen;
    state.searchSavedOpen = null;
  }
  $("expand-objects").disabled = searching;
  $("collapse-objects").disabled = searching;
  const list = $("object-list");
  list.textContent = "";
  let matchingTypes = 0;
  const groupsByKind = new Map();
  for (const group of state.meta.groups) {
    if (!groupsByKind.has(group.kind_index)) groupsByKind.set(group.kind_index, []);
    groupsByKind.get(group.kind_index).push(group);
  }
  state.meta.categories.forEach((category, kindIndex) => {
    const groups = (groupsByKind.get(kindIndex) || [])
      .filter((group) => group.ids.some(filterMatches) &&
        (!searching || group.search.includes(query)));
    if (!groups.length) return;
    matchingTypes += groups.length;
    const rows = groups.map(filteredGroupRow).filter(Boolean);
    const ids = [...new Set((groupsByKind.get(kindIndex) || [])
      .flatMap((group) => group.ids).filter(filterMatches))];
    const open = searching ? true : Boolean(state.categoryOpen.get(category.label));
    list.append(categoryElement({
      label: category.label,
      colour: category.colour,
      ids,
      rows,
      open,
      scope: "objects",
      onToggle: (next) => {
        if (searching) return;
        state.categoryOpen.set(category.label, next);
        renderObjectList();
      },
    }));
  });
  $("match-count").textContent = `${matchingTypes.toLocaleString()} matching object types`;
  renderLegendAndColours();
}
function renderBiome() {
  const container = $("biome-data");
  container.textContent = "";
  if (!state.selectedBiome) {
    container.className = "note";
    container.textContent = "Select a biome.";
    return;
  }
  container.className = "";
  const layer = state.meta.layers[layerIndex()];
  const heading = element("strong", biomeLabel(state.selectedBiome.name, state.selectedBiome.region));
  heading.style.color = layer.region_colours[state.selectedBiome.region] || ACCENT;
  container.append(heading);
  const categories = [...state.selectedBiome.categories]
    .sort((a, b) => state.meta.categories.findIndex((c) => c.label === a.kind) -
      state.meta.categories.findIndex((c) => c.label === b.kind));
  for (const category of categories) {
    const rows = category.rows
      .filter((row) => row.ids.some(filterMatches))
      .map((row) => ({
        name: row.name,
        displayName: preferredRowName(row),
        ids: row.ids.filter(filterMatches),
        placed: row.placed,
        slots: row.slots,
      }));
    if (!rows.length) continue;
    const ids = [...new Set(rows.flatMap((row) => row.ids))];
    const open = state.biomeCategoryOpen.has(category.kind)
      ? state.biomeCategoryOpen.get(category.kind)
      : category.kind !== "Other";
    container.append(categoryElement({
      label: category.kind,
      colour: category.colour,
      ids,
      rows,
      open,
      scope: "biome",
      onToggle: (next) => {
        state.biomeCategoryOpen.set(category.kind, next);
        renderBiome();
      },
    }));
  }
}
function renderLegendAndColours() {
  const colours = $("marker-colours");
  colours.textContent = "";
  // Only enabled categories, as on desktop: kinds with a selected
  // type, plus the Lifepod start area while its overlay is on.
  // Brine pools and alien arches are desktop-only exclusions.
  const enabledKinds = new Set(
    [...state.visible].map((entity) => state.meta.types[entity]?.kind_index));
  let any = false;
  state.meta.categories.forEach((category, kindIndex) => {
    if (!enabledKinds.has(kindIndex)) return;
    any = true;
    const row = element("div", category.label, "legend-row");
    row.style.color = category.colour;
    colours.append(row);
  });
  if (state.meta.lifepod_start && $("opt-lifepod").checked) {
    any = true;
    const row = element("div", "Lifepod Possible Start Area", "legend-row");
    row.style.color = "#da7a9e";
    colours.append(row);
  }
  if (!any) colours.append(element("div", "No marker categories enabled.", "note"));
  colours.append(element("div",
    "Dots = Placed Objects, Small Squares = Spawn Slots, Grey = Visited", "note"));
  renderBiomeLegend();
}
function renderBiomeLegend() {
  const legend = $("biome-legend");
  legend.textContent = "";
  const layer = state.meta.layers[layerIndex()];
  layer.regions.forEach((name, index) => {
    const row = element("div", biomeLabel(name, index), "legend-row");
    row.style.color = layer.region_colours[index] || ACCENT;
    legend.append(row);
  });
}
async function selectBiomeAt(x, z) {
  const generation = ++biomeGeneration;
  const layer = state.layer;
  const onlyCurrent = $("opt-current-layer").checked ? 1 : 0;
  try {
    const point = await fetchJson(
      `api/point?x=${x.toFixed(1)}&z=${z.toFixed(1)}&layer=${encodeURIComponent(layer)}&only_current=${onlyCurrent}&inventory=1`);
    if (generation !== biomeGeneration || layer !== state.layer) return null;
    if (!point || typeof point.biome !== "string" ||
        !Number.isInteger(point.region) || !Array.isArray(point.categories)) {
      state.selectedBiome = null;
      state.selectedBiomePoint = [x, z];
    } else {
      state.selectedBiome = {
        name: point.biome, region: point.region, categories: point.categories,
      };
      state.selectedBiomePoint = [x, z];
    }
    loadBiomeHighlight(state.selectedBiome?.region);
    renderBiome();
    scheduleDraw();
    return point;
  } catch {
    if (generation === biomeGeneration) {
      state.selectedBiome = null;
      renderBiome();
      scheduleDraw();
    }
    return null;
  }
}
function updateLayerControls() {
  const index = layerIndex();
  const sliderIndex = Math.min(5, Math.max(1, index));
  $("layer-slider").value = String(sliderIndex);
  $("layer-name").textContent = state.meta.layers[sliderIndex].name;
  renderBiomeLegend();
}
async function setLayer(id) {
  if (!state.meta.layers.some((layer) => layer.id === id)) return;
  state.layer = id;
  updateLayerControls();
  navigateTo({ pick: null, inspectEntity: null });
  state.selectedBiome = null;
  state.selectedBiomePoint = null;
  state.hoverBiomeRegion = null;
  renderObjectData();
  renderBiome();
  renderMarkers();
  await loadLayerImage();
  scheduleDraw();
}
function updateAllSlotsControl() {
  const enabled = $("opt-slots").checked;
  const input = $("opt-all-slots");
  input.disabled = !enabled;
  $("all-slots-row").title = enabled ? "" : "Enable Show Spawn Slots first.";
}
function updateGotoControls() {
  const xText = $("goto-x").value.trim(), zText = $("goto-z").value.trim();
  const valid = xText !== "" && zText !== "" &&
    Number.isFinite(Number(xText)) && Number.isFinite(Number(zText));
  const go = $("goto-button"), clear = $("goto-clear");
  go.disabled = !valid;
  go.title = valid ? "" : "Enter both coordinates first.";
  clear.disabled = !state.gotoMarker;
  clear.title = state.gotoMarker ? "" : "No marker is set. Use Go first.";
}
function goTo() {
  const xText = $("goto-x").value.trim(), zText = $("goto-z").value.trim();
  const x = Number(xText), z = Number(zText);
  if (xText === "" || zText === "" || !Number.isFinite(x) || !Number.isFinite(z)) return;
  state.center = [x, z];
  state.gotoMarker = [x, z];
  state.zoom = 5;
  updateGotoControls();
  scheduleDraw();
}

let drag = null;
const pointers = new Map();
let pinchDistance = 0;
canvas.addEventListener("pointerdown", (event) => {
  pointers.set(event.pointerId, [event.clientX, event.clientY]);
  if (pointers.size === 2) {
    const points = [...pointers.values()];
    pinchDistance = Math.hypot(points[0][0] - points[1][0], points[0][1] - points[1][1]);
    drag = null;
    return;
  }
  if (drag || event.button !== 0 || !event.isPrimary) return;
  drag = { id: event.pointerId, x: event.clientX, y: event.clientY, moved: false };
  try { canvas.setPointerCapture(event.pointerId); } catch {}
});
canvas.addEventListener("pointermove", (event) => {
  if (pointers.has(event.pointerId)) pointers.set(event.pointerId, [event.clientX, event.clientY]);
  if (pointers.size === 2) {
    const points = [...pointers.values()];
    const distance = Math.hypot(points[0][0] - points[1][0], points[0][1] - points[1][1]);
    if (pinchDistance > 0) {
      state.zoom = Math.min(150, Math.max(0.4, state.zoom * distance / pinchDistance));
    }
    pinchDistance = distance;
    scheduleDraw();
    return;
  }
  if (drag && event.pointerId === drag.id) {
    const dx = event.clientX - drag.x, dy = event.clientY - drag.y;
    if (Math.abs(dx) + Math.abs(dy) > 3) drag.moved = true;
    if (drag.moved) {
      state.hoverBiomeRegion = null;
      updateScale();
      state.center[0] -= dx / state.scale;
      state.center[1] += dy / state.scale;
      drag.x = event.clientX; drag.y = event.clientY;
      scheduleDraw();
      return;
    }
  }
  const rect = canvas.getBoundingClientRect();
  const [x, z] = screenToWorld(event.clientX - rect.left, event.clientY - rect.top);
  updateReadout(x, z);
});
function nearestPick(px, py) {
  updateScale();
  // Share the cached selection with drawing. This previously
  // referenced a suppressed-objects set that only existed inside
  // the draw function, so every click threw before selecting.
  const data = selectionData();
  let nearest = null;
  const consider = (distanceSquared, pick, limit, tieWins = false) => {
    if (distanceSquared < limit &&
        (!nearest || distanceSquared < nearest.distance ||
          tieWins && distanceSquared <= nearest.distance)) {
      nearest = { distance: distanceSquared, pick };
    }
  };
  for (const index of gridCandidatesAround(data.siteGrid, px, py, 10)) {
    const site = state.sites[index];
    const [sx, sy] = worldToScreen(site.position_xyz[0], site.position_xyz[2]);
    consider((px - sx) ** 2 + (py - sy) ** 2, { type: "site", index }, 100);
  }
  const objectSelection = stableSelection(data, "object", data.objectIndices,
    (index) => [state.objects[index].x, state.objects[index].z]);
  const slotSelection = stableSelection(data, "slot", data.slotIndices,
    (index) => [state.slots[index].x, state.slots[index].z]);
  for (const index of gridCandidatesAround(objectSelection.grid, px, py, 10)) {
    if (data.suppressed.has(index)) continue;
    const object = state.objects[index];
    const [sx, sy] = worldToScreen(object.x, object.z);
    consider((px - sx) ** 2 + (py - sy) ** 2, { type: "object", index }, 100);
  }
  for (const index of gridCandidatesAround(slotSelection.grid, px, py, 10)) {
    const slot = state.slots[index];
    const [sx, sy] = worldToScreen(slot.x, slot.z);
    consider((px - sx) ** 2 + (py - sy) ** 2, { type: "slot", index }, 100);
  }
  if ($("opt-markers").checked) {
    state.markers.forEach((marker, index) => {
      const [sx, sy] = worldToScreen(marker.x, marker.z);
      const distance = Math.min((px - sx) ** 2 + (py - sy) ** 2,
        (px - sx) ** 2 + (py - (sy - 10)) ** 2);
      consider(distance, { type: "marker", index }, 144, true);
    });
  }
  return nearest?.pick || null;
}
canvas.addEventListener("pointerup", async (event) => {
  pointers.delete(event.pointerId);
  if (!drag || event.pointerId !== drag.id) return;
  const wasDrag = drag.moved;
  drag = null;
  if (wasDrag || event.button !== 0) return;
  const rect = canvas.getBoundingClientRect();
  const px = event.clientX - rect.left, py = event.clientY - rect.top;
  const [x, z] = screenToWorld(px, py);
  if (state.placingScanner) {
    state.placingScanner = false;
    renderScanners();
    const point = await fetchJson(
      `api/point?x=${x.toFixed(1)}&z=${z.toFixed(1)}&layer=${encodeURIComponent(state.layer)}&only_current=${$("opt-current-layer").checked ? 1 : 0}`)
      .catch(() => null);
    state.scanners.push({
      x, y: Number.isFinite(point?.height) ? point.height : 0, z, range: 0, speed: 0,
    });
    saveScanners(); renderScanners(); updateScannerCount(); scheduleDraw();
    return;
  }
  if (state.placingMarker) {
    state.placingMarker = false;
    if (state.markers.length >= MAX_MARKERS) {
      setStatus(`Marker limit reached (${MAX_MARKERS})`);
      renderMarkers(); scheduleDraw();
      return;
    }
    const marker = validMarker({
      name: `Marker ${state.markers.length + 1}`, x, z, colour: DEFAULT_MARKER_COLOUR,
    });
    if (marker && saveMarkers([...state.markers, marker])) {
      selectMarker(state.markers.length - 1, true);
    } else {
      renderMarkers(); scheduleDraw();
    }
    return;
  }
  const pick = nearestPick(px, py);
  navigateTo({
    pick,
    inspectEntity: pick?.type === "object"
      ? state.objects[pick.index].entity
      : null,
  });
  if (state.pick?.type === "marker") $("markers-section").open = true;
  renderMarkers();
  renderObjectData();
  renderObjectList();
  await selectBiomeAt(x, z);
  scheduleDraw();
});
for (const type of ["pointercancel", "lostpointercapture"]) {
  canvas.addEventListener(type, (event) => {
    pointers.delete(event.pointerId);
    if (drag && event.pointerId === drag.id) drag = null;
  });
}
canvas.addEventListener("pointerleave", () => {
  if (drag) return;
  readoutGeneration += 1;
  clearTimeout(readoutTimer);
  state.hoverBiomeRegion = null;
  $("readout").hidden = true;
  scheduleDraw();
});
canvas.addEventListener("wheel", (event) => {
  event.preventDefault();
  const rect = canvas.getBoundingClientRect();
  const px = event.clientX - rect.left, py = event.clientY - rect.top;
  updateScale();
  const [beforeX, beforeZ] = screenToWorld(px, py);
  const unit = event.deltaMode === 1 ? 33 : event.deltaMode === 2 ? canvas.clientHeight : 1;
  const delta = Math.max(-1000, Math.min(1000, event.deltaY * unit));
  const speed = event.ctrlKey ? 0.01 : 0.002;
  state.zoom = Math.min(150, Math.max(0.4, state.zoom * Math.exp(-delta * speed)));
  updateScale();
  const [afterX, afterZ] = screenToWorld(px, py);
  state.center[0] += beforeX - afterX;
  state.center[1] += beforeZ - afterZ;
  scheduleDraw();
}, { passive: false });

let readoutTimer = null;
function updateReadout(x, z) {
  const generation = ++readoutGeneration;
  const layer = state.layer;
  const readout = $("readout");
  readout.hidden = false;
  readout.textContent = `X ${Math.round(x)}, Z ${Math.round(z)}`;
  clearTimeout(readoutTimer);
  readoutTimer = setTimeout(async () => {
    try {
      const point = await fetchJson(
        `api/point?x=${x.toFixed(1)}&z=${z.toFixed(1)}&layer=${encodeURIComponent(layer)}&only_current=${$("opt-current-layer").checked ? 1 : 0}`);
      if (generation !== readoutGeneration || layer !== state.layer) return;
      const regionCount = state.meta.layers[layerIndex()]?.regions.length || 0;
      state.hoverBiomeRegion = Number.isInteger(point?.region) &&
        point.region >= 0 && point.region < regionCount ? point.region : null;
      loadBiomeHighlight(state.hoverBiomeRegion);
      scheduleDraw();
      if (!point || (point.height !== null && !Number.isFinite(point.height))) return;
      const depth = point.height === null ? "" :
        point.height > 0 ? `\nElevation - ${Math.round(point.height)}M`
          : `\nDepth - ${Math.round(-point.height)}M`;
      const biome = typeof point.biome === "string" && point.biome
        ? `\n${biomeLabel(point.biome, point.region)}` : "";
      readout.textContent = `X ${Math.round(x)}, Z ${Math.round(z)}${depth}${biome}`;
    } catch {}
  }, 160);
}

async function init() {
  try {
    setStatus("Loading imported map data…");
    state.meta = validMeta(await fetchJson("api/meta.json"));
    $("game-title").textContent = `Atlas Map – ${state.meta.game}`;
    document.title = `Atlas Map – ${state.meta.game}`;
    const [objectsBuffer, slotsBuffer, sites, overlays] = await Promise.all([
      fetch("api/objects.bin").then((response) => {
        if (!response.ok) throw new Error(`objects: ${response.status}`);
        return response.arrayBuffer();
      }),
      fetch("api/slots.bin").then((response) => {
        if (!response.ok) throw new Error(`slots: ${response.status}`);
        return response.arrayBuffer();
      }),
      fetchJson("api/sites.json").catch(() => null),
      fetchJson("api/overlays.json").catch(() => null),
    ]);
    const objectView = new DataView(objectsBuffer);
    if (objectView.byteLength % 24 !== 0) throw new Error("Truncated objects");
    for (let offset = 0; offset + 24 <= objectView.byteLength; offset += 24) {
      const object = {
        x: objectView.getFloat32(offset, true),
        y: objectView.getFloat32(offset + 4, true),
        z: objectView.getFloat32(offset + 8, true),
        entity: objectView.getUint32(offset + 12, true),
        source: objectView.getUint32(offset + 16, true),
        layer: objectView.getUint32(offset + 20, true),
      };
      if (![object.x, object.y, object.z].every(Number.isFinite) ||
          object.entity >= state.meta.types.length ||
          object.source >= state.meta.sources.length ||
          object.layer >= state.meta.layers.length) continue;
      const index = state.objects.length;
      state.objects.push(object);
      if (!state.byEntity.has(object.entity)) state.byEntity.set(object.entity, []);
      state.byEntity.get(object.entity).push(index);
    }
    const slotView = new DataView(slotsBuffer);
    if (slotView.byteLength % 36 !== 0) throw new Error("Truncated spawn slots");
    for (let offset = 0; offset + 36 <= slotView.byteLength; offset += 36) {
      const slot = {
        x: slotView.getFloat32(offset, true),
        y: slotView.getFloat32(offset + 4, true),
        z: slotView.getFloat32(offset + 8, true),
        biome: slotView.getUint32(offset + 12, true),
        mask: slotView.getUint32(offset + 16, true),
        density: slotView.getFloat32(offset + 20, true),
        source: slotView.getUint32(offset + 24, true),
        layer: slotView.getUint32(offset + 28, true),
        index: slotView.getUint32(offset + 32, true),
      };
      if ([slot.x, slot.y, slot.z, slot.density].every(Number.isFinite) &&
          slot.source < state.meta.sources.length &&
          slot.layer < state.meta.layers.length &&
          slot.index === state.slots.length) state.slots.push(slot);
    }
    for (const slot of state.slots) {
      if (slot.density <= 0) continue;
      const key = `${slot.biome},${slot.mask}`;
      state.slotCountsByBiomeMask.set(key,
        (state.slotCountsByBiomeMask.get(key) || 0) + 1);
    }
    state.sites = (sites && Array.isArray(sites.sites) ? sites.sites : []).filter(validSite);
    const positionsByPrefab = new Map();
    state.objects.forEach((object, index) => {
      const prefab = state.meta.types[object.entity].prefab;
      if (!positionsByPrefab.has(prefab)) positionsByPrefab.set(prefab, []);
      positionsByPrefab.get(prefab).push(index);
    });
    for (const site of state.sites) {
      if (site.id?.startsWith("object:")) {
        const index = Number(site.id.slice("object:".length));
        if (Number.isInteger(index) && state.objects[index]) {
          site.linkedObject = index;
          site.visitKey = site.id;
          state.siteLinkedObjects.add(index);
        }
        continue;
      }
      const linked = (positionsByPrefab.get(site.prefab) || []).find((index) => {
        const object = state.objects[index];
        return Math.abs(object.x - site.position_xyz[0]) < 0.02 &&
          Math.abs(object.y - site.position_xyz[1]) < 0.02 &&
          Math.abs(object.z - site.position_xyz[2]) < 0.02;
      });
      if (linked !== undefined) {
        site.linkedObject = linked;
        site.visitKey = `object:${linked}`;
        state.siteLinkedObjects.add(linked);
      }
    }
    try {
      const view = JSON.parse(localStorage.getItem(VIEW_STORAGE_KEY) || "null");
      if (view && state.meta.layers.some((layer) => layer.id === view.layer)) {
        state.layer = view.layer === "land" ? "surface" : view.layer;
        if (Array.isArray(view.center) && view.center.every(Number.isFinite)) {
          state.center = view.center;
        }
        if (Number.isFinite(view.zoom)) {
          state.zoom = Math.min(150, Math.max(0.4, view.zoom));
        } else if (Number.isFinite(view.scale) && canvas.clientWidth && canvas.clientHeight) {
          const base = Math.min(canvas.clientWidth, canvas.clientHeight) / state.meta.world_size;
          state.zoom = Math.min(150, Math.max(0.4, view.scale / base));
        }
        if (Array.isArray(view.visible)) {
          state.visible = new Set(view.visible.filter((entity) =>
            Number.isInteger(entity) && entity >= 0 && entity < state.meta.types.length));
        }
        if (["1024", "2048", "4096"].includes(view.resolution)) {
          $("layer-resolution").value = view.resolution;
        }
        if (typeof view.trimMapEdge === "boolean") {
          $("opt-trim-map-edge").checked = view.trimMapEdge;
        }
        if (typeof view.terrainLod === "boolean") {
          $("opt-terrain-lod").checked = view.terrainLod;
        }
        if (typeof view.compass === "boolean") {
          $("opt-compass").checked = view.compass;
        }
        if (typeof view.scaleBar === "boolean") {
          $("opt-scale-bar").checked = view.scaleBar;
        }
      }
    } catch {}
    updateLayerControls();
    updateTerrainLodControl();
    updateAllSlotsControl();
    updateGotoControls();
    renderFilters();
    renderObjectList();
    renderMarkers();
    renderBiome();
    renderObjectData();
    renderLegendAndColours();
    applyOverlays(overlays);
    if (await loadLayerImage() && !sites) {
      setStatus("Sites unavailable");
    }
    scheduleDraw();
  } catch (error) {
    setStatus(`Could not load map data: ${error.message}`);
  }
}

$("layer-slider").addEventListener("input", (event) => {
  const layer = state.meta?.layers[Number(event.target.value)];
  if (layer) setLayer(layer.id);
});
for (const id of ["layer-resolution", "opt-floating-island", "opt-trim-map-edge"]) {
  $(id).addEventListener("change", () => { loadLayerImage(); scheduleSaveView(); });
}
$("mode-biome").addEventListener("change", () => {
  if ($("mode-biome").checked) $("mode-colour-depth").checked = false;
  updateDepthLegend();
  loadLayerImage();
  scheduleSaveView();
});
$("mode-depth").addEventListener("change", () => {
  updateDepthLegend();
  loadLayerImage();
  scheduleSaveView();
});
$("mode-colour-depth").addEventListener("change", () => {
  if ($("mode-colour-depth").checked) {
    $("mode-biome").checked = false;
    $("mode-depth").checked = true;
  }
  updateDepthLegend();
  loadLayerImage();
  scheduleSaveView();
});
$("opt-terrain-lod").addEventListener("change", () => {
  updateTerrainLodControl();
  loadLayerImage();
  loadBiomeHighlights();
  scheduleSaveView();
});
updateTerrainLodControl();
// Panels hide by dragging their inner edge fully outward past
// their minimum width and reopen from the edge arrow tab,
// matching the desktop map; there are no toolbar toggles.
function hideablePanel(panelId, handleId, tabId, side, minWidth, maxWidth) {
  const panel = $(panelId), handle = $(handleId), tab = $(tabId);
  let restoreWidth = null;
  const visible = () => window.innerWidth <= 900 && side === "right"
    ? panel.classList.contains("shown")
    : !panel.classList.contains("hidden");
  const syncTab = () => { tab.hidden = visible(); };
  const hide = () => {
    panel.classList.add("hidden");
    panel.classList.remove("shown");
    syncTab();
    scheduleDraw();
  };
  tab.addEventListener("click", () => {
    panel.classList.remove("hidden");
    if (window.innerWidth <= 900 && side === "right") panel.classList.add("shown");
    if (restoreWidth) panel.style.width = `${restoreWidth}px`;
    syncTab();
    scheduleDraw();
  });
  handle.addEventListener("pointerdown", (event) => {
    event.preventDefault();
    handle.setPointerCapture(event.pointerId);
    handle.classList.add("dragging");
    const startX = event.clientX;
    const startWidth = panel.getBoundingClientRect().width;
    restoreWidth = startWidth;
    const move = (moveEvent) => {
      const delta = side === "left"
        ? moveEvent.clientX - startX
        : startX - moveEvent.clientX;
      const raw = startWidth + delta;
      if (raw < minWidth - 72) {
        cleanup();
        hide();
        return;
      }
      panel.style.width = `${Math.min(maxWidth, Math.max(minWidth, raw))}px`;
      scheduleDraw();
    };
    const cleanup = () => {
      handle.classList.remove("dragging");
      handle.removeEventListener("pointermove", move);
      handle.removeEventListener("pointerup", up);
      handle.removeEventListener("pointercancel", up);
    };
    const up = () => {
      cleanup();
      restoreWidth = panel.getBoundingClientRect().width;
      scheduleDraw();
    };
    handle.addEventListener("pointermove", move);
    handle.addEventListener("pointerup", up);
    handle.addEventListener("pointercancel", up);
  });
  window.addEventListener("resize", syncTab);
  syncTab();
}
hideablePanel("panel", "panel-drag", "edge-tab-display", "left", 176, 520);
// Floating legend buttons: click opens that legend's existing
// content in the panel above the pill, click again (or Escape)
// closes it, mirroring desktop.
let openLegend = null;
function setLegend(panel) {
  openLegend = openLegend === panel ? null : panel;
  $("legend-panel").hidden = openLegend === null;
  $("legend-title").textContent =
    openLegend === "biome" ? "Biome Legend" : "Marker Colours";
  $("biome-legend").hidden = openLegend !== "biome";
  $("marker-colours").hidden = openLegend !== "marker";
  $("legend-biome").setAttribute("aria-pressed", String(openLegend === "biome"));
  $("legend-marker").setAttribute("aria-pressed", String(openLegend === "marker"));
}
$("legend-biome").addEventListener("click", () => setLegend("biome"));
$("legend-marker").addEventListener("click", () => setLegend("marker"));
document.addEventListener("keydown", (event) => {
  if (event.key === "Escape" && openLegend !== null) setLegend(openLegend);
});
$("fit-map").addEventListener("click", () => {
  state.center = [0, 0];
  state.zoom = 1;
  scheduleDraw();
});
hideablePanel("info-panel", "info-drag", "edge-tab-info", "right", 216, 540);
$("clear-filters").addEventListener("click", () => {
  state.filters.clear();
  renderFilters(); renderObjectList(); renderBiome(); scheduleDraw();
});
$("clear-selection").addEventListener("click", () => {
  state.visible.clear();
  state.selectedBiome = null;
  state.selectedBiomePoint = null;
  state.hoverBiomeRegion = null;
  navigateTo({ pick: null, inspectEntity: null });
  renderObjectList(); renderBiome(); renderObjectData(); renderMarkers(); scheduleDraw();
});
$("expand-objects").addEventListener("click", () => {
  for (const category of state.meta.categories) state.categoryOpen.set(category.label, true);
  renderObjectList();
});
$("collapse-objects").addEventListener("click", () => {
  for (const category of state.meta.categories) state.categoryOpen.set(category.label, false);
  renderObjectList();
});
$("search").addEventListener("input", renderObjectList);
$("opt-borders").addEventListener("change", () => {
  if ($("opt-borders").checked) {
    // Cycling the toggle retries a layer that previously failed.
    if (state.bordersByLayer.get(state.layer) === null) {
      state.bordersByLayer.delete(state.layer);
    }
    void ensureBorders();
  } else if ($("status").textContent === "Biome borders unavailable") {
    setStatus("");
  }
  scheduleDraw();
});
for (const id of ["opt-grid", "opt-grid-batch",
                  "opt-grid-coordinate", "opt-grid-chunk",
                  "opt-grid-import-tile", "opt-grid-cave-batch",
                  "opt-grid-height-slice", "opt-grid-scanner-coverage",
                  "opt-grid-spawn-density", "opt-grid-world-edge",
                  "opt-objects", "opt-markers",
                  "opt-group-dense", "opt-compass", "opt-scale-bar",
                  "opt-crater", "opt-radiation",
                  "opt-explosion", "opt-treaders", "opt-grazing",
                  "opt-lifepod", "opt-vehicle", "opt-scanner"]) {
  $(id).addEventListener("change", () => {
    $("radiation-controls").hidden = !$("opt-radiation").checked;
    if (id === "opt-lifepod") renderLegendAndColours();
    if (id === "opt-compass" || id === "opt-scale-bar") scheduleSaveView();
    scheduleDraw();
  });
}
$("opt-slots").addEventListener("change", () => {
  updateAllSlotsControl();
  scheduleDraw();
});
$("opt-all-slots").addEventListener("change", scheduleDraw);
$("opt-biome-highlights").addEventListener("change", () => {
  if ($("opt-biome-highlights").checked) loadBiomeHighlights();
  scheduleDraw();
});
$("layer-resolution").addEventListener("change", () => {
  loadBiomeHighlights();
  scheduleDraw();
  scheduleSaveView();
});
$("opt-current-layer").addEventListener("change", () => {
  navigateTo({ pick: null, inspectEntity: null });
  state.selectedBiome = null;
  state.selectedBiomePoint = null;
  state.hoverBiomeRegion = null;
  renderObjectData(); renderMarkers(); renderBiome();
  scheduleDraw();
});
$("opt-aurora").addEventListener("change", () => {
  updateAuroraControls();
  scheduleDraw();
});
$("goto-button").addEventListener("click", goTo);
$("goto-clear").addEventListener("click", () => {
  state.gotoMarker = null;
  updateGotoControls();
  scheduleDraw();
});
for (const id of ["goto-x", "goto-z"]) {
  $(id).addEventListener("input", updateGotoControls);
  $(id).addEventListener("keydown", (event) => {
    if (event.key === "Enter" && !$("goto-button").disabled) goTo();
  });
}
$("add-marker").addEventListener("click", () => {
  state.placingMarker = !state.placingMarker;
  if (state.placingMarker) $("opt-markers").checked = true;
  renderMarkers();
  scheduleDraw();
});
$("radiation-radius").addEventListener("input", (event) => {
  $("radiation-value").textContent = `${Math.round(Number(event.target.value))} m`;
  scheduleDraw();
});
for (const [id, key] of [["radiation-initial", "start_radius"],
                         ["radiation-maximum", "max_radius"]]) {
  $(id).addEventListener("click", () => {
    const slider = $("radiation-radius");
    slider.value = String(state.overlays.hazards.radiation[key]);
    slider.dispatchEvent(new Event("input"));
  });
}
$("radiation-cleared").addEventListener("click", () => {
  const slider = $("radiation-radius");
  slider.value = "0";
  slider.dispatchEvent(new Event("input"));
});
$("aurora-before").addEventListener("click", () => {
  state.auroraExploded = false; updateAuroraControls(); scheduleDraw();
});
$("aurora-after").addEventListener("click", () => {
  state.auroraExploded = true; updateAuroraControls(); scheduleDraw();
});
$("place-scanner").addEventListener("click", () => {
  state.placingScanner = true;
  renderScanners();
});
$("cancel-scanner").addEventListener("click", () => {
  state.placingScanner = false;
  renderScanners();
});
$("remove-scanners").addEventListener("click", () => {
  if (!confirm(`Remove all ${state.scanners.length} placed scanners? This cannot be undone.`)) return;
  state.scanners = [];
  saveScanners(); renderScanners(); updateScannerCount(); scheduleDraw();
});
function scannerTargetLabel(target) {
  return state.preferIds ? target.preferred : target.name;
}
function renderScannerTargets() {
  const datalist = $("scanner-targets");
  if (!datalist) return;
  datalist.textContent = "";
  for (const target of state.scannerTargets) {
    const option = document.createElement("option");
    option.value = scannerTargetLabel(target);
    option.label = state.preferIds ? target.name : target.tech;
    option.dataset.tech = target.tech;
    datalist.append(option);
  }
}
function scannerTargetMatches(query) {
  const needle = query.trim().toLowerCase();
  if (!needle) return state.scannerTargets;
  return state.scannerTargets.filter((target) =>
    target.name.toLowerCase().includes(needle) ||
    target.tech.toLowerCase().includes(needle) ||
    target.preferred.toLowerCase().includes(needle));
}
$("scanner-target").addEventListener("input", (event) => {
  const matches = scannerTargetMatches(event.target.value);
  $("scanner-target-count").textContent = `${matches.length.toLocaleString()} targets`;
  const exact = state.scannerTargets.find((target) =>
    target.name === event.target.value || target.tech === event.target.value ||
    target.preferred === event.target.value);
  state.scannerTarget = exact?.tech || "";
  updateScannerCount(); scheduleDraw();
});
$("scanner-target").addEventListener("keydown", (event) => {
  if (event.key !== "Enter") return;
  const first = scannerTargetMatches(event.target.value)[0];
  if (!first) return;
  event.preventDefault();
  event.target.value = scannerTargetLabel(first);
  state.scannerTarget = first.tech;
  $("scanner-target-count").textContent =
    `${scannerTargetMatches(scannerTargetLabel(first)).length.toLocaleString()} targets`;
  updateScannerCount(); scheduleDraw();
});
$("scanner-target").addEventListener("change", (event) => {
  const exact = state.scannerTargets.find((target) =>
    target.name === event.target.value || target.tech === event.target.value ||
    target.preferred === event.target.value);
  if (exact) {
    event.target.value = scannerTargetLabel(exact);
    state.scannerTarget = exact.tech;
  }
  updateScannerCount(); scheduleDraw();
});
window.addEventListener("resize", scheduleDraw);
window.addEventListener("beforeunload", saveView);
init();

// Depth Map Settings live on desktop only. The web map polls the
// shared applied-state version so desktop changes rebake the
// layer here without exposing settings controls or payloads.
let depthSyncing = false;
async function loadDepthVersion() {
  try {
    const payload = await fetchJson("api/depth.json");
    applyPreferIds(payload);
    const colourChanged = applyColourDepth(payload);
    applyDepthLegend(payload);
    depthVersion = payload.version;
    // The layer may have loaded before the version and desktop
    // Colour Depth state were known.
    if (state.image && (colourChanged || layerDepthVersion !== `${depthVersion}`)) {
      await loadLayerImage();
    }
  } catch (error) {
    setStatus(error.message);
  }
}
async function pollDepthVersion() {
  if (document.hidden || depthSyncing) return;
  depthSyncing = true;
  try {
    const payload = await fetchJson("api/depth.json");
    applyPreferIds(payload);
    const colourChanged = applyColourDepth(payload);
    applyDepthLegend(payload);
    if (payload.version === depthVersion && !colourChanged) {
      return;
    }
    depthVersion = payload.version;
    await loadLayerImage();
  } catch {
    // A transient poll failure must not disturb the map; the next
    // poll retries.
  } finally {
    depthSyncing = false;
  }
}
loadDepthVersion();
setInterval(pollDepthVersion, 1500);
