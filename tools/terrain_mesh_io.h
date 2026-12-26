// Shared bounded binary reader for original world-space terrain triangles.
// Read a block per I/O call instead of issuing one stream operation per triangle.
#pragma once
#include <algorithm>
#include <cmath>
#include <cstdint>
#include <cstring>
#include <cstdlib>
#include <filesystem>
#include <fstream>
#include <iomanip>
#include <sstream>
#include <string>
#include <stdexcept>
#include <vector>
template<class Consumer> void read_terrain_triangles(const std::string& path, Consumer consume) {
 std::ifstream input(path,std::ios::binary); unsigned char header[16];
 if(!input.read(reinterpret_cast<char*>(header),16)||std::memcmp(header,"ATLASM01",8))throw std::runtime_error("Invalid terrain stream: "+path);
 uint64_t count=0;for(int i=0;i<8;i++)count|=uint64_t(header[8+i])<<(8*i);
 if(count>(UINT64_MAX-16)/48||std::filesystem::file_size(path)!=16+count*48)throw std::runtime_error("Truncated terrain stream: "+path);
 std::vector<unsigned char> block(4096*48);uint32_t endian=1;bool little=*reinterpret_cast<unsigned char*>(&endian)==1;
 while(count){size_t records=std::min<uint64_t>(count,4096),bytes=records*48;
  if(!input.read(reinterpret_cast<char*>(block.data()),bytes))throw std::runtime_error("Truncated terrain triangles: "+path);
  for(size_t i=0;i<records;i++){
   float values[12];const auto* p=block.data()+i*48;
   if(little)std::memcpy(values,p,48);
   else for(int j=0;j<12;j++){uint32_t bits=uint32_t(p[j*4])|uint32_t(p[j*4+1])<<8|uint32_t(p[j*4+2])<<16|uint32_t(p[j*4+3])<<24;std::memcpy(&values[j],&bits,4);}
   for(float value:values)if(!std::isfinite(value))throw std::runtime_error("Non-finite terrain triangle: "+path);
   consume(values);
  }
  count-=records;
 }
}
// Raster-space vertex: x/z in pixels, y in world metres.
struct terrain_vertex { double x, y, z; };
// Visit each pixel centre inside the triangle's bounding box whose barycentric
// weights pass the historical tolerance: u weights a, v weights b, 1-u-v weights c.
// One reciprocal per triangle replaces two divisions per pixel, and u/v then step
// incrementally across each row (row starts are recomputed directly, so rounding
// drift is bounded by one row). Double precision is kept throughout; the weights
// can still differ from direct division by about an ulp, which only matters for a
// pixel centre within ~1e-12 of the tolerance boundary or a height whose last
// float bit flips.
template<class Hit> void scan_terrain_triangle(terrain_vertex a, terrain_vertex b, terrain_vertex c, int width, Hit hit) {
 double det = (b.z - c.z) * (a.x - c.x) + (c.x - b.x) * (a.z - c.z);
 if (std::abs(det) < 1e-12) return;
 int loX = std::max(0, int(std::ceil(std::min({a.x, b.x, c.x}) - .5)));
 int hiX = std::min(width - 1, int(std::floor(std::max({a.x, b.x, c.x}) - .5)));
 int loZ = std::max(0, int(std::ceil(std::min({a.z, b.z, c.z}) - .5)));
 int hiZ = std::min(width - 1, int(std::floor(std::max({a.z, b.z, c.z}) - .5)));
 if (loX > hiX || loZ > hiZ) return;
 double invDet = 1.0 / det;
 double duDx = (b.z - c.z) * invDet, duDz = (c.x - b.x) * invDet;
 double dvDx = (c.z - a.z) * invDet, dvDz = (a.x - c.x) * invDet;
 double startX = loX + .5 - c.x;
 for (int iz = loZ; iz <= hiZ; iz++) {
  double u = duDx * startX + duDz * (iz + .5 - c.z);
  double v = dvDx * startX + dvDz * (iz + .5 - c.z);
  for (int ix = loX; ix <= hiX; ix++) {
   double hitU = u, hitV = v; u += duDx; v += dvDx;
   if (hitU < -.000001 || hitV < -.000001 || hitU + hitV > 1.000001) continue;
   hit(ix, iz, hitU, hitV);
  }
 }
}
inline float terrain_height(terrain_vertex a, terrain_vertex b, terrain_vertex c, double u, double v) {
 return float(u * a.y + v * b.y + (1 - u - v) * c.y);
}
// OBJ numeric fields are ASCII and need neither per-line streams nor token strings.
// strtod preserves the previous double-precision parsing and accepts exponents.
inline double terrain_number(const char*& p){char* end=nullptr;double value=std::strtod(p,&end);if(end==p||!std::isfinite(value))throw std::runtime_error("Invalid OBJ number");p=end;return value;}
inline int terrain_index(const char*& p){while(*p==' '||*p=='\t')p++;char* end=nullptr;long value=std::strtol(p,&end,10);if(end==p||value<=0||value>INT32_MAX)throw std::runtime_error("Invalid OBJ index");p=end;return int(value)-1;}
inline void terrain_token_end(const char*& p){while(*p&&*p!=' '&&*p!='\t')p++;}
// JSON escaping keeps acknowledgment paths exact even for unusual filenames.
inline std::string jsonPath(const std::string& value) {
 std::ostringstream out; out << '"'; for (unsigned char c : value) {
  if (c == '"' || c == '\\') out << '\\' << c;
  else if (c < 32) out << "\\u" << std::hex << std::setw(4) << std::setfill('0') << int(c) << std::dec;
  else out << c;
 } out << '"'; return out.str();
}
