"use strict";
// Atlas web map: 2D biome/depth map served locally by the desktop app
// from already-imported data. No terrain textures, object models or
// save data are requested or shown.
const $ = (id) => document.getElementById(id);
const canvas = $("map");
const ctx = canvas.getContext("2d");

const state = {
  meta: null,
  objects: [],        // {x,y,z,entity,source,layer}
  byEntity: new Map(),// entity -> [object indices]
  sites: [],
  slots: [],          // {x,y,z,probability} for the selected entity
  layer: "surface",
  mode: "biome",
  image: null,
  borders: null,
  center: [0, 0],     // world x,z
  scale: 0.2,         // pixels per metre
  visible: new Set(), // entity indices toggled on
  selectedEntity: null,
  selectedObject: null,
  markers: JSON.parse(localStorage.getItem("atlas-web-markers") || "[]"),
  placingMarker: false,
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
  setStatus("Loading layer…");
  const base = `api/layer/${state.layer}`;
  const [image, borders] = await Promise.all([
    loadImage(`${base}/${state.mode}.png`),
    loadImage(`${base}/borders.png`).catch(() => null),
  ]);
  state.image = image;
  state.borders = borders;
  setStatus("");
  draw();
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
  if (!state.meta) return;
  const size = state.meta.world_size;
  state.center = [
    state.meta.origin[0] + size / 2,
    state.meta.origin[2] + size / 2,
  ];
  state.scale = Math.min(canvas.clientWidth, canvas.clientHeight) / size * 0.98;
  draw();
}

function draw() {
  const ratio = window.devicePixelRatio || 1;
  const width = canvas.clientWidth, height = canvas.clientHeight;
  if (canvas.width !== width * ratio || canvas.height !== height * ratio) {
    canvas.width = width * ratio;
    canvas.height = height * ratio;
  }
  ctx.setTransform(ratio, 0, 0, ratio, 0, 0);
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

function inView(x, z, margin = 20) {
  const [px, py] = worldToScreen(x, z);
  return px >= -margin && py >= -margin &&
    px <= canvas.clientWidth + margin && py <= canvas.clientHeight + margin;
}

function drawObjects() {
  const layerIndex = state.meta.layers.findIndex((l) => l.id === state.layer);
  for (const entity of state.visible) {
    ctx.fillStyle = colour(entity);
    ctx.strokeStyle = "rgba(0,0,0,0.65)";
    for (const index of state.byEntity.get(entity) || []) {
      const object = state.objects[index];
      if (object.layer !== layerIndex && state.layer !== "surface") continue;
      if (!inView(object.x, object.z)) continue;
      const [px, py] = worldToScreen(object.x, object.z);
      ctx.beginPath();
      ctx.arc(px, py, index === state.selectedObject ? 6 : 3.5, 0, Math.PI * 2);
      ctx.fill(); ctx.stroke();
    }
  }
}

function drawSlots() {
  ctx.fillStyle = "rgba(232,200,119,0.85)";
  for (const slot of state.slots) {
    if (!inView(slot.x, slot.z)) continue;
    const [px, py] = worldToScreen(slot.x, slot.z);
    ctx.beginPath();
    ctx.arc(px, py, 2.5, 0, Math.PI * 2);
    ctx.fill();
  }
}

function drawSites() {
  ctx.font = "11px system-ui";
  for (const site of state.sites) {
    const [x, , z] = site.position_xyz;
    if (!inView(x, z)) continue;
    const [px, py] = worldToScreen(x, z);
    ctx.fillStyle = "#e8c877";
    ctx.strokeStyle = "rgba(0,0,0,0.7)";
    ctx.beginPath();
    ctx.moveTo(px, py - 6); ctx.lineTo(px + 5, py + 4); ctx.lineTo(px - 5, py + 4);
    ctx.closePath(); ctx.fill(); ctx.stroke();
    if (state.scale > 0.35) {
      ctx.fillStyle = "#dceef8";
      ctx.fillText(site.name, px + 8, py + 4);
    }
  }
}

function drawMarkers() {
  ctx.font = "12px system-ui";
  for (const marker of state.markers) {
    if (!inView(marker.x, marker.z)) continue;
    const [px, py] = worldToScreen(marker.x, marker.z);
    ctx.fillStyle = marker.colour || "#e8c877";
    ctx.strokeStyle = "rgba(0,0,0,0.7)";
    ctx.beginPath(); ctx.arc(px, py, 6, 0, Math.PI * 2); ctx.fill(); ctx.stroke();
    ctx.fillStyle = "#dceef8";
    ctx.fillText(marker.name, px + 9, py + 4);
  }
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
      draw();
    });
    button.append(dot, name, count, toggle);
    button.addEventListener("click", () => selectEntity(row.entity, true));
    list.append(button);
  }
}

async function selectEntity(entity, centre) {
  state.selectedEntity = entity;
  state.visible.add(entity);
  renderObjectList();
  const indices = state.byEntity.get(entity) || [];
  const type = state.meta.types[entity] || {};
  $("object-data").innerHTML = "";
  const title = document.createElement("strong");
  title.textContent = entityName(entity);
  const detail = document.createElement("div");
  detail.textContent =
    `${indices.length.toLocaleString()} placed` +
    (type.tech ? `, ${type.tech}` : "") +
    (type.prefab ? `, ${type.prefab}` : "");
  $("object-data").append(title, detail);
  if (centre && indices.length) {
    const object = state.objects[indices[0]];
    state.center = [object.x, object.z];
    state.scale = Math.max(state.scale, 0.6);
  }
  if ($("opt-slots").checked) await loadSlots(entity);
  draw();
}

async function loadSlots(entity) {
  setStatus("Loading spawn slots…");
  try {
    const response = await fetch(`api/slots?entity=${entity}`);
    if (!response.ok) throw new Error(String(response.status));
    const view = new DataView(await response.arrayBuffer());
    state.slots = [];
    for (let offset = 0; offset + 16 <= view.byteLength; offset += 16) {
      state.slots.push({
        x: view.getFloat32(offset, true),
        y: view.getFloat32(offset + 4, true),
        z: view.getFloat32(offset + 8, true),
        probability: view.getFloat32(offset + 12, true),
      });
    }
    setStatus(`${state.slots.length.toLocaleString()} spawn slots`);
  } catch (error) {
    state.slots = [];
    setStatus(`Spawn slots unavailable: ${error.message}`);
  }
}

function showObject(index) {
  const object = state.objects[index];
  state.selectedObject = index;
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
  draw();
}

// Pointer interaction: drag to pan, wheel to zoom, click to select.
let drag = null;
canvas.addEventListener("pointerdown", (event) => {
  drag = { x: event.clientX, y: event.clientY, moved: false };
  canvas.setPointerCapture(event.pointerId);
});
canvas.addEventListener("pointermove", (event) => {
  const rect = canvas.getBoundingClientRect();
  const px = event.clientX - rect.left, py = event.clientY - rect.top;
  const [x, z] = screenToWorld(px, py);
  updateReadout(x, z);
  if (!drag) return;
  const dx = event.clientX - drag.x, dy = event.clientY - drag.y;
  if (Math.abs(dx) + Math.abs(dy) > 3) drag.moved = true;
  if (drag.moved) {
    state.center[0] -= dx / state.scale;
    state.center[1] += dy / state.scale;
    drag.x = event.clientX; drag.y = event.clientY;
    draw();
  }
});
canvas.addEventListener("pointerup", (event) => {
  const wasDrag = drag && drag.moved;
  drag = null;
  if (wasDrag) return;
  const rect = canvas.getBoundingClientRect();
  const [x, z] = screenToWorld(event.clientX - rect.left, event.clientY - rect.top);
  if (state.placingMarker) {
    const name = prompt("Marker name", "Marker");
    if (name) {
      state.markers.push({ name, x, z, colour: "#e8c877" });
      localStorage.setItem("atlas-web-markers", JSON.stringify(state.markers));
    }
    state.placingMarker = false;
    draw();
    return;
  }
  // Nearest visible object within a few pixels.
  let best = null, bestDistance = 12 / state.scale;
  for (const entity of state.visible) {
    for (const index of state.byEntity.get(entity) || []) {
      const object = state.objects[index];
      const distance = Math.hypot(object.x - x, object.z - z);
      if (distance < bestDistance) { best = index; bestDistance = distance; }
    }
  }
  if (best !== null) showObject(best);
});
canvas.addEventListener("wheel", (event) => {
  event.preventDefault();
  const rect = canvas.getBoundingClientRect();
  const px = event.clientX - rect.left, py = event.clientY - rect.top;
  const [beforeX, beforeZ] = screenToWorld(px, py);
  state.scale = Math.min(20, Math.max(0.02, state.scale * Math.exp(-event.deltaY * 0.0015)));
  const [afterX, afterZ] = screenToWorld(px, py);
  state.center[0] += beforeX - afterX;
  state.center[1] += beforeZ - afterZ;
  draw();
}, { passive: false });

let readoutTimer = null;
function updateReadout(x, z) {
  $("readout").textContent = `X ${Math.round(x)}, Z ${Math.round(z)}`;
  clearTimeout(readoutTimer);
  readoutTimer = setTimeout(async () => {
    try {
      const point = await fetchJson(`api/point?x=${x.toFixed(1)}&z=${z.toFixed(1)}`);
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
    state.meta = await fetchJson("api/meta.json");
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
      fetchJson("api/sites.json").catch(() => ({ sites: [] })),
    ]);
    const view = new DataView(objectsBuffer);
    for (let offset = 0; offset + 24 <= view.byteLength; offset += 24) {
      const object = {
        x: view.getFloat32(offset, true),
        y: view.getFloat32(offset + 4, true),
        z: view.getFloat32(offset + 8, true),
        entity: view.getUint32(offset + 12, true),
        source: view.getUint32(offset + 16, true),
        layer: view.getUint32(offset + 20, true),
      };
      const index = state.objects.length;
      state.objects.push(object);
      if (!state.byEntity.has(object.entity)) state.byEntity.set(object.entity, []);
      state.byEntity.get(object.entity).push(index);
    }
    state.sites = sites.sites || [];
    renderObjectList();
    fitMap();
    await loadLayerImage();
    setStatus(`${state.objects.length.toLocaleString()} objects, ${state.sites.length.toLocaleString()} sites`);
  } catch (error) {
    setStatus(`Could not load map data: ${error.message}`);
  }
}

$("layer").addEventListener("change", (event) => {
  state.layer = event.target.value;
  loadLayerImage();
});
for (const mode of ["biome", "depth"]) {
  $(`mode-${mode}`).addEventListener("click", () => {
    state.mode = mode;
    $("mode-biome").classList.toggle("active", mode === "biome");
    $("mode-depth").classList.toggle("active", mode === "depth");
    loadLayerImage();
  });
}
for (const id of ["opt-borders", "opt-grid", "opt-objects", "opt-sites", "opt-markers"]) {
  $(id).addEventListener("change", draw);
}
$("opt-slots").addEventListener("change", async (event) => {
  if (event.target.checked && state.selectedEntity !== null) {
    await loadSlots(state.selectedEntity);
  }
  draw();
});
$("search").addEventListener("input", renderObjectList);
$("fit").addEventListener("click", fitMap);
$("export").addEventListener("click", () => {
  const link = document.createElement("a");
  link.download = `atlas-${state.layer}-${state.mode}.png`;
  link.href = canvas.toDataURL("image/png");
  link.click();
});
function goTo() {
  const x = Number($("goto-x").value), z = Number($("goto-z").value);
  if (!Number.isFinite(x) || !Number.isFinite(z)) return;
  state.center = [x, z];
  state.scale = Math.max(state.scale, 0.8);
  draw();
}
$("goto-button").addEventListener("click", goTo);
for (const id of ["goto-x", "goto-z"]) {
  $(id).addEventListener("keydown", (event) => { if (event.key === "Enter") goTo(); });
}
$("add-marker").addEventListener("click", () => {
  state.placingMarker = true;
  setStatus("Click the map to place the marker");
});
window.addEventListener("resize", draw);
init();
