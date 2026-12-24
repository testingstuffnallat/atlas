// Build a compact indexed 3D viewing mesh from extracted terrain triangles.
// Vertex clustering bounds GPU storage; source geometry is never inferred from a height map.
#include "terrain_mesh_io.h"
#include <algorithm>
#include <array>
#include <atomic>
#include <chrono>
#include <condition_variable>
#include <deque>
#include <exception>
#include <memory>
#include <mutex>
#include <optional>
#include <thread>
#include <unordered_set>
#include <cmath>
#include <cstdint>
#include <cstring>
#include <filesystem>
#include <fstream>
#include <iostream>
#include <sstream>
#include <stdexcept>
#include <string>
#include <vector>
#include <utility>
using namespace std;
struct V {double x=0,y=0,z=0; V operator-(V b)const{return{x-b.x,y-b.y,z-b.z};}};
V cross(V a,V b){return{a.y*b.z-a.z*b.y,a.z*b.x-a.x*b.z,a.x*b.y-a.y*b.x};}
struct Key {int x,y,z; bool operator==(const Key& b)const{return x==b.x&&y==b.y&&z==b.z;}};
struct Hash {size_t operator()(Key k)const{return size_t(uint32_t(k.x)*73856093u)^size_t(uint32_t(k.y)*19349663u)^size_t(uint32_t(k.z)*83492791u);}};
struct Vertex {V sum,normal;uint64_t count=0;};
struct Face {array<uint32_t,3> ids;bool operator==(const Face& b)const{return ids==b.ids;}};
struct FaceHash {size_t operator()(const Face& f)const{return size_t(f.ids[0])*73856093u ^ size_t(f.ids[1])*19349663u ^ size_t(f.ids[2])*83492791u;}};
// Flat lookup tables avoid one heap allocation and pointer chase per cell/face.
// Rehashing preserves assigned IDs; insertion order and geometry sums are unchanged.
template<class T,class H> class FlatIndex {
 struct Slot {T key;uint32_t value=UINT32_MAX;};
 vector<Slot> slots;size_t count=0;
 // xxHash64 avalanche: one multiply, and every input bit reaches the low
 // bits used for slot selection, so clustered cell keys and sequential
 // face IDs still spread across the table.
 static size_t hash(const T& key){uint64_t h=H{}(key);h^=h>>32;h*=0xd6e8feb86659fd93ULL;h^=h>>32;return size_t(h);}
 void grow(){auto old=std::move(slots);slots.resize(old.empty()?65536:old.size()*2);for(auto& item:old)if(item.value!=UINT32_MAX){size_t i=hash(item.key)&(slots.size()-1);while(slots[i].value!=UINT32_MAX)i=(i+1)&(slots.size()-1);slots[i]=item;}}
 public:
 uint32_t intern(const T& key,uint32_t next,bool& added){
  if(slots.empty()||(count+1)*10>slots.size()*7)grow();
  size_t i=hash(key)&(slots.size()-1);while(slots[i].value!=UINT32_MAX){if(slots[i].key==key){added=false;return slots[i].value;}i=(i+1)&(slots.size()-1);}
  slots[i].key=key;slots[i].value=next;count++;added=true;return next;
 }
};
string json(const string& value){string s="\"";for(unsigned char c:value){if(c=='\\'||c=='\"'){s+='\\';s+=c;}else if(c<32){const char* h="0123456789abcdef";s+="\\u00";s+=h[c>>4];s+=h[c&15];}else s+=c;}return s+'\"';}
// Tile keys become file names and index identities. Keys differing only
// by case collide on case-insensitive filesystems (and in the index on
// every filesystem), so identity comparison folds ASCII case.
string foldedKey(string key){for(char& c:key)if(c>='A'&&c<='Z')c=char(c-'A'+'a');return key;}
// Orient and validate a source triangle once, then share the result between
// the overview and detail meshes. Returns false for degenerate triangles,
// which are counted as source but never validated or added (as before).
bool prepareTriangle(V a,V b,V c,double ny,array<V,3>& points,V& normal){
 V n=cross(b-a,c-a);double length=sqrt(n.x*n.x+n.y*n.y+n.z*n.z);if(length<1e-12)return false;
 if(n.y*ny<0){n={-n.x,-n.y,-n.z};swap(b,c);}
 for(V p:{a,b,c})if(!isfinite(p.x)||!isfinite(p.y)||!isfinite(p.z)||abs(p.x)>10000||abs(p.y)>10000||abs(p.z)>10000)throw runtime_error("Invalid terrain vertex");
 points={a,b,c};normal={n.x/length,n.y/length,n.z/length};return true;
}
struct Mesh {
 double cell,invCell;bool pow2Cell; V lo,hi; FlatIndex<Key,Hash> cells; vector<Vertex> vertices; vector<uint32_t> indices; uint64_t source=0; FlatIndex<Face,FaceHash> seen;
 // Direct-mapped key->id cache: adjacent triangles usually reuse vertices,
 // and IDs never change once assigned, so a hit returns exactly the ID the
 // flat table would. Misses fall through to the table and refill the slot.
 struct CacheEntry {Key key{0,0,0};uint32_t id=UINT32_MAX;};
 array<CacheEntry,1024> cache;
 explicit Mesh(double value):cell(value),invCell(1.0/value){
  // Multiplying by the reciprocal is exact only for power-of-two cells
  // (8/4/2/1/0.5/0.25 m in practice); other cells keep the division so
  // floor() boundaries cannot move by one ulp.
  int exponent;pow2Cell=frexp(value,&exponent)==0.5;
 }
 Key keyFor(V p)const{
  if(pow2Cell)return{int(floor(p.x*invCell)),int(floor(p.y*invCell)),int(floor(p.z*invCell))};
  return{int(floor(p.x/cell)),int(floor(p.y/cell)),int(floor(p.z/cell))};
 }
 uint32_t internVertex(Key k){
  uint32_t h=uint32_t(k.x)*0x9e3779b1u^uint32_t(k.y)*0x85ebca6bu^uint32_t(k.z)*0xc2b2ae35u;h^=h>>16;
  CacheEntry& slot=cache[h&(cache.size()-1)];
  if(slot.id!=UINT32_MAX&&slot.key==k)return slot.id;
  bool added;uint32_t id=cells.intern(k,uint32_t(vertices.size()),added);
  if(added){if(vertices.size()>=10000000)throw runtime_error("3D mesh exceeds viewing budget");vertices.push_back({});}
  slot={k,id};return id;
 }
 void add(const array<V,3>& points,V n){
   array<uint32_t,3> ids;
   for(int j=0;j<3;j++){
    V p=points[j];ids[j]=internVertex(keyFor(p));
    auto& v=vertices[ids[j]];v.sum.x+=p.x;v.sum.y+=p.y;v.sum.z+=p.z;v.normal.x+=n.x;v.normal.y+=n.y;v.normal.z+=n.z;v.count++;
   }
   if(ids[0]==ids[1]||ids[1]==ids[2]||ids[0]==ids[2])return;
   Face face{ids}; // Sorting network; IDs are distinct here.
   if(face.ids[0]>face.ids[1])swap(face.ids[0],face.ids[1]);
   if(face.ids[1]>face.ids[2])swap(face.ids[1],face.ids[2]);
   if(face.ids[0]>face.ids[1])swap(face.ids[0],face.ids[1]);
   bool added;seen.intern(face,0,added);if(!added)return;
   if(indices.size()>=36000000)throw runtime_error("3D mesh exceeds viewing budget");
   indices.push_back(ids[0]);indices.push_back(ids[1]);indices.push_back(ids[2]);
  }

 void write(const filesystem::path& target){
 if(indices.empty())throw runtime_error("No viewable terrain triangles");
 // Assemble the whole file in one contiguous buffer and write it in a
 // single call: magic, counts, bounds, vertices, indices, all little-endian.
 vector<uint32_t> words(10+vertices.size()*6+indices.size());
 memcpy(words.data(),"ATLAS3D1",8);words[2]=uint32_t(vertices.size());words[3]=uint32_t(indices.size());
 lo={1e9,1e9,1e9};hi={-1e9,-1e9,-1e9};
 uint32_t* vertexWords=words.data()+10;
 for(size_t i=0;i<vertices.size();i++){
  auto& v=vertices[i];V p{v.sum.x/v.count,v.sum.y/v.count,v.sum.z/v.count};
  double n=sqrt(v.normal.x*v.normal.x+v.normal.y*v.normal.y+v.normal.z*v.normal.z);n=max(n,1e-9);
  float data[6]={float(p.x),float(p.y),float(p.z),float(v.normal.x/n),float(v.normal.y/n),float(v.normal.z/n)};
  memcpy(vertexWords+i*6,data,sizeof(data));
  lo={min(lo.x,p.x),min(lo.y,p.y),min(lo.z,p.z)};hi={max(hi.x,p.x),max(hi.y,p.y),max(hi.z,p.z)};
 }
 float bounds[6]={float(lo.x),float(lo.y),float(lo.z),float(hi.x),float(hi.y),float(hi.z)};
 memcpy(words.data()+4,bounds,sizeof(bounds));
 uint32_t* indexWords=vertexWords+vertices.size()*6;
 memcpy(indexWords,indices.data(),indices.size()*sizeof(uint32_t));
 // Averaging a cell can reverse a small triangle. Resolve final winding after positions settle.
 auto vertexFloat=[&](uint32_t id,int component){float f;memcpy(&f,vertexWords+size_t(id)*6+component,sizeof(f));return f;};
 for(size_t i=0;i<indices.size();i+=3){
  uint32_t ia=indexWords[i],ib=indexWords[i+1],ic=indexWords[i+2];
  float ax=vertexFloat(ia,0),ay=vertexFloat(ia,1),az=vertexFloat(ia,2);
  float bx=vertexFloat(ib,0),by=vertexFloat(ib,1),bz=vertexFloat(ib,2);
  float cx=vertexFloat(ic,0),cy=vertexFloat(ic,1),cz=vertexFloat(ic,2);
  V n=cross(V{bx-ax,by-ay,bz-az},V{cx-ax,cy-ay,cz-az});
  if(n.x*(vertexFloat(ia,3)+vertexFloat(ib,3)+vertexFloat(ic,3))
    +n.y*(vertexFloat(ia,4)+vertexFloat(ib,4)+vertexFloat(ic,4))
    +n.z*(vertexFloat(ia,5)+vertexFloat(ib,5)+vertexFloat(ic,5))<0)swap(indexWords[i+1],indexWords[i+2]);
 }
 // Numeric words are little-endian on disk; byte-swap them on big-endian
 // hosts (the magic bytes stay as they are).
 uint32_t endian=1;
 if(*reinterpret_cast<unsigned char*>(&endian)!=1)
  for(size_t i=2;i<words.size();i++){uint32_t w=words[i];words[i]=(w>>24)|((w>>8)&0xff00u)|((w<<8)&0xff0000u)|(w<<24);}
 filesystem::create_directories(target.parent_path());ofstream out(target,ios::binary);
 out.write(reinterpret_cast<const char*>(words.data()),streamsize(words.size()*sizeof(uint32_t)));
 if(!out)throw runtime_error("Cannot write 3D mesh");
 }
};
// Detail tiles are independent per source batch, so they are the shardable
// part of this consumer: each tile is built from its batch's prepared
// triangles in the original order, by whichever worker picks the job up,
// and written to its own file. The overview mesh is not sharded. Its
// vertex IDs are first-seen order, its position/normal sums accumulate in
// triangle order, and its face dedupe keeps the first occurrence, so any
// split would need a merge that replays those orders exactly to stay
// byte-identical; the main thread therefore keeps consuming batches in
// order for the overview (reading and preparing each triangle once),
// and only the per-batch tile build moves to workers, fed with the
// prepared triangles. Tile records and the streaming acknowledgements
// are still emitted in batch order, and an
// acknowledgement still means the tile file is complete, so the
// coordinator's compression and batch-unlink rules are unchanged.
struct Prepared {array<V,3> points;V normal;};
struct TileJob {
 string path,key,record;filesystem::path target;uint64_t source=0;
 vector<Prepared> triangles;bool hasRecord=false,done=false;exception_ptr error;
};
// Read one source batch (binary atlasmesh or Mini2 OBJ chunk) and visit
// every triangle in file order.
template<class Triangle> void readBatch(const string& path,Triangle triangle){
 if(filesystem::path(path).extension()==".atlasmesh"){
  read_terrain_triangles(path,[&](const float* values){triangle(V{values[0],values[1],values[2]},V{values[3],values[4],values[5]},V{values[6],values[7],values[8]},values[9]+values[10]+values[11]);});
 }else{
  int cx,cy,cz;string name=filesystem::path(path).stem().string();if(sscanf(name.c_str(),"Chunk-%d-%d-%d",&cx,&cy,&cz)!=3)throw runtime_error("Invalid Mini2 chunk name");
  ifstream f(path);if(!f)throw runtime_error("Cannot read mesh");vector<V> points;string line;
  while(getline(f,line)){
   const char* text=line.c_str();while(*text==' '||*text=='\t')text++;
   if(line.size()>2&&text[0]=='v'&&(text[1]==' '||text[1]=='\t')){text+=2;V v;v.x=terrain_number(text);v.y=terrain_number(text);v.z=terrain_number(text);points.push_back({(cx*32-v.x)*4-2048,(cy*32+v.y)*4-3040,(cz*32+v.z)*4-2048});}
   else if(line.size()>2&&text[0]=='f'&&(text[1]==' '||text[1]=='\t')){text+=2;array<V,3> p;for(int j=0;j<3;j++){int id=terrain_index(text);if(id>=int(points.size()))throw runtime_error("Invalid OBJ face");p[j]=points[id];terrain_token_end(text);}triangle(p[0],p[1],p[2],0);}
  }
 }
}
struct TilePool {
 double detail;string outputDir;size_t bound;
 mutex lock;condition_variable ready,finished;deque<shared_ptr<TileJob>> queue;
 unordered_set<string> claimed;atomic<bool> abort{false};bool stopping=false;
 vector<thread> workers;
 TilePool(double detailValue,string output,size_t queueBound)
  :detail(detailValue),outputDir(std::move(output)),bound(queueBound){}
 // Returns how many workers actually started. Thread creation can fail on
 // hosts whose C++ runtime was linked without thread support; zero means
 // the caller keeps the original serial tile build.
 size_t start(size_t count){
  for(size_t i=0;i<count;i++){
   try{workers.emplace_back([this]{run();});}
   catch(...){break;}
  }
  return workers.size();
 }
 void submit(shared_ptr<TileJob> job){
  {lock_guard<mutex> guard(lock);queue.push_back(std::move(job));}
  ready.notify_one();
 }
 void run(){
  while(true){
   shared_ptr<TileJob> job;
   {unique_lock<mutex> guard(lock);
    ready.wait(guard,[this]{return stopping||!queue.empty();});
    if(queue.empty())return;
    job=queue.front();queue.pop_front();}
   if(!abort.load()){
    try{build(job);}
    catch(...){job->error=current_exception();abort.store(true);}
   }
   {lock_guard<mutex> guard(lock);job->done=true;}
   finished.notify_all();
  }
 }
 void build(const shared_ptr<TileJob>& job){
  Mesh tile(detail);tile.source=job->source;
  for(auto& triangle:job->triangles)tile.add(triangle.points,triangle.normal);
  vector<Prepared>().swap(job->triangles);
  if(tile.indices.empty())return;
  // Claim the key under the lock so two batches with the same stem cannot
  // both pass the duplicate check; an empty tile claims nothing, matching
  // the serial build, where only a written file makes a later key a
  // duplicate.
  {lock_guard<mutex> guard(lock);
   if(claimed.count(foldedKey(job->key))||filesystem::exists(job->target)||filesystem::exists(job->target.string()+".z"))
    throw runtime_error("Duplicate tile key: "+job->key);
   claimed.insert(foldedKey(job->key));}
  tile.write(job->target);
  ostringstream record;record<<"{\"key\":"<<json(job->key)<<",\"file\":"<<json(filesystem::relative(job->target,outputDir).generic_string())<<",\"cell_metres\":"<<detail<<",\"source_triangles\":"<<tile.source<<",\"vertices\":"<<tile.vertices.size()<<",\"indices\":"<<tile.indices.size()<<",\"triangles\":"<<tile.indices.size()/3<<",\"bounds\":["<<tile.lo.x<<","<<tile.lo.y<<","<<tile.lo.z<<","<<tile.hi.x<<","<<tile.hi.y<<","<<tile.hi.z<<"]}";
  job->record=record.str();job->hasRecord=true;
 }
 bool isDone(const shared_ptr<TileJob>& job){
  lock_guard<mutex> guard(lock);return job->done;
 }
 void waitDone(const shared_ptr<TileJob>& job){
  unique_lock<mutex> guard(lock);
  finished.wait(guard,[&]{return job->done;});
 }
 void stop(){
  {lock_guard<mutex> guard(lock);stopping=true;}
  ready.notify_all();
  for(auto& worker:workers)if(worker.joinable())worker.join();
  workers.clear();
 }
 ~TilePool(){stop();}
};
// Streaming input lines, fed by a reader thread. The main thread must
// never block in getline while tile jobs are pending: acknowledgements
// are emitted from the main thread, and the coordinator only dispatches
// more batches (and only closes this stream at the end) once earlier
// batches are acknowledged. Blocking on the next line with completed
// tiles unacknowledged therefore deadlocks the pipeline, most visibly
// on the final batches, where no next line ever arrives.
struct LineQueue {
 mutex lock;condition_variable ready;deque<optional<string>> lines;
 void push(optional<string> line){
  {lock_guard<mutex> guard(lock);lines.push_back(std::move(line));}
  ready.notify_one();
 }
 // False on timeout; on success `line` is the next path, or nullopt at EOF.
 bool pop(optional<string>& line,chrono::milliseconds timeout){
  unique_lock<mutex> guard(lock);
  if(!ready.wait_for(guard,timeout,[this]{return !lines.empty();}))return false;
  line=std::move(lines.front());lines.pop_front();return true;
 }
};
int main(int argc,char**argv){try{
 if(argc<3)throw runtime_error("build_view_mesh <mesh-list|-> <output directory> [cell metres] [--tiles directory --detail metres] [--threads count]");
 double cell=8,detail=1;string tiles;int threads=-1;int arg=3;if(arg<argc&&string(argv[arg]).rfind("--",0)!=0)cell=stod(argv[arg++]);
 while(arg<argc){string flag=argv[arg++];if(arg>=argc)throw runtime_error("Missing mesh option value");if(flag=="--tiles")tiles=argv[arg++];else if(flag=="--detail")detail=stod(argv[arg++]);else if(flag=="--threads")threads=stoi(argv[arg++]);else throw runtime_error("Unknown mesh option: "+flag+" (build_view_mesh helper is out of date; rebuild it from tools/build_view_mesh.cpp)");}
 if(!isfinite(cell)||cell<1||cell>32||!isfinite(detail)||detail<.25||detail>32)throw runtime_error("Invalid view mesh detail");
 if(threads<-1||threads>16)throw runtime_error("Invalid view mesh thread count");
 ifstream filelist;if(string(argv[1])!="-"){filelist.open(argv[1]);if(!filelist)throw runtime_error("Cannot read mesh list");}istream& list=string(argv[1])=="-"?cin:filelist;
 bool streaming=string(argv[1])=="-";
 // Tile workers beyond the main (overview) thread. The coordinator passes
 // an explicit budget; direct runs default to a share of the machine,
 // leaving cores for the rasterizers that run beside this builder.
 size_t tileWorkers=0;
 if(!tiles.empty()){
  if(threads>=0)tileWorkers=size_t(threads);
  else{unsigned hw=thread::hardware_concurrency();tileWorkers=hw<=1?0:min<size_t>(3,max<size_t>(1,(hw-1)/2));}
 }
 unique_ptr<TilePool> pool;
 if(tileWorkers){
  // Create the tile directory once here so workers never race to create it.
  filesystem::create_directories(tiles);
  pool=make_unique<TilePool>(detail,argv[2],max<size_t>(4,tileWorkers*2));
  if(!pool->start(tileWorkers))pool.reset();
 }
 Mesh overview(cell);uint64_t meshes=0;string path;vector<string> tileRecords;unordered_set<string> seenTileKeys;
 deque<shared_ptr<TileJob>> pending;
 auto collect=[&](bool wait){
  while(!pending.empty()&&(wait||pool->isDone(pending.front()))){
   auto job=pending.front();
   if(wait)pool->waitDone(job);
   pending.pop_front();
   if(job->error)rethrow_exception(job->error);
   if(job->hasRecord)tileRecords.push_back(job->record);
   if(streaming)cout<<"{\"consumed\":"<<json(job->path)<<"}"<<endl;
   if(!wait)continue;
   break;
  }
 };
 // With a tile pool on a stream, read lines on a side thread so waiting
 // for the next batch still collects finished tiles and emits their
 // acknowledgements promptly (see LineQueue). The reader is detached:
 // on an error path it may still be blocked in getline, and process
 // exit ends it; on the normal path it has already queued EOF.
 shared_ptr<LineQueue> lineQueue;
 if(streaming&&pool){
  lineQueue=make_shared<LineQueue>();
  thread([lineQueue]{
   string line;
   while(getline(cin,line))lineQueue->push(line);
   lineQueue->push(nullopt);
  }).detach();
 }
 auto nextPath=[&]() -> bool {
  if(!lineQueue)return bool(getline(list,path));
  while(true){
   collect(false);
   optional<string> line;
   if(lineQueue->pop(line,chrono::milliseconds(1))){
    if(!line)return false;
    path=*line;return true;
   }
  }
 };
 try{
 while(nextPath()){
  Mesh tile(detail);
  shared_ptr<TileJob> job;
  if(pool){
   job=make_shared<TileJob>();job->path=path;
   job->key=filesystem::path(path).stem().string();
   job->target=filesystem::path(tiles)/(job->key+".bin");
  }
  readBatch(path,[&](V a,V b,V c,double ny){
   overview.source++;if(!tiles.empty())tile.source++;
   array<V,3> points;V normal;
   if(!prepareTriangle(a,b,c,ny,points,normal))return;
   overview.add(points,normal);
   if(job)job->triangles.push_back({points,normal});
   else if(!tiles.empty())tile.add(points,normal);
  });

  meshes++;
  if(job){
   job->source=tile.source;
   // Bound prepared geometry waiting on workers; waiting for the oldest
   // job also emits its acknowledgement, which is what lets the
   // coordinator dispatch further batches.
   while(pending.size()>=pool->bound)collect(true);
   pending.push_back(job);pool->submit(job);
   collect(false);
  }else{
   if(!tiles.empty()&&!tile.indices.empty()){
    string key=filesystem::path(path).stem().string();filesystem::path target=filesystem::path(tiles)/(key+".bin");if(seenTileKeys.count(foldedKey(key))||filesystem::exists(target)||filesystem::exists(target.string()+".z"))throw runtime_error("Duplicate tile key: "+key);seenTileKeys.insert(foldedKey(key));tile.write(target);
    ostringstream record;record<<"{\"key\":"<<json(key)<<",\"file\":"<<json(filesystem::relative(target,argv[2]).generic_string())<<",\"cell_metres\":"<<detail<<",\"source_triangles\":"<<tile.source<<",\"vertices\":"<<tile.vertices.size()<<",\"indices\":"<<tile.indices.size()<<",\"triangles\":"<<tile.indices.size()/3<<",\"bounds\":["<<tile.lo.x<<","<<tile.lo.y<<","<<tile.lo.z<<","<<tile.hi.x<<","<<tile.hi.y<<","<<tile.hi.z<<"]}";tileRecords.push_back(record.str());
   }
   if(streaming)cout<<"{\"consumed\":"<<json(path)<<"}"<<endl;
  }
 }
 while(!pending.empty())collect(true);
 }catch(...){
  if(pool){pool->abort.store(true);pool->stop();}
  throw;
 }
 if(pool)pool->stop();
 overview.write(filesystem::path(argv[2])/"terrain.bin");
 ofstream report(filesystem::path(argv[2])/"index.json");report<<"{\"version\":1,\"cell_metres\":"<<cell<<",\"source_triangles\":"<<overview.source<<",\"vertices\":"<<overview.vertices.size()<<",\"triangles\":"<<overview.indices.size()/3<<",\"meshes\":"<<meshes;
 if(!tiles.empty()){report<<",\"detail_metres\":"<<detail<<",\"tiles\":[";for(size_t i=0;i<tileRecords.size();i++){if(i)report<<",";report<<tileRecords[i];}report<<"]";}report<<"}";if(!report)throw runtime_error("Cannot write 3D index");return 0;
}catch(const exception& e){cerr<<e.what()<<'\n';return 1;}}
