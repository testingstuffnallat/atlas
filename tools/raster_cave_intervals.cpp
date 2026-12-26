// Rasterize Mini2 OBJ exports or full terrain ATLASM01 world-space triangles.
// Array rows run from minimum to maximum world Z; binary streams are little-endian.
#include "terrain_mesh_io.h"
#include <algorithm>
#include <cmath>
#include <cstdint>
#include <filesystem>
#include <fstream>
#include <iostream>
#include <iomanip>
#include <limits>
#include <sstream>
#include <string>
#include <utility>
#include <vector>
using namespace std;
using V = terrain_vertex;
static int W = 1024;
// One upward/downward surface hit. The column index needs at most 24 bits
// (4096 * 4096), so the upward flag rides in the top bit and a hit is 8 bytes.
struct Hit { float h; uint32_t packed; };
static constexpr uint32_t columnMask = 0x7fffffffu, upwardBit = 0x80000000u;
int main(int argc, char **argv) {
 if (argc != 4 && argc != 5) { cerr << "Usage: rasterizer mesh-list.txt cave-batches.tsv output-dir [1024|2048|4096]\n"; return 2; }
 if (argc == 5) { try { size_t end; W = stoi(argv[4], &end); if (argv[4][end] != '\0') return 2; } catch (...) { return 2; } }
 if (W != 1024 && W != 2048 && W != 4096) { cerr << "Unsupported terrain resolution"; return 2; }
 const double rasterScale = W / 1024.0;
 // 4096 / W is a power of two, so multiplying by its reciprocal is exact
 // and identical to dividing by it.
 const double invPixelMetres = W / 4096.0;
 // Flat hit arena: one vector for every column instead of W * W vectors
 // (16.7M of them at 4096, each with its own allocation once touched).
 vector<Hit> hits;
 // Cave intervals do not use the layer tags. The file is still opened and
 // validated so the shared command line and its error behaviour are unchanged.
 ifstream tags(argv[2]); if (!tags) { cerr << "Unreadable layer tags"; return 4; } int x, y, z, l;
 while (tags >> x >> y >> z >> l) if (l < 0 || l >= 6) { cerr << "Invalid layer"; return 5; }
 bool streaming = string(argv[1]) == "-"; ifstream list; if (!streaming) { list.open(argv[1]); if (!list) { cerr << "Unreadable mesh list"; return 4; } }
 istream &meshList = streaming ? cin : list; string path; uint64_t meshes = 0, triangles = 0, upward = 0, samples = 0;
 double vmin[3] = {1e9, 1e9, 1e9}, vmax[3] = {-1e9, -1e9, -1e9};
 auto rasterize = [&](V va, V vb, V vc, bool upward_face, bool downward_face) {
  triangles++;
  if (upward_face) upward++;
  scan_terrain_triangle(va, vb, vc, W, [&](int ix, int iz, double u, double v) {
   samples++;
   if (upward_face || downward_face) {
    float h = terrain_height(va, vb, vc, u, v);
    hits.push_back({h, uint32_t(iz * W + ix) | (upward_face ? upwardBit : 0u)});
   }
  });
 };
 while (getline(meshList, path)) {
  // Full meshes already carry Unity world coordinates: never apply OBJ handedness or Mini2 scale.
  if (filesystem::path(path).extension() == ".atlasmesh") {
   try { read_terrain_triangles(path, [&](const float *values) {
    V triangle[3];
    for (int j = 0; j < 3; j++) {
     double wx = values[j * 3], wy = values[j * 3 + 1], wz = values[j * 3 + 2];
     vmin[0] = min(vmin[0], wx); vmax[0] = max(vmax[0], wx);
     vmin[1] = min(vmin[1], wy); vmax[1] = max(vmax[1], wy);
     vmin[2] = min(vmin[2], wz); vmax[2] = max(vmax[2], wz);
     triangle[j] = {(wx + 2048) * invPixelMetres, wy, (wz + 2048) * invPixelMetres};
    }
    double ny = values[9] + values[10] + values[11];
    rasterize(triangle[0], triangle[1], triangle[2], ny > 0.03, ny < -0.03);
   }); } catch (const exception &e) { cerr << e.what(); return 5; }
   meshes++; if (streaming) cout << "{\"consumed\":" << jsonPath(path) << "}" << endl; continue;
  }
  string name = filesystem::path(path).stem().string(); int cx, cy, cz;
  if (sscanf(name.c_str(), "Chunk-%d-%d-%d", &cx, &cy, &cz) != 3) { cerr << "Invalid chunk name " << name; return 3; }
  ifstream f(path); if (!f) { cerr << "Unreadable " << path; return 4; }
  vector<V> verts, norms; string line;
  while (getline(f, line)) {
   const char *text = line.c_str(); while (*text == ' ' || *text == '\t') text++;
   if (line.size() > 2 && text[0] == 'v' && (text[1] == ' ' || text[1] == '\t')) {
    text += 2; double rx = terrain_number(text), ry = terrain_number(text), rz = terrain_number(text);
    V v = {(cx * 32.0 - rx) * rasterScale, (cy * 32.0 + ry) * 4.0 - 3040.0, (cz * 32.0 + rz) * rasterScale};
    verts.push_back(v);
    // rasterScale * pixelMetres is exactly 4, so world bounds come straight
    // from the raw coordinates instead of rescaling the raster vertex.
    double wx = (cx * 32.0 - rx) * 4.0 - 2048.0, wz = (cz * 32.0 + rz) * 4.0 - 2048.0;
    vmin[0] = min(vmin[0], wx); vmax[0] = max(vmax[0], wx);
    vmin[1] = min(vmin[1], v.y); vmax[1] = max(vmax[1], v.y);
    vmin[2] = min(vmin[2], wz); vmax[2] = max(vmax[2], wz);
   } else if (line.size() > 3 && text[0] == 'v' && text[1] == 'n' && (text[2] == ' ' || text[2] == '\t')) {
    text += 3; V v; v.x = terrain_number(text); v.y = terrain_number(text); v.z = terrain_number(text); norms.push_back(v);
   } else if (line.size() > 2 && text[0] == 'f' && (text[1] == ' ' || text[1] == '\t')) {
    text += 2; int ids[3], ns[3]; for (int j = 0; j < 3; j++) {
     ids[j] = terrain_index(text); ns[j] = -1; const char *token = text; terrain_token_end(text); const char *slash = nullptr;
     for (const char *q = token; q < text; q++) if (*q == '/') slash = q;
     if (slash && slash + 1 < text) { const char *normal = slash + 1; ns[j] = terrain_index(normal); }
     if (ids[j] >= int(verts.size())) { cerr << "Bad face"; return 5; }
    }
    double ny = 0;
    if (ns[0] >= 0 && ns[1] >= 0 && ns[2] >= 0 && ns[0] < int(norms.size()) && ns[1] < int(norms.size()) && ns[2] < int(norms.size()))
     ny = norms[ns[0]].y + norms[ns[1]].y + norms[ns[2]].y;
    rasterize(verts[ids[0]], verts[ids[1]], verts[ids[2]], ny > 0.03, ny < -0.03);
   }
  }
  meshes++; if (meshes % 500 == 0) cerr << meshes << " meshes, " << triangles << " triangles\n";
 }
 filesystem::create_directories(argv[3]);
 if (hits.size() > numeric_limits<uint32_t>::max()) { cerr << "Too many cave hits"; return 6; }
 // Counting sort hits by column: count, prefix-sum to column ends, then scatter
 // backwards so each column keeps triangle insertion order. Afterwards
 // columnStart[col] is the column's first hit and columnStart[col + 1] its end.
 const size_t columns = size_t(W) * W;
 vector<uint32_t> columnStart(columns + 1, 0);
 for (const Hit &hit : hits) columnStart[hit.packed & columnMask]++;
 uint32_t total = 0;
 for (size_t col = 0; col < columns; col++) { total += columnStart[col]; columnStart[col] = total; }
 columnStart[columns] = total;
 vector<Hit> sorted(hits.size());
 for (size_t i = hits.size(); i-- > 0;) {
  Hit hit = hits[i];
  sorted[--columnStart[hit.packed & columnMask]] = hit;
 }
 vector<Hit>().swap(hits); // Release the unsorted arena before building intervals.
 // Reuse columnStart as the interval offsets output: each column's hit range
 // is read before its slot is overwritten with the interval offset, and the
 // following slot still holds the next column's hit start.
 vector<float> intervals;
 uint32_t offset = 0;
 for (size_t col = 0; col < columns; col++) {
  uint32_t begin = columnStart[col], end = columnStart[col + 1];
  columnStart[col] = offset;
  if (end - begin < 2) continue;
  Hit *first = sorted.data() + begin;
  size_t count = end - begin;
  // Stable sort by height: hits at exactly the same height keep triangle
  // insertion order, so the dedup below keeps the first-inserted surface.
  // (The old per-column std::sort left that tie order unspecified once a
  // column grew past its small-sort threshold.)
  if (count <= 24) {
   for (size_t i = 1; i < count; i++) {
    Hit hit = first[i]; size_t j = i;
    while (j > 0 && hit.h < first[j - 1].h) { first[j] = first[j - 1]; j--; }
    first[j] = hit;
   }
  } else {
   stable_sort(first, first + count, [](const Hit &a, const Hit &b) { return a.h < b.h; });
  }
  // Dedup surfaces within 0.5m of the last kept one and pair each kept floor
  // with the next kept ceiling, streaming instead of building a unique list.
  bool havePrev = false; Hit prev{};
  for (size_t i = 0; i < count; i++) {
   Hit hit = first[i];
   if (havePrev && hit.h - prev.h <= 0.5f) continue;
   if (havePrev && (prev.packed & upwardBit) && !(hit.packed & upwardBit) && hit.h - prev.h >= 2.0f) {
    intervals.push_back(prev.h); intervals.push_back(hit.h); offset++;
   }
   prev = hit; havePrev = true;
  }
 }
 columnStart[columns] = offset;
 ofstream oi(filesystem::path(argv[3]) / "cave-interval-offsets.bin", ios::binary);
 oi.write((char *)columnStart.data(), columnStart.size() * 4);
 ofstream ov(filesystem::path(argv[3]) / "cave-intervals.bin", ios::binary);
 ov.write((char *)intervals.data(), intervals.size() * 4);
 if (!oi || !ov) { cerr << "Cannot write cave output"; return 6; }
 cerr << offset << " enclosed floor/ceiling intervals\n";
 ofstream out(filesystem::path(argv[3]) / "cave-interval-stats.json");
 out << "{\"mesh_count\":" << meshes << ",\"triangles\":" << triangles << ",\"upward_triangles\":" << upward
     << ",\"triangle_pixel_hits\":" << samples << ",\"world_vertex_min\":[" << vmin[0] << "," << vmin[1] << "," << vmin[2]
     << "],\"world_vertex_max\":[" << vmax[0] << "," << vmax[1] << "," << vmax[2] << "]}";
 if (!out) { cerr << "Cannot write raster statistics"; return 6; }
}
