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
  return { name, x: value.x, z: value.z, colour };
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
  const layer = state.layer, mode = state.mode;
  setStatus("Loading layer…");
  try {
    const base = `api/layer/${layer}`;
    const [image, borders] = await Promise.all([
      loadImage(`${base}/${mode}.png`),
      loadImage(`${base}/borders.png`).catch(() => null),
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
function flushDraw() {
  if (drawFrame !== null) {
    cancelAnimationFrame(drawFrame);
    drawFrame = null;
  }
  draw();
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
  if (!state.meta || !state.image) return;
  const meta = state.meta;
  // Raster row 0 is the southern edge; the server flips it so image
  // top is north, matching the desktop map.
  const [left, top] = worldToScreen(meta.origin[0], meta.origin[2] + meta.world_size);
  const size = meta.world_size * state.scale;
  ctx.imageSmoothingEnabled = true;
  ctx.drawImage(state.image, left, top, size, size);
  if ($("opt-borders").checked && state.borders) {
    ctx.globalAlpha = 0.55;
    ctx.drawImage(state.borders, left, top, size, size);
    ctx.globalAlpha = 1;
  }
  if ($("opt-grid").checked) drawGrid();
  if ($("opt-slots").checked) drawSlots();
  if ($("opt-sites").checked) drawSites();
  if ($("opt-objects").checked) drawObjects();
  if ($("opt-markers").checked) drawMarkers();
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
  detail.textContent = `Marker, X ${marker.x.toFixed(1)}, Z ${marker.z.toFixed(1)}`;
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
  actions.append(rename, remove);
  $("object-data").append(title, detail, actions);
  scheduleDraw();
}

function entityName(entity) {
  const type = state.meta.types[entity];
  return type ? (type.name || type.tech || type.id) : `Entity ${entity}`;
}

function renderObjectList() {
  const query = $("search").value.trim().toLowerCase();
  const rows = [...state.byEntity.entries()]
    .map(([entity, indices]) => ({ entity, count: indices.length, name: entityName(entity) }))
    .filter((row) => !query || row.name.toLowerCase().includes(query))
    .sort((a, b) => a.name.localeCompare(b.name))
    .slice(0, 400);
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
    count.className = "count"; count.textContent = row.count.toLocaleString();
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
  const generation = ++slotsGeneration;
  const current = () => generation === slotsGeneration &&
    state.selectedEntity === entity && $("opt-slots").checked;
  setStatus("Loading spawn slots…");
  try {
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
let drag = null;
canvas.addEventListener("pointerdown", (event) => {
  if (drag || event.button !== 0 || !event.isPrimary) return;
  drag = { id: event.pointerId, x: event.clientX, y: event.clientY, moved: false };
  try {
    canvas.setPointerCapture(event.pointerId);
  } catch { /* pointer already gone; pointercancel will clear the drag */ }
});
canvas.addEventListener("pointermove", (event) => {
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
  if (!drag || event.pointerId !== drag.id) return;
  const wasDrag = drag.moved;
  drag = null;
  if (wasDrag || event.button !== 0) return;
  const rect = canvas.getBoundingClientRect();
  const [x, z] = screenToWorld(event.clientX - rect.left, event.clientY - rect.top);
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
  if (best !== null) showObject(best);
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
    const [objectsBuffer, sites] = await Promise.all([
      fetch("api/objects.bin").then((r) => {
        if (!r.ok) throw new Error(`objects: ${r.status}`);
        return r.arrayBuffer();
      }),
      fetchJson("api/sites.json").catch(() => null),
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
    renderObjectList();
    fitMap();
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
  scheduleDraw();
  if (state.lastReadout) updateReadout(state.lastReadout[0], state.lastReadout[1]);
  loadLayerImage();
});
for (const mode of ["biome", "depth"]) {
  $(`mode-${mode}`).addEventListener("click", () => {
    if (state.mode === mode) return;
    state.mode = mode;
    $("mode-biome").classList.toggle("active", mode === "biome");
    $("mode-depth").classList.toggle("active", mode === "depth");
    loadLayerImage();
  });
}
for (const id of ["opt-borders", "opt-grid", "opt-objects", "opt-sites", "opt-markers"]) {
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
$("export").addEventListener("click", () => {
  flushDraw();
  const link = document.createElement("a");
  link.download = `atlas-${state.layer}-${state.mode}.png`;
  link.href = canvas.toDataURL("image/png");
  link.click();
});
function goTo() {
  const x = Number($("goto-x").value), z = Number($("goto-z").value);
  if (!Number.isFinite(x) || !Number.isFinite(z) || !state.meta) return;
  const clamp = (value, origin) =>
    Math.min(origin + state.meta.world_size, Math.max(origin, value));
  state.center = [clamp(x, state.meta.origin[0]), clamp(z, state.meta.origin[2])];
  state.scale = Math.max(state.scale, 0.8);
  scheduleDraw();
}
$("goto-button").addEventListener("click", goTo);
for (const id of ["goto-x", "goto-z"]) {
  $(id).addEventListener("keydown", (event) => { if (event.key === "Enter") goTo(); });
}
$("add-marker").addEventListener("click", () => {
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
window.addEventListener("resize", scheduleDraw);
init();
