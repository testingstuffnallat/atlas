"use strict";
// Atlas web map: 2D biome/depth map served locally by the desktop app
// from already-imported data. No terrain textures, object models or
// save data are requested or shown.
const $ = (id) => document.getElementById(id);
const canvas = $("map");
const ctx = canvas.getContext("2d");

// Markers live in localStorage, which may hold anything: corrupt
// JSON, another shape entirely, or entries from an older version.
// Validate every entry on load and bound count and name length so
// storage quota failures stay recoverable instead of fatal.
const MARKER_STORAGE_KEY = "atlas-web-markers";
const MAX_MARKERS = 500;
const MAX_MARKER_NAME = 80;
const DEFAULT_MARKER_COLOUR = "#e8c877";

function validMarker(value) {
  if (!value || typeof value !== "object" || typeof value.name !== "string") {
    return null;
  }
  const name = value.name.trim().slice(0, MAX_MARKER_NAME);
  if (!name || !Number.isFinite(value.x) || !Number.isFinite(value.z) ||
      Math.abs(value.x) > 1e6 || Math.abs(value.z) > 1e6) {
    return null;
  }
  const colour = typeof value.colour === "string" &&
    /^#[0-9a-f]{6}$/i.test(value.colour) ? value.colour : DEFAULT_MARKER_COLOUR;
  return { name, x: value.x, z: value.z, y: Number.isFinite(value.y)?value.y:0, colour };
}

function loadMarkers() {
  try {
    const parsed = JSON.parse(localStorage.getItem(MARKER_STORAGE_KEY) || "[]");
    if (!Array.isArray(parsed)) return [];
    return parsed.map(validMarker).filter(Boolean).slice(0, MAX_MARKERS);
  } catch {
    return [];
  }
}

// Commit a marker change only once it is stored; on quota or
// unavailable storage the previous markers stay untouched.
function saveMarkers(next) {
  const text = JSON.stringify(next);
  if (text.length > 256 * 1024) {
    setStatus("Too many markers to save");
    return false;
  }
  try {
    localStorage.setItem(MARKER_STORAGE_KEY, text);
  } catch {
    setStatus("Could not save markers, storage is full or unavailable");
    return false;
  }
  state.markers = next;
  return true;
}

const SCANNER_STORAGE_KEY = "atlas-web-scanners";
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

const state = {
  meta: null,
  objects: [],        // {x,y,z,entity,source,layer}
  byEntity: new Map(),// entity -> [object indices]
  sites: [],
  slots: [],          // {x,y,z,probability,layer} for the selected entity
  layer: "surface",
  mode: "biome",
  image: null,
  borders: null,
  center: [0, 0],     // world x,z
  scale: 0.2,         // pixels per metre
  visible: new Set(), // entity indices toggled on
  selectedEntity: null,
  selectedObject: null,
  markers: loadMarkers(),
  placingMarker: false,
  selectedMarker: null,
  lastReadout: null,
  gotoMarker: null,
  slotsByEntity: new Map(),
  overlays: null,
  lifepodImage: null,
  vehicleImage: null,
  auroraExploded: true,
  scanners: loadScanners(),
  placingScanner: false,
  scannerTarget: "",
  scannerSlots: [],
};

// Same categorical palette as the desktop map (map_screen::color).
const PALETTE = [
  [47,118,133],[45,90,74],[119,93,94],[85,108,144],[95,83,125],
  [75,112,173],[45,99,111],[109,151,161],[125,65,45],[67,77,88],
  [133,110,62],[13,33,48],[65,105,100],[151,133,96],[111,49,70],
  [96,112,106],[111,111,70],[83,49,73],[79,95,103],
];
const colour = (i) => {
  const c = PALETTE[Math.abs(i) % PALETTE.length];
  return `rgb(${c[0]},${c[1]},${c[2]})`;
};

function setStatus(text) { $("status").textContent = text; }

// Async loads race each other when the user changes layer, entity
// or pointer position quickly. Each load takes a generation number
// and only the latest generation may apply its result or status.
let layerGeneration = 0;
let slotsGeneration = 0;
let readoutGeneration = 0;

// One layer predicate for objects, slots, sites, picking and
// centring, matching the desktop map: the surface layer includes
// land, every other layer is exact. Item layers arrive as indices
// into meta.layers.
function inCurrentLayer(layerIndex) {
  if (document.getElementById("opt-current-layer") && !$("opt-current-layer").checked) return true;
  const layers = state.meta ? state.meta.layers : [];
  const id = layers[layerIndex] && layers[layerIndex].id;
  return id === state.layer || (state.layer === "surface" && id === "land");
}

function validMeta(meta) {
  const finite = (value) => typeof value === "number" && Number.isFinite(value);
  if (!meta || typeof meta !== "object" || !finite(meta.world_size) || meta.world_size <= 0 ||
      !Array.isArray(meta.origin) || meta.origin.length !== 3 || !meta.origin.every(finite) ||
      !Array.isArray(meta.layers) || meta.layers.length === 0 ||
      !meta.layers.every((layer) => layer && typeof layer.id === "string" &&
        typeof layer.name === "string") ||
      typeof meta.game !== "string" ||
      !Array.isArray(meta.types) ||
      !meta.types.every((type) => type &&
        ["id", "name", "tech", "prefab"].every((key) => typeof type[key] === "string")) ||
      !Array.isArray(meta.sources) ||
      !meta.sources.every((source) => typeof source === "string") ||
      !Array.isArray(meta.biomes) ||
      !meta.biomes.every((biome) => typeof biome === "string")) {
    throw new Error("Imported map metadata is invalid");
  }
  if (!meta.layers.some((layer) => layer.id === state.layer)) {
    state.layer = meta.layers[0].id;
  }
  return meta;
}

function validSite(site) {
  return site && typeof site.name === "string" && site.name !== "" &&
    typeof site.kind === "string" &&
    Array.isArray(site.position_xyz) && site.position_xyz.length === 3 &&
    site.position_xyz.every((value) => Number.isFinite(value)) &&
    Number.isInteger(site.layer) && site.layer >= 0 &&
    site.layer < state.meta.layers.length;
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

async function loadLayerImage() {
  const generation = ++layerGeneration;
  const layer = state.layer, mode = $("mode-biome").checked ? "biome" : $("mode-depth").checked ? "depth" : "none"; state.mode=mode;
  setStatus("Loading layer…");
  try {
    const base = `api/layer/${layer}`;
    const island = $("opt-floating-island").checked ? 1 : 0;
    const [image, borders] = await Promise.all([
      mode === "none" ? Promise.resolve(null) : loadImage(`${base}/${mode}.png?size=${$("layer-resolution").value}&island=${island}`),
      loadImage(`${base}/borders.png?size=${$("layer-resolution").value}&island=${island}`).catch(() => null),
    ]);
    if (generation !== layerGeneration) return false;
    state.image = image;
    state.borders = borders;
    setStatus(borders ? "" : "Biome borders unavailable");
    scheduleDraw();
    return true;
  } catch (error) {
    if (generation !== layerGeneration) return false;
    setStatus(`Could not load layer: ${error.message}`);
    scheduleDraw();
    return false;
  }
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

function fitMap() {
  if (!state.meta || canvas.clientWidth === 0 || canvas.clientHeight === 0) return;
  const size = state.meta.world_size;
  state.center = [
    state.meta.origin[0] + size / 2,
    state.meta.origin[2] + size / 2,
  ];
  state.scale = Math.min(20, Math.max(0.02,
    Math.min(canvas.clientWidth, canvas.clientHeight) / size * 0.98));
  scheduleDraw();
}

// Coalesce redraws to one per animation frame: pointer and wheel
// events can fire far faster than the display refreshes.
let drawFrame = null;
function scheduleDraw() {
  if (drawFrame !== null) return;
  drawFrame = requestAnimationFrame(() => {
    drawFrame = null;
    draw();
  });
}

function draw() {
  const ratio = window.devicePixelRatio || 1;
  const width = canvas.clientWidth, height = canvas.clientHeight;
  if (width === 0 || height === 0) return;
  // Round the backing store to whole device pixels and compare
  // against the rounded size: comparing against the fractional
  // product resets (and clears) the canvas on every draw whenever
  // the ratio does not divide the CSS size evenly.
  const pixelWidth = Math.max(1, Math.round(width * ratio));
  const pixelHeight = Math.max(1, Math.round(height * ratio));
  if (canvas.width !== pixelWidth || canvas.height !== pixelHeight) {
    canvas.width = pixelWidth;
    canvas.height = pixelHeight;
  }
  ctx.setTransform(pixelWidth / width, 0, 0, pixelHeight / height, 0, 0);
  ctx.fillStyle = "#061521";
  ctx.fillRect(0, 0, width, height);
  if (!state.meta) return;
  const meta = state.meta;
  // Raster row 0 is the southern edge; the server flips it so image
  // top is north, matching the desktop map.
  const [left, top] = worldToScreen(meta.origin[0], meta.origin[2] + meta.world_size);
  const size = meta.world_size * state.scale;
  ctx.imageSmoothingEnabled = true;
  if (state.image) ctx.drawImage(state.image, left, top, size, size);
  if ($("opt-borders").checked && state.borders) {
    ctx.globalAlpha = 0.55;
    ctx.drawImage(state.borders, left, top, size, size);
    ctx.globalAlpha = 1;
  }
  drawOverlays();
  if ($("opt-grid").checked) drawGrid();
  if ($("opt-slots").checked) drawSlots();
  if ($("opt-sites").checked) drawSites();
  if ($("opt-objects").checked) drawObjects();
  if ($("opt-markers").checked) drawMarkers();
  if (state.gotoMarker) { const [px,py]=worldToScreen(state.gotoMarker[0],state.gotoMarker[1]); ctx.strokeStyle="#e8c877"; ctx.beginPath(); ctx.moveTo(px-12,py);ctx.lineTo(px+12,py);ctx.moveTo(px,py-12);ctx.lineTo(px,py+12);ctx.stroke(); }
  $("counts").textContent = `${state.objects.length.toLocaleString()} placed, ${state.slots.length.toLocaleString()} slots shown, ${state.visible.size} types selected`;
  const bar=$("scale-bar"); if(bar) bar.querySelector("span").style.width = `${100*state.scale}px`;
  saveView();
}


function overlayCircle(x, z, radius, fill, stroke) {
  if (!(radius > 0)) return;
  const [px, py] = worldToScreen(x, z);
  ctx.beginPath();
  ctx.arc(px, py, radius * state.scale, 0, Math.PI * 2);
  if (fill) { ctx.fillStyle = fill; ctx.fill(); }
  if (stroke) { ctx.strokeStyle = stroke; ctx.stroke(); }
}
function drawOverlays() {
  const overlays = state.overlays;
  if (!overlays || !state.meta) return;
  const meta = state.meta;
  const [left, top] = worldToScreen(meta.origin[0], meta.origin[2] + meta.world_size);
  const size = meta.world_size * state.scale;
  const surfaceOrLand = state.layer === "surface" || state.layer === "land";
  if ($("opt-vehicle").checked && state.layer === "surface" && state.vehicleImage && overlays.vehicle) {
    const v = overlays.vehicle;
    const [vx, vy] = worldToScreen(v.origin_xz[0], v.origin_xz[1] + v.world_size);
    ctx.drawImage(state.vehicleImage, vx, vy, v.world_size * state.scale, v.world_size * state.scale);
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
  if ($("opt-crater").checked && Array.isArray(overlays.crater)) {
    ctx.strokeStyle = "#e8c877"; ctx.lineWidth = 1.5; ctx.beginPath();
    for (const segment of overlays.crater) {
      const [ax, ay] = worldToScreen(segment[0][0], segment[0][1]);
      const [bx, by] = worldToScreen(segment[1][0], segment[1][1]);
      ctx.moveTo(ax, ay); ctx.lineTo(bx, by);
    }
    ctx.stroke(); ctx.lineWidth = 1;
  }
  if (surfaceOrLand && overlays.hazards) {
    if ($("opt-radiation").checked) {
      const r = overlays.hazards.radiation;
      overlayCircle(r.center_xyz[0], r.center_xyz[2], Number($("radiation-radius").value),
        "rgba(216,150,216,0.10)", "#d896d8");
    }
    if ($("opt-explosion").checked) {
      const e = overlays.hazards.explosion;
      overlayCircle(e.center_xyz[0], e.center_xyz[2], e.damage_radius,
        "rgba(232,140,124,0.10)", "#e88c7c");
    }
  }
  if (state.layer === "surface" && overlays.treaders) {
    const colours = ["#eed48c", "#e8b080"];
    if ($("opt-grazing").checked) {
      overlays.treaders.paths.forEach((path, index) => {
        path.points_xyz.forEach((point, i) => {
          const radius = Math.max(path.grazing_ranges?.[i] || 0, overlays.treaders.min_leash_distance || 0);
          overlayCircle(point[0], point[2], radius,
            index === 0 ? "rgba(238,212,140,0.10)" : "rgba(232,176,128,0.10)",
            colours[Math.min(index, 1)]);
        });
      });
    }
    if ($("opt-treaders").checked) {
      overlays.treaders.paths.forEach((path, index) => {
        ctx.strokeStyle = colours[Math.min(index, 1)]; ctx.lineWidth = 1.6;
        ctx.beginPath();
        path.points_xyz.forEach((point, i) => {
          const [px, py] = worldToScreen(point[0], point[2]);
          if (i === 0) ctx.moveTo(px, py); else ctx.lineTo(px, py);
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
    return rules && Math.hypot(position[0]-scanner.x, position[1]-scanner.y, position[2]-scanner.z) <= rules.range;
  });
}
function drawScanners() {
  if (!$("opt-scanner").checked) return;
  for (const scanner of state.scanners) {
    const rules = scannerRules(scanner);
    if (!rules) continue;
    overlayCircle(scanner.x, scanner.z, rules.range, "rgba(65,211,223,0.07)", "#57b7d6");
    const [px, py] = worldToScreen(scanner.x, scanner.z);
    ctx.fillStyle = "#ffffff"; ctx.beginPath(); ctx.arc(px, py, 4, 0, Math.PI * 2); ctx.fill();
  }
  if (!state.scannerTarget) return;
  let drawn = 0;
  ctx.fillStyle = "#7dd87d";
  for (const object of state.objects) {
    if (state.meta.types[object.entity]?.tech !== state.scannerTarget) continue;
    if (!scannerCovered([object.x, object.y, object.z])) continue;
    const [px, py] = worldToScreen(object.x, object.z);
    if (!inView(px, py)) continue;
    ctx.beginPath(); ctx.arc(px, py, 2.5, 0, Math.PI * 2); ctx.fill();
    if (++drawn >= 5000) break;
  }
  ctx.fillStyle = "#e8c877";
  for (const slot of state.scannerSlots) {
    if (!scannerCovered([slot.x, slot.y, slot.z])) continue;
    const [px, py] = worldToScreen(slot.x, slot.z);
    if (!inView(px, py)) continue;
    ctx.beginPath(); ctx.arc(px, py, 1.5, 0, Math.PI * 2); ctx.fill();
    if (++drawn >= 5000) break;
  }
}
function renderScanners() {
  const list = $("scanner-list");
  list.textContent = "";
  const capacity = state.overlays?.scanner?.upgrade_slots || 0;
  state.scanners.forEach((scanner, index) => {
    const row = document.createElement("div");
    const title = document.createElement("strong");
    const rules = scannerRules(scanner);
    title.textContent = `Scanner ${index + 1} (${Math.round(scanner.x)}, ${Math.round(scanner.y)}, ${Math.round(scanner.z)})` +
      (rules ? `, ${Math.round(rules.range)} m range, ${Math.round(rules.interval)}s scan interval` : "");
    row.append(title);
    for (const key of ["range", "speed"]) {
      const label = document.createElement("label");
      label.textContent = key === "range" ? "Range upgrades " : "Speed upgrades ";
      const input = document.createElement("input");
      input.type = "range"; input.min = "0"; input.max = String(capacity); input.value = String(scanner[key]);
      input.addEventListener("input", () => {
        scanner[key] = Number(input.value);
        scanner.range = Math.min(scanner.range, capacity);
        scanner.speed = Math.min(scanner.speed, capacity - scanner.range);
        saveScanners(); renderScanners(); updateScannerCount(); scheduleDraw();
      });
      label.append(input); row.append(label);
    }
    const remove = document.createElement("button");
    remove.type = "button"; remove.textContent = "Remove";
    remove.addEventListener("click", () => {
      state.scanners.splice(index, 1);
      saveScanners(); renderScanners(); updateScannerCount(); scheduleDraw();
    });
    row.append(remove);
    list.append(row);
  });
  $("remove-scanners").disabled = state.scanners.length === 0;
}
function updateScannerCount() {
  if (!state.scannerTarget || !state.scanners.length) {
    $("scanner-count").textContent = state.scanners.length ? "Select a target." : "";
    return;
  }
  let placed = 0, expected = 0;
  for (const object of state.objects) {
    if (state.meta.types[object.entity]?.tech === state.scannerTarget &&
        scannerCovered([object.x, object.y, object.z])) placed += 1;
  }
  for (const slot of state.scannerSlots) {
    if (scannerCovered([slot.x, slot.y, slot.z])) expected += slot.probability;
  }
  $("scanner-count").textContent = `Expected in coverage: ${Math.floor(placed + expected + 1e-7)}`;
}
async function loadScannerSlots() {
  state.scannerSlots = [];
  if (!state.scannerTarget) { updateScannerCount(); return; }
  const entities = state.meta.types
    .map((type, entity) => type.tech === state.scannerTarget ? entity : -1)
    .filter((entity) => entity >= 0);
  for (const entity of entities) {
    try {
      state.scannerSlots.push(...await fetchSlots(entity));
    } catch { /* count falls back to placed objects */ }
  }
  updateScannerCount(); scheduleDraw();
}
function applyOverlays(overlays) {
  state.overlays = overlays && typeof overlays === "object" ? overlays : null;
  if (!state.overlays) return;
  $("crater-label").textContent = overlays.world_edge_label || "Outline Crater";
  $("floating-island-row").hidden = !overlays.floating_island;
  $("lifepod-row").hidden = !overlays.lifepod_available;
  $("aurora-row").hidden = !overlays.aurora_available;
  $("opt-radiation").disabled = !overlays.hazards;
  $("opt-explosion").disabled = !overlays.hazards;
  $("opt-treaders").disabled = !overlays.treaders;
  $("opt-grazing").disabled = !overlays.treaders;
  $("opt-lifepod").disabled = !overlays.lifepod;
  $("opt-vehicle").disabled = !overlays.vehicle;
  $("opt-aurora").disabled = !overlays.aurora;
  if (overlays.hazards) {
    const slider = $("radiation-radius");
    slider.max = String(overlays.hazards.radiation.max_radius);
    slider.value = String(overlays.hazards.radiation.max_radius);
    $("radiation-value").textContent = `${Math.round(slider.value)} m`;
  }
  const scannerAvailable = Boolean(overlays.scanner);
  $("opt-scanner").disabled = !scannerAvailable;
  $("place-scanner").disabled = !scannerAvailable;
  if (scannerAvailable) {
    const targets = new Map();
    for (const type of state.meta.types) {
      if (type.tech && !targets.has(type.tech)) targets.set(type.tech, type.name || type.tech);
    }
    const datalist = $("scanner-targets");
    for (const [tech, name] of [...targets].sort((a, b) => a[1].localeCompare(b[1]))) {
      const option = document.createElement("option");
      option.value = tech; option.label = name;
      datalist.append(option);
    }
  }
  renderScanners(); updateScannerCount();
  if (overlays.lifepod) loadImage("api/overlay/lifepod.png").then((image) => { state.lifepodImage = image; scheduleDraw(); }).catch(() => {});
  if (overlays.vehicle) loadImage("api/overlay/vehicle.png").then((image) => { state.vehicleImage = image; scheduleDraw(); }).catch(() => {});
}

function drawGrid() {
  const step = state.scale > 1 ? 100 : state.scale > 0.25 ? 500 : 1000;
  const [minX, maxZ] = screenToWorld(0, 0);
  const [maxX, minZ] = screenToWorld(canvas.clientWidth, canvas.clientHeight);
  ctx.strokeStyle = "rgba(220,238,248,0.18)";
  ctx.fillStyle = "rgba(220,238,248,0.55)";
  ctx.font = "11px system-ui";
  ctx.beginPath();
  for (let x = Math.ceil(minX / step) * step; x <= maxX; x += step) {
    const [px] = worldToScreen(x, 0);
    ctx.moveTo(px, 0); ctx.lineTo(px, canvas.clientHeight);
    ctx.fillText(String(x), px + 3, 14);
  }
  for (let z = Math.ceil(minZ / step) * step; z <= maxZ; z += step) {
    const [, py] = worldToScreen(0, z);
    ctx.moveTo(0, py); ctx.lineTo(canvas.clientWidth, py);
    ctx.fillText(String(z), 4, py - 3);
  }
  ctx.stroke();
}

function inView(px, py, margin = 20) {
  return px >= -margin && py >= -margin &&
    px <= canvas.clientWidth + margin && py <= canvas.clientHeight + margin;
}

function drawObjects() {
  if ($("opt-group-dense").checked && state.scale < 0.25) {
    const cells=new Map();
    for (const entity of state.visible) for (const index of state.byEntity.get(entity)||[]) { const o=state.objects[index]; if(!inCurrentLayer(o.layer))continue; const [px,py]=worldToScreen(o.x,o.z); if(!inView(px,py))continue; const k=`${Math.floor(px/28)},${Math.floor(py/28)}`; cells.set(k,(cells.get(k)||0)+1); }
    ctx.fillStyle="#57b7d6"; ctx.font="11px system-ui";
    for (const [k,n] of cells) { const [cx,cy]=k.split(",").map(Number); ctx.beginPath();ctx.arc(cx*28+14,cy*28+14,Math.min(14,5+Math.log10(n+1)*5),0,Math.PI*2);ctx.fill(); ctx.fillStyle="#061521";ctx.fillText(String(n),cx*28+8,cy*28+18);ctx.fillStyle="#57b7d6"; }
    return;
  }
  // One path per entity colour instead of a fill and stroke per
  // object; the selected object is drawn larger, separately.
  let selected = null;
  for (const entity of state.visible) {
    ctx.beginPath();
    let any = false;
    for (const index of state.byEntity.get(entity) || []) {
      const object = state.objects[index];
      if (!inCurrentLayer(object.layer)) continue;
      const [px, py] = worldToScreen(object.x, object.z);
      if (!inView(px, py)) continue;
      if (index === state.selectedObject) {
        selected = [px, py, entity];
        continue;
      }
      ctx.moveTo(px + 3.5, py);
      ctx.arc(px, py, 3.5, 0, Math.PI * 2);
      any = true;
    }
    if (any) {
      ctx.fillStyle = colour(entity);
      ctx.strokeStyle = "rgba(0,0,0,0.65)";
      ctx.fill();
      ctx.stroke();
    }
  }
  if (selected) {
    const [px, py, entity] = selected;
    ctx.fillStyle = colour(entity);
    ctx.strokeStyle = "rgba(0,0,0,0.65)";
    ctx.beginPath();
    ctx.arc(px, py, 6, 0, Math.PI * 2);
    ctx.fill();
    ctx.stroke();
  }
}

function drawSlots() {
  ctx.fillStyle = "rgba(232,200,119,0.85)";
  ctx.beginPath();
  for (const slot of state.slots) {
    if (!inCurrentLayer(slot.layer)) continue;
    const [px, py] = worldToScreen(slot.x, slot.z);
    if (!inView(px, py)) continue;
    ctx.moveTo(px + 2.5, py);
    ctx.arc(px, py, 2.5, 0, Math.PI * 2);
  }
  ctx.fill();
}

function drawSites() {
  ctx.font = "11px system-ui";
  const visible = [];
  ctx.beginPath();
  for (const site of state.sites) {
    if (!inCurrentLayer(site.layer)) continue;
    const [px, py] = worldToScreen(site.position_xyz[0], site.position_xyz[2]);
    if (!inView(px, py)) continue;
    visible.push([site, px, py]);
    ctx.moveTo(px, py - 6);
    ctx.lineTo(px + 5, py + 4);
    ctx.lineTo(px - 5, py + 4);
    ctx.closePath();
  }
  if (visible.length) {
    ctx.fillStyle = "#e8c877";
    ctx.strokeStyle = "rgba(0,0,0,0.7)";
    ctx.fill();
    ctx.stroke();
  }
  if (state.scale > 0.35) {
    ctx.fillStyle = "#dceef8";
    for (const [site, px, py] of visible) {
      ctx.fillText(site.name, px + 8, py + 4);
    }
  }
}

function drawMarkers() {
  ctx.font = "12px system-ui";
  const visible = [];
  const byColour = new Map();
  state.markers.forEach((marker, index) => {
    const [px, py] = worldToScreen(marker.x, marker.z);
    if (!inView(px, py)) return;
    visible.push([marker, index, px, py]);
    if (!byColour.has(marker.colour)) byColour.set(marker.colour, []);
    byColour.get(marker.colour).push([px, py]);
  });
  ctx.strokeStyle = "rgba(0,0,0,0.7)";
  for (const [markerColour, points] of byColour) {
    ctx.fillStyle = markerColour;
    ctx.beginPath();
    for (const [px, py] of points) {
      ctx.moveTo(px + 6, py);
      ctx.arc(px, py, 6, 0, Math.PI * 2);
    }
    ctx.fill();
    ctx.stroke();
  }
  ctx.fillStyle = "#dceef8";
  for (const [marker, index, px, py] of visible) {
    if (index === state.selectedMarker) {
      ctx.strokeStyle = "#57b7d6";
      ctx.beginPath();
      ctx.arc(px, py, 10, 0, Math.PI * 2);
      ctx.stroke();
    }
    ctx.fillText(marker.name, px + 9, py + 4);
  }
}

function showMarker(index) {
  const marker = state.markers[index];
  if (!marker) return;
  state.selectedMarker = index;
  state.selectedObject = null;
  $("object-data").innerHTML = "";
  const title = document.createElement("strong");
  title.textContent = marker.name;
  const detail = document.createElement("div");
  detail.textContent = `Marker, X ${marker.x.toFixed(1)}, Y ${(marker.y||0).toFixed(1)}, Z ${marker.z.toFixed(1)}`;
  const actions = document.createElement("div");
  actions.className = "marker-actions";
  const rename = document.createElement("button");
  rename.type = "button";
  rename.textContent = "Rename Marker";
  rename.addEventListener("click", () => {
    const name = prompt("Marker name", marker.name);
    if (name === null) return;
    const renamed = validMarker({ ...marker, name });
    if (!renamed) {
      setStatus("Marker name cannot be empty");
      return;
    }
    const next = [...state.markers];
    next[index] = renamed;
    if (saveMarkers(next)) {
      setStatus("Marker renamed");
      showMarker(index);
    }
  });
  const remove = document.createElement("button");
  remove.type = "button";
  remove.textContent = "Delete Marker";
  remove.addEventListener("click", () => {
    if (!confirm(`Delete marker "${marker.name}"?`)) return;
    const next = state.markers.filter((_, other) => other !== index);
    if (saveMarkers(next)) {
      state.selectedMarker = null;
      $("object-data").textContent = "Select an object or marker.";
      setStatus("Marker deleted");
      scheduleDraw();
    }
  });
  const centre=document.createElement("button"); centre.type="button"; centre.textContent="Centre"; centre.onclick=()=>{state.center=[marker.x,marker.z];scheduleDraw();};
  const copy=document.createElement("button"); copy.type="button"; copy.textContent="Copy Coordinates"; copy.onclick=()=>navigator.clipboard&&navigator.clipboard.writeText(`${marker.x}, ${marker.y||0}, ${marker.z}`);
  actions.append(rename, remove, centre, copy);
  const colourInput=document.createElement("input"); colourInput.type="color"; colourInput.value=marker.colour;
  colourInput.oninput=()=>{const next=[...state.markers];next[index]={...marker,colour:colourInput.value};if(saveMarkers(next)){renderMarkers();scheduleDraw();}};
  $("marker-colours").replaceChildren(colourInput);
  $("object-data").append(title, detail, actions);
  scheduleDraw();
}

function renderMarkers(){ const list=$("marker-list"); if(!list)return; list.textContent=""; state.markers.forEach((m,i)=>{const b=document.createElement("button");b.type="button";b.textContent=`${m.name} (${Math.round(m.x)}, ${Math.round(m.z)})`;b.onclick=()=>{showMarker(i);state.center=[m.x,m.z];scheduleDraw();};list.append(b);}); }
function saveView(){ try{localStorage.setItem("atlas-web-view",JSON.stringify({layer:state.layer,center:state.center,scale:state.scale,visible:[...state.visible],resolution:$("layer-resolution").value}));}catch{} }
function entityName(entity) {
  const type = state.meta.types[entity];
  return type ? (type.name || type.tech || type.id) : `Entity ${entity}`;
}

function renderObjectList() {
  const query = $("search").value.trim().toLowerCase();
  const rows = [...state.byEntity.entries()]
    .map(([entity, indices]) => ({ entity, count: indices.length, name: entityName(entity) }))
    .filter((row) => { const t=state.meta.types[row.entity]||{}; return !query || [row.name,t.tech,t.prefab,t.id].join(" ").toLowerCase().includes(query); })
    .sort((a, b) => a.name.localeCompare(b.name))
    .slice(0, 2000);
  $("match-count").textContent = `${rows.length} matching types`;
  const list = $("object-list");
  list.textContent = "";
  for (const row of rows) {
    const button = document.createElement("button");
    button.type = "button";
    button.className = "object-row" + (row.entity === state.selectedEntity ? " selected" : "");
    const dot = document.createElement("span");
    dot.className = "dot"; dot.style.background = colour(row.entity);
    const name = document.createElement("span");
    name.className = "name"; name.textContent = row.name; name.title = row.name;
    const count = document.createElement("span");
    count.className = "count"; count.textContent = `${row.count.toLocaleString()} placed, ${((state.meta.slot_counts||[])[row.entity]||0).toLocaleString()} slots`;
    const toggle = document.createElement("input");
    toggle.type = "checkbox";
    toggle.checked = state.visible.has(row.entity);
    toggle.title = "Show on map";
    toggle.addEventListener("click", (event) => {
      event.stopPropagation();
      if (toggle.checked) state.visible.add(row.entity);
      else state.visible.delete(row.entity);
      scheduleDraw();
    });
    button.append(dot, name, count, toggle);
    button.addEventListener("click", () => selectEntity(row.entity, true));
    list.append(button);
  }
}

async function selectEntity(entity, centre) {
  if (!state.meta) return;
  state.selectedEntity = entity;
  state.selectedMarker = null;
  state.selectedObject = null;
  state.visible.add(entity);
  renderObjectList();
  const indices = state.byEntity.get(entity) || [];
  const type = state.meta.types[entity] || {};
  $("object-data").innerHTML = "";
  const title = document.createElement("strong");
  title.textContent = entityName(entity);
  const onLayer = indices.filter(
    (index) => inCurrentLayer(state.objects[index].layer));
  const detail = document.createElement("div");
  detail.textContent =
    `${indices.length.toLocaleString()} placed, ` +
    `${onLayer.length.toLocaleString()} on this layer` +
    (type.tech ? `, ${type.tech}` : "") +
    (type.prefab ? `, ${type.prefab}` : "");
  $("object-data").append(title, detail);
  if (centre && onLayer.length) {
    const object = state.objects[onLayer[0]];
    state.center = [object.x, object.z];
    state.scale = Math.max(state.scale, 0.6);
  }
  if ($("opt-slots").checked) await loadSlots(entity);
  if (state.selectedEntity === entity) scheduleDraw();
}

async function loadSlots(entity) {
  // Load slots for every visible type, mirroring desktop multi-select.
  const entities=[...state.visible];
  if (entities.length>1) { state.slots=[]; for (const e of entities) { if(!state.slotsByEntity.has(e)) await loadSlotsFor(e); state.slots.push(...(state.slotsByEntity.get(e)||[])); } scheduleDraw(); return; }
  return loadSlotsFor(entity);
}
async function fetchSlots(entity) {
  if (state.slotsByEntity.has(entity)) return state.slotsByEntity.get(entity);
  const response = await fetch(`api/slots?entity=${entity}`);
  if (!response.ok) throw new Error(String(response.status));
  const view = new DataView(await response.arrayBuffer());
  if (view.byteLength % 20 !== 0) throw new Error("Truncated spawn slots");
  const slots = [];
  for (let offset = 0; offset + 20 <= view.byteLength; offset += 20) {
    const slot = {
      x: view.getFloat32(offset, true),
      y: view.getFloat32(offset + 4, true),
      z: view.getFloat32(offset + 8, true),
      probability: view.getFloat32(offset + 12, true),
      layer: view.getUint32(offset + 16, true),
    };
    if ([slot.x, slot.y, slot.z, slot.probability].every(Number.isFinite) &&
        slot.layer < state.meta.layers.length) {
      slots.push(slot);
    }
  }
  state.slotsByEntity.set(entity, slots);
  return slots;
}
async function loadSlotsFor(entity) {
  const generation = ++slotsGeneration;
  const current = () => generation === slotsGeneration &&
    $("opt-slots").checked;
  setStatus("Loading spawn slots…");
  try {
    const slots = await fetchSlots(entity);
    if (!current()) return;
    state.slots = slots;
    setStatus(`${state.slots.length.toLocaleString()} spawn slots`);
  } catch (error) {
    if (!current()) return;
    state.slots = [];
    setStatus(`Spawn slots unavailable: ${error.message}`);
  }
}

function showObject(index) {
  const object = state.objects[index];
  state.selectedObject = index;
  state.selectedMarker = null;
  state.selectedEntity = object.entity;
  const depth = object.y >= 0
    ? `Elevation - ${Math.round(object.y)}M`
    : `Depth - ${Math.round(-object.y)}M`;
  $("object-data").innerHTML = "";
  const title = document.createElement("strong");
  title.textContent = entityName(object.entity);
  const detail = document.createElement("div");
  detail.textContent =
    `X ${object.x.toFixed(1)}, Z ${object.z.toFixed(1)}, ${depth}` +
    (state.meta.sources[object.source] ? `, ${state.meta.sources[object.source]}` : "");
  $("object-data").append(title, detail);
  renderObjectList();
  scheduleDraw();
}

// Pointer interaction: drag to pan, wheel to zoom, click to select.
// One primary pointer owns the drag; cancellation ends it cleanly
// instead of leaving a stuck pan for the next move.
let drag = null; const pointers=new Map(); let pinchDistance=0;
canvas.addEventListener("pointerdown", (event) => {
  pointers.set(event.pointerId,[event.clientX,event.clientY]);
  if (pointers.size===2){const p=[...pointers.values()];pinchDistance=Math.hypot(p[0][0]-p[1][0],p[0][1]-p[1][1]);drag=null;return;}
  if (drag || event.button !== 0 || !event.isPrimary) return;
  drag = { id: event.pointerId, x: event.clientX, y: event.clientY, moved: false };
  try {
    canvas.setPointerCapture(event.pointerId);
  } catch { /* pointer already gone; pointercancel will clear the drag */ }
});
canvas.addEventListener("pointermove", (event) => {
  if(pointers.has(event.pointerId))pointers.set(event.pointerId,[event.clientX,event.clientY]);
  if(pointers.size===2){const p=[...pointers.values()];const d=Math.hypot(p[0][0]-p[1][0],p[0][1]-p[1][1]);if(pinchDistance>0)state.scale=Math.min(20,Math.max(0.02,state.scale*d/pinchDistance));pinchDistance=d;scheduleDraw();return;}
  const rect = canvas.getBoundingClientRect();
  const px = event.clientX - rect.left, py = event.clientY - rect.top;
  const [x, z] = screenToWorld(px, py);
  updateReadout(x, z);
  if (!drag || event.pointerId !== drag.id) return;
  const dx = event.clientX - drag.x, dy = event.clientY - drag.y;
  if (Math.abs(dx) + Math.abs(dy) > 3) drag.moved = true;
  if (drag.moved) {
    state.center[0] -= dx / state.scale;
    state.center[1] += dy / state.scale;
    drag.x = event.clientX; drag.y = event.clientY;
    scheduleDraw();
  }
});
canvas.addEventListener("pointerup", (event) => {
  pointers.delete(event.pointerId);
  if (!drag || event.pointerId !== drag.id) return;
  const wasDrag = drag.moved;
  drag = null;
  if (wasDrag || event.button !== 0) return;
  const rect = canvas.getBoundingClientRect();
  const [x, z] = screenToWorld(event.clientX - rect.left, event.clientY - rect.top);
  if (state.placingScanner) {
    state.placingScanner = false;
    // Desktop places the scanner at the terrain height clicked.
    fetchJson(`api/point?x=${x.toFixed(1)}&z=${z.toFixed(1)}&layer=${encodeURIComponent(state.layer)}`)
      .catch(() => null)
      .then((point) => {
        state.scanners.push({ x, y: Number.isFinite(point?.height) ? point.height : 0, z, range: 0, speed: 0 });
        $("opt-scanner").checked = true;
        saveScanners(); renderScanners(); updateScannerCount(); scheduleDraw();
      });
    return;
  }
  if (state.placingMarker) {
    state.placingMarker = false;
    const name = prompt("Marker name", "Marker");
    const marker = name === null ? null : validMarker({
      name, x, z, colour: DEFAULT_MARKER_COLOUR,
    });
    if (!marker) {
      setStatus("Marker not added");
    } else if (state.markers.length >= MAX_MARKERS) {
      setStatus(`Marker limit reached (${MAX_MARKERS})`);
    } else if (saveMarkers([...state.markers, marker])) {
      setStatus("Marker added");
      showMarker(state.markers.length - 1);
      return;
    }
    scheduleDraw();
    return;
  }
  // Markers first: they are the way to rename or delete one.
  if ($("opt-markers").checked) {
    let bestMarker = null, bestMarkerDistance = 10 / state.scale;
    state.markers.forEach((marker, index) => {
      const distance = Math.hypot(marker.x - x, marker.z - z);
      if (distance < bestMarkerDistance) {
        bestMarker = index;
        bestMarkerDistance = distance;
      }
    });
    if (bestMarker !== null) {
      showMarker(bestMarker);
      return;
    }
  }
  // Nearest visible object on this layer within a few pixels.
  let best = null, bestDistance = 12 / state.scale;
  if ($("opt-objects").checked) {
    for (const entity of state.visible) {
      for (const index of state.byEntity.get(entity) || []) {
        const object = state.objects[index];
        if (!inCurrentLayer(object.layer)) continue;
        const distance = Math.hypot(object.x - x, object.z - z);
        if (distance < bestDistance) { best = index; bestDistance = distance; }
      }
    }
  }
  if (best !== null) { showObject(best); return; }
  if ($("opt-sites").checked) { let bs=null,bd=12/state.scale; for(const site of state.sites){if(!inCurrentLayer(site.layer))continue;const d=Math.hypot(site.position_xyz[0]-x,site.position_xyz[2]-z);if(d<bd){bs=site;bd=d;}} if(bs){$("object-data").textContent=`${bs.name}, ${bs.kind}, X ${bs.position_xyz[0].toFixed(1)}, Y ${bs.position_xyz[1].toFixed(1)}, Z ${bs.position_xyz[2].toFixed(1)}`;return;} }
  if ($("opt-slots").checked) { let bs=null,bd=12/state.scale; for(const slot of state.slots){if(!inCurrentLayer(slot.layer))continue;const d=Math.hypot(slot.x-x,slot.z-z);if(d<bd){bs=slot;bd=d;}} if(bs){$("object-data").textContent=`Spawn slot, X ${bs.x.toFixed(1)}, Y ${bs.y.toFixed(1)}, Z ${bs.z.toFixed(1)}, probability ${(bs.probability*100).toFixed(1)}%`;return;} }
  fetchJson(`api/point?x=${x.toFixed(1)}&z=${z.toFixed(1)}&layer=${encodeURIComponent(state.layer)}`).then(point=>{ $("biome-data").textContent = point.biome ? `${point.biome}, ${point.height===null?"":point.height>=0?`Elevation ${Math.round(point.height)}m`:`Depth ${Math.round(-point.height)}m`}` : "No biome here."; }).catch(()=>{});
});
for (const type of ["pointercancel", "lostpointercapture"]) {
  canvas.addEventListener(type, (event) => {
    if (drag && event.pointerId === drag.id) drag = null;
  });
}
canvas.addEventListener("pointerleave", () => {
  if (drag) return;
  readoutGeneration += 1;
  clearTimeout(readoutTimer);
  state.lastReadout = null;
  $("readout").textContent = "X 0, Z 0";
});
canvas.addEventListener("wheel", (event) => {
  event.preventDefault();
  const rect = canvas.getBoundingClientRect();
  const px = event.clientX - rect.left, py = event.clientY - rect.top;
  const [beforeX, beforeZ] = screenToWorld(px, py);
  // deltaY is in pixels, lines or pages depending on deltaMode
  // (line mode is what Firefox reports for a wheel notch), and a
  // ctrl-wheel pinch reports small pixel deltas that need a
  // stronger factor.
  const unit = event.deltaMode === 1 ? 33
    : event.deltaMode === 2 ? canvas.clientHeight
    : 1;
  const delta = Math.max(-1000, Math.min(1000, event.deltaY * unit));
  const speed = event.ctrlKey ? 0.01 : 0.0015;
  state.scale = Math.min(20, Math.max(0.02, state.scale * Math.exp(-delta * speed)));
  const [afterX, afterZ] = screenToWorld(px, py);
  state.center[0] += beforeX - afterX;
  state.center[1] += beforeZ - afterZ;
  scheduleDraw();
}, { passive: false });

let readoutTimer = null;
function updateReadout(x, z) {
  const generation = ++readoutGeneration;
  const layer = state.layer;
  state.lastReadout = [x, z];
  $("readout").textContent = `X ${Math.round(x)}, Z ${Math.round(z)}`;
  clearTimeout(readoutTimer);
  readoutTimer = setTimeout(async () => {
    try {
      const point = await fetchJson(
        `api/point?x=${x.toFixed(1)}&z=${z.toFixed(1)}&layer=${encodeURIComponent(layer)}`);
      if (generation !== readoutGeneration) return;
      if (!point || (point.height !== null && !Number.isFinite(point.height)) ||
          (point.biome !== null && typeof point.biome !== "string")) {
        return;
      }
      const depth = point.height === null ? "" :
        point.height >= 0 ? `, Elevation - ${Math.round(point.height)}M`
                          : `, Depth - ${Math.round(-point.height)}M`;
      $("readout").textContent =
        `X ${Math.round(x)}, Z ${Math.round(z)}${depth}` +
        (point.biome ? `, ${point.biome}` : "");
    } catch { /* readout keeps coordinates */ }
  }, 160);
}

async function init() {
  try {
    setStatus("Loading imported map data…");
    state.meta = validMeta(await fetchJson("api/meta.json"));
    $("game-title").textContent = `Atlas Map, ${state.meta.game}`;
    document.title = `Atlas Map, ${state.meta.game}`;
    const layerSelect = $("layer");
    for (const layer of state.meta.layers) {
      const option = document.createElement("option");
      option.value = layer.id;
      option.textContent = layer.name;
      layerSelect.append(option);
    }
    layerSelect.value = state.layer;
    const [objectsBuffer, sites, overlays] = await Promise.all([
      fetch("api/objects.bin").then((r) => {
        if (!r.ok) throw new Error(`objects: ${r.status}`);
        return r.arrayBuffer();
      }),
      fetchJson("api/sites.json").catch(() => null),
      fetchJson("api/overlays.json").catch(() => null),
    ]);
    const view = new DataView(objectsBuffer);
    if (view.byteLength % 24 !== 0) throw new Error("Truncated objects");
    for (let offset = 0; offset + 24 <= view.byteLength; offset += 24) {
      const object = {
        x: view.getFloat32(offset, true),
        y: view.getFloat32(offset + 4, true),
        z: view.getFloat32(offset + 8, true),
        entity: view.getUint32(offset + 12, true),
        source: view.getUint32(offset + 16, true),
        layer: view.getUint32(offset + 20, true),
      };
      if (![object.x, object.y, object.z].every(Number.isFinite) ||
          object.entity >= state.meta.types.length ||
          object.source >= state.meta.sources.length ||
          object.layer >= state.meta.layers.length) {
        continue;
      }
      const index = state.objects.length;
      state.objects.push(object);
      if (!state.byEntity.has(object.entity)) state.byEntity.set(object.entity, []);
      state.byEntity.get(object.entity).push(index);
    }
    state.sites = (sites && Array.isArray(sites.sites) ? sites.sites : [])
      .filter(validSite);
    renderObjectList(); renderMarkers(); applyOverlays(overlays);
    const legend=$("biome-legend"); state.meta.biomes.forEach((b,i)=>{const d=document.createElement("div");const dot=document.createElement("span");dot.className="dot";dot.style.background=(state.meta.biome_colours||[])[i]||colour(i);dot.style.width="9px";dot.style.height="9px";dot.style.borderRadius="50%";d.append(dot,document.createTextNode(b));legend.append(d);});
    fitMap();
    try{const v=JSON.parse(localStorage.getItem("atlas-web-view")||"null"); if(v&&state.meta.layers.some(l=>l.id===v.layer)){state.layer=v.layer;$("layer").value=v.layer;if(Array.isArray(v.center))state.center=v.center;if(Number.isFinite(v.scale))state.scale=v.scale;if(Array.isArray(v.visible))state.visible=new Set(v.visible.filter(Number.isInteger));if(["1024","2048","4096"].includes(v.resolution))$("layer-resolution").value=v.resolution;renderObjectList();}}catch{}
    if (await loadLayerImage()) {
      setStatus(
        `${state.objects.length.toLocaleString()} objects, ` +
        `${state.sites.length.toLocaleString()} sites` +
        (sites ? "" : ", sites unavailable"));
    }
  } catch (error) {
    setStatus(`Could not load map data: ${error.message}`);
  }
}

$("layer").addEventListener("change", (event) => {
  state.layer = event.target.value;
  $("layer-slider").value = state.meta.layers.findIndex(l=>l.id===state.layer);
  $("layer-name").textContent = event.target.selectedOptions[0].textContent;
  scheduleDraw();
  if (state.lastReadout) updateReadout(state.lastReadout[0], state.lastReadout[1]);
  loadLayerImage();
});
for (const mode of ["biome", "depth"]) $(`mode-${mode}`).addEventListener("change", loadLayerImage);
$("layer-resolution").addEventListener("change", loadLayerImage);
$("layer-slider").addEventListener("input", (e)=>{ const layer=state.meta.layers[Number(e.target.value)]; if(layer){$("layer").value=layer.id;$("layer").dispatchEvent(new Event("change"));} });
$("toggle-explore").addEventListener("click",()=>{$("panel").classList.toggle("hidden");scheduleDraw();});
$("toggle-info").addEventListener("click",()=>{$("info-panel").classList.toggle("hidden");$("info-panel").classList.toggle("shown");scheduleDraw();});
$("clear-selection").addEventListener("click",()=>{state.visible.clear();state.selectedEntity=null;state.slots=[];renderObjectList();scheduleDraw();});
$("goto-clear").addEventListener("click",()=>{state.gotoMarker=null;scheduleDraw();});
for (const id of ["opt-borders", "opt-grid", "opt-objects", "opt-sites", "opt-markers", "opt-current-layer", "opt-group-dense"]) {
  $(id).addEventListener("change", scheduleDraw);
}
$("opt-slots").addEventListener("change", async (event) => {
  if (event.target.checked && state.selectedEntity !== null) {
    await loadSlots(state.selectedEntity);
  } else if (!event.target.checked) {
    slotsGeneration += 1;
    setStatus("");
  }
  scheduleDraw();
});
$("search").addEventListener("input", renderObjectList);
$("fit").addEventListener("click", fitMap);
function goTo() {
  const x = Number($("goto-x").value), z = Number($("goto-z").value);
  if (!Number.isFinite(x) || !Number.isFinite(z) || !state.meta) return;
  const clamp = (value, origin) =>
    Math.min(origin + state.meta.world_size, Math.max(origin, value));
  state.center = [clamp(x, state.meta.origin[0]), clamp(z, state.meta.origin[2])];
  state.scale = Math.max(state.scale, 0.8); state.gotoMarker=[...state.center];
  scheduleDraw();
}
$("goto-button").addEventListener("click", goTo);
for (const id of ["goto-x", "goto-z"]) {
  $(id).addEventListener("keydown", (event) => { if (event.key === "Enter") goTo(); });
}
$("add-marker").addEventListener("click", () => {
  if (state.placingScanner) {
    state.placingScanner = false;
    // Desktop places the scanner at the terrain height clicked.
    fetchJson(`api/point?x=${x.toFixed(1)}&z=${z.toFixed(1)}&layer=${encodeURIComponent(state.layer)}`)
      .catch(() => null)
      .then((point) => {
        state.scanners.push({ x, y: Number.isFinite(point?.height) ? point.height : 0, z, range: 0, speed: 0 });
        $("opt-scanner").checked = true;
        saveScanners(); renderScanners(); updateScannerCount(); scheduleDraw();
      });
    return;
  }
  if (state.placingMarker) {
    state.placingMarker = false;
    setStatus("");
  } else if (state.markers.length >= MAX_MARKERS) {
    setStatus(`Marker limit reached (${MAX_MARKERS})`);
  } else {
    state.placingMarker = true;
    setStatus("Click the map to place the marker");
  }
});

for (const id of ["opt-crater", "opt-radiation", "opt-explosion", "opt-treaders", "opt-grazing", "opt-lifepod", "opt-vehicle", "opt-aurora", "opt-scanner"]) {
  $(id).addEventListener("change", () => {
    $("radiation-controls").hidden = !$("opt-radiation").checked;
    $("aurora-controls").hidden = !$("opt-aurora").checked;
    scheduleDraw();
  });
}
$("opt-floating-island").addEventListener("change", loadLayerImage);
$("radiation-radius").addEventListener("input", (event) => {
  $("radiation-value").textContent = `${Math.round(event.target.value)} m`;
  scheduleDraw();
});
for (const [id, key] of [["radiation-initial", "start_radius"], ["radiation-maximum", "max_radius"]]) {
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
$("aurora-before").addEventListener("click", () => { state.auroraExploded = false; scheduleDraw(); });
$("aurora-after").addEventListener("click", () => { state.auroraExploded = true; scheduleDraw(); });
$("place-scanner").addEventListener("click", () => {
  state.placingScanner = !state.placingScanner;
  setStatus(state.placingScanner ? "Click the map to place the scanner" : "");
});
$("remove-scanners").addEventListener("click", () => {
  if (!confirm("Remove all scanners? This cannot be undone.")) return;
  state.scanners = [];
  saveScanners(); renderScanners(); updateScannerCount(); scheduleDraw();
});
$("scanner-target").addEventListener("change", (event) => {
  state.scannerTarget = event.target.value.trim();
  loadScannerSlots();
});
window.addEventListener("resize", scheduleDraw);
init();
