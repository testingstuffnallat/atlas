// Rasterize Mini2 OBJ exports or full terrain ATLASM01 world-space triangles.
// Array rows run from minimum to maximum world Z; binary streams are little-endian.
#include "terrain_mesh_io.h"
#include <algorithm>
#include <array>
#include <cmath>
#include <cstdint>
#include <filesystem>
#include <fstream>
#include <iostream>
#include <limits>
#include <iomanip>
#include <sstream>
#include <string>
#include <unordered_map>
#include <vector>
using namespace std;
using V = terrain_vertex;
static int W = 1024;
static const float missing = numeric_limits<float>::quiet_NaN();
// Far-layer batch y can be negative, and left-shifting a negative
// signed value is undefined behaviour, so pack masked fields into an
// unsigned key. Batch x/z are 0..25 and 20 bits of y covers batch
// heights far beyond any authored terrain.
static uint64_t key(int x, int y, int z) {
 return (uint64_t(uint32_t(x) & 0xfffff) << 40) |
        (uint64_t(uint32_t(y) & 0xfffff) << 20) |
        uint64_t(uint32_t(z) & 0xfffff);
}
// JSON escaping keeps acknowledgment paths exact even for unusual filenames.
static string jsonPath(const string &value) {
 ostringstream out; out << '"'; for (unsigned char c : value) {
  if (c == '"' || c == '\\') out << '\\' << c;
  else if (c < 32) out << "\\u" << hex << setw(4) << setfill('0') << int(c) << dec;
  else out << c;
 } out << '"'; return out.str();
}
int main(int argc, char **argv) {
 if (argc != 4 && argc != 5) { cerr << "Usage: rasterizer mesh-list.txt cave-batches.tsv output-dir [1024|2048|4096]\n"; return 2; }
 if (argc == 5) { try { size_t end; W = stoi(argv[4], &end); if (argv[4][end] != '\0') return 2; } catch (...) { return 2; } }
 if (W != 1024 && W != 2048 && W != 4096) { cerr << "Unsupported terrain resolution"; return 2; }
 const double rasterScale = W / 1024.0;
 // Metres per pixel (4096 / W) is a power of two, so multiplying by its
 // reciprocal is exact and identical to dividing by it.
 const double invPixelMetres = W / 4096.0;
 const array<string, 6> names = {"islands", "surface", "jellyshroom", "lost-river", "ilz", "lava-lakes"};
 array<vector<float>, 6> height; for (auto &v : height) v.assign(size_t(W) * W, missing);
 array<float *, 6> plane; for (int i = 0; i < 6; i++) plane[i] = height[i].data();
 // Game batches are 160m cubes over a 4096m world, so a pixel's batch x/z is
 // always 0..25. A dense table over that footprint and batch y in [-32, 32)
 // (world y in [-8160, 2080)) replaces a hash lookup per upward hit. Tags
 // outside the dense y range keep the old map, so behaviour is unchanged;
 // tags with batch x/z outside 0..25 can never match a pixel and are dropped.
 constexpr int batchXZ = 26, batchYMin = -32, batchYCount = 64;
 vector<int8_t> layers(batchXZ * batchYCount * batchXZ, -1);
 unordered_map<uint64_t, int> farLayers;
 ifstream tags(argv[2]); if (!tags) { cerr << "Unreadable layer tags"; return 4; } int x, y, z, l;
 while (tags >> x >> y >> z >> l) {
  if (l < 0 || l >= 6) { cerr << "Invalid layer"; return 5; }
  if (x < 0 || x >= batchXZ || z < 0 || z >= batchXZ) continue;
  if (y >= batchYMin && y < batchYMin + batchYCount) layers[(z * batchYCount + (y - batchYMin)) * batchXZ + x] = int8_t(l);
  else farLayers[key(x, y, z)] = l;
 }
 // Batch index of a pixel centre, in exact integer arithmetic:
 // floor((ix + .5) * pixelMetres / 160) == (2 * ix + 1) * pixelMetres / 320.
 vector<int> batchOfPixel(W);
 for (int i = 0; i < W; i++) batchOfPixel[i] = (2 * i + 1) * (4096 / W) / 320;
 bool streaming = string(argv[1]) == "-"; ifstream list; if (!streaming) { list.open(argv[1]); if (!list) { cerr << "Unreadable mesh list"; return 4; } }
 istream &meshList = streaming ? cin : list; string path; uint64_t meshes = 0, triangles = 0, upward = 0, samples = 0;
 double vmin[3] = {1e9, 1e9, 1e9}, vmax[3] = {-1e9, -1e9, -1e9};
 auto rasterize = [&](V va, V vb, V vc, bool upward_face) {
  triangles++;
  if (upward_face) upward++;
  scan_terrain_triangle(va, vb, vc, W, [&](int ix, int iz, double u, double v) {
   float h = terrain_height(va, vb, vc, u, v);
   size_t idx = size_t(iz) * W + ix; samples++;
   float &surface = plane[1][idx]; if (isnan(surface) || h > surface) surface = h;
   if (h >= 0) { float &islands = plane[0][idx]; if (isnan(islands) || h > islands) islands = h; }
   if (!upward_face) return;
   int bx = batchOfPixel[ix], bz = batchOfPixel[iz], layer = -1;
   double batchY = double(h) + 3040.0;
   if (batchY >= batchYMin * 160.0 && batchY < (batchYMin + batchYCount) * 160.0) {
    // Reciprocal instead of division, corrected so exact batch boundaries
    // still floor the way the division did.
    int by = int(floor(batchY * (1.0 / 160.0)));
    while ((by + 1) * 160.0 <= batchY) by++;
    while (by * 160.0 > batchY) by--;
    layer = layers[(bz * batchYCount + (by - batchYMin)) * batchXZ + bx];
   } else {
    auto found = farLayers.find(key(bx, int(floor(batchY / 160.0)), bz));
    if (found != farLayers.end()) layer = found->second;
   }
   if (layer >= 0) { float &value = plane[layer][idx]; if (isnan(value) || h > value) value = h; }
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
    rasterize(triangle[0], triangle[1], triangle[2], ny > 0.03);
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
    rasterize(verts[ids[0]], verts[ids[1]], verts[ids[2]], ny > 0.03);
   }
  }
  meshes++; if (meshes % 500 == 0) cerr << meshes << " meshes, " << triangles << " triangles\n";
 }
 filesystem::create_directories(argv[3]);
 for (int i = 0; i < 6; i++) {
  ofstream out(filesystem::path(argv[3]) / ("depth-" + names[i] + ".bin"), ios::binary);
  out.write((char *)height[i].data(), height[i].size() * 4);
  if (!out) { cerr << "Cannot write depth output"; return 6; }
 }
 ofstream out(filesystem::path(argv[3]) / "terrain-raster-stats.json");
 out << "{\"mesh_count\":" << meshes << ",\"triangles\":" << triangles << ",\"upward_triangles\":" << upward
     << ",\"triangle_pixel_hits\":" << samples << ",\"world_vertex_min\":[" << vmin[0] << "," << vmin[1] << "," << vmin[2]
     << "],\"world_vertex_max\":[" << vmax[0] << "," << vmax[1] << "," << vmax[2] << "]}";
 if (!out) { cerr << "Cannot write raster statistics"; return 6; }
}
