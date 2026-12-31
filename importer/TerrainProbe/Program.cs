// Authored offline adapter: the selected game's managed mesher supplies terrain geometry.
// Game assemblies are resolved from the selected installation and are never redistributed.
using System.Reflection;
using System.IO.Compression;
using System.Runtime.InteropServices;
using System.Buffers.Binary;
using System.Runtime.CompilerServices;
using System.Runtime.Loader;
using System.Text;
using System.Text.Json;
using UnityEngine;

internal static class Program
{
    static int Main(string[] args)
    {
        try
        {
            if (args.Length < 3) throw new ArgumentException("TerrainProbe <game data folder> <output folder> <metadata.json> [batch-x,batch-y,batch-z]");
            var managed = Path.GetFullPath(Path.Combine(args[0], "Managed"));
            AssemblyLoadContext.Default.Resolving += (context, name) =>
            {
                var file = Path.Combine(managed, name.Name + ".dll");
                return File.Exists(file) ? context.LoadFromAssemblyPath(file) : null;
            };
            return Run(args);
        }
        catch (Exception e) { Console.Error.WriteLine(e); return 1; }
    }
    [MethodImpl(MethodImplOptions.NoInlining)]
    static int Run(string[] args) => Terrain.Run(args);
}

// Byte-exact density records stay in bounded batch caches. Coordinates are native one-metre voxels.
internal sealed class Terrain : IVoxeland, IVoxelandChunk
{
    readonly string cache;
    readonly int[] dims;
    // Meshing touches at most the eight batches around a tree's three-metre
    // halo at once, so sixteen LRU entries keep that neighbourhood (and the
    // next batch's) resident without retaining thirty-two batches in every
    // worker process. Material sampling reuses the same bounded cache.
    const int BatchCacheCapacity = 16;
    readonly Dictionary<(int, int, int), LinkedListNode<((int, int, int) Key, byte[][] Batch)>> batches = new(BatchCacheCapacity);
    readonly LinkedList<((int, int, int) Key, byte[][] Batch)> order = new();
    // RasterizeVoxels and material probes ask for many trees from one batch
    // in a row; remember it instead of hashing the key for every tree. The
    // only eviction path is a Batch() load, which replaces this entry, so it
    // can never point at an evicted batch.
    int lastBatchX = int.MinValue, lastBatchY, lastBatchZ;
    byte[][]? lastBatch;
    // Likewise, consecutive Voxel() probes usually stay inside one tree.
    int lastTreeX = int.MinValue, lastTreeY, lastTreeZ;
    byte[]? lastTree;
    // WriteTree accumulates faces here and flushes in large writes instead
    // of one 384-byte BinaryWriter.Write per face.
    readonly byte[] faceBuffer = new byte[128 * 384];
    readonly Vector3 origin;
    bool selfTest;
    public VoxelandChunkWorkspace ws { get; } = new();
    public List<VoxelandChunk.TypeUse> usedTypes { get; } = new();
    public IVoxeland land => this;
    public int downsamples => 0;
    public int offsetX { get; private set; }
    public int offsetY { get; private set; }
    public int offsetZ { get; private set; }
    public int meshRes => 32;
    public bool skipHiRes => false;
    public float surfaceDensityValue => 0;
    public bool disableGrass => true;
    public bool debugThoroughTopologyChecks => false;
    public bool debugBlocky => false;
    public bool debugLogMeshing => false;
    public bool debugOneType => false;
    public VoxelandNormalsSmooth normalsSmooth => VoxelandNormalsSmooth.mesh;
    public Voxeland.FaceCreator faceCreator => null!;
    public VoxelandBlockType[] types { get; }
    public Int3 meshMins => new(-1);
    public Int3 meshMaxs => new(-1);
    public VoxelandData data => null!;
    public bool IsLimitedMeshing() => false;
    public void OnTypeUsed(byte type) => VoxelandChunk.OnTypeUsed(usedTypes, type);
    public bool IsBlockVisible(int x, int y, int z) => VoxelandChunk.IsBlockVisible(meshRes, x, y, z);
    public Vector3 ComputeSurfaceIntersection(Vector3 a, Vector3 b, byte da, byte db) => VoxelandChunk.ComputeSurfaceIntersection(a, b, da, db, 0, 0);
#if BELOW_ZERO
    public IEnumerable<VoxelandChunk.GrassPos> EnumerateGrass(VoxelandGrassTypeBase settings, byte filter, int seed, double reduction) => Array.Empty<VoxelandChunk.GrassPos>();
#else
    public IEnumerable<VoxelandChunk.GrassPos> EnumerateGrass(VoxelandTypeBase settings, byte filter, int seed, double reduction) => Array.Empty<VoxelandChunk.GrassPos>();
#endif
    Terrain(string game, string metadata)
    {
        using var meta = JsonDocument.Parse(File.ReadAllText(metadata));
        // Bind the world to the metadata's game profile instead of
        // accepting whichever sole CompiledOctreesCache exists: an
        // installation carrying both worlds must mesh the selected
        // game's terrain, never the other game's.
        string? gameId = meta.RootElement.TryGetProperty("game_id", out var idElement)
            && idElement.ValueKind == JsonValueKind.String
            ? idElement.GetString()
            : null;
        string? worldFolder = gameId switch
        {
            "subnautica" => "Build18",
            "below-zero" => "Expansion",
            null or "" => null,
            _ => throw new InvalidDataException($"Unknown game id in terrain metadata: {gameId}"),
        };
        // Metadata also records the profile's world_folder; when
        // both are present they must agree, never silently mesh the
        // other game's world.
        string? recordedFolder = meta.RootElement.TryGetProperty("world_folder", out var folderElement)
            && folderElement.ValueKind == JsonValueKind.String
            ? folderElement.GetString()
            : null;
        if (!string.IsNullOrEmpty(recordedFolder))
        {
            if (recordedFolder != Path.GetFileName(recordedFolder))
                throw new InvalidDataException("Invalid terrain world folder in metadata.");
            if (worldFolder != null && recordedFolder != worldFolder)
                throw new InvalidDataException($"Terrain metadata game {gameId} expects world {worldFolder}, not {recordedFolder}.");
            worldFolder = recordedFolder;
        }
        var unmanaged = Path.Combine(game, "StreamingAssets", "SNUnmanagedData");
        string root;
        if (worldFolder != null)
        {
            root = Path.Combine(unmanaged, worldFolder);
            if (!Directory.Exists(Path.Combine(root, "CompiledOctreesCache")))
                throw new InvalidDataException($"Expected terrain world {worldFolder} in the selected installation.");
        }
        else
        {
            // Legacy metadata without a game id: only an unambiguous
            // sole world is acceptable.
            var roots = Directory.GetDirectories(unmanaged)
                .Where(p => Directory.Exists(Path.Combine(p, "CompiledOctreesCache"))).ToArray();
            if (roots.Length != 1) throw new InvalidDataException("Expected one terrain world in the selected installation.");
            root = roots[0];
        }
        cache = Path.Combine(root, "CompiledOctreesCache");
        // index.txt is escaped text in this shipped world, rather than ordinary physical lines.
        var lines = File.ReadAllText(Path.Combine(root, "index.txt")).Replace("\\r\\n", "\n").Split('\n');
        if (lines.Length < 5) throw new InvalidDataException("Unsupported terrain tree/batch dimensions.");
        dims = lines[2].Split(' ', StringSplitOptions.RemoveEmptyEntries).Select(int.Parse).ToArray();
        // World dimensions come from the index; only the structural
        // 32-metre tree and 5x5x5 batch this adapter meshes are fixed.
        if (dims.Length != 3 || dims.Any(d => d <= 0 || d > 4096) || lines[3].Trim() != "32" || lines[4].Trim() != "5 5 5") throw new InvalidDataException("Unsupported terrain tree/batch dimensions.");
        var o = meta.RootElement.GetProperty("origin"); origin = new(o[0].GetSingle(), o[1].GetSingle(), o[2].GetSingle());
        types = Enumerable.Range(0, 256).Select(_ => new VoxelandBlockType()).ToArray();
        ws.rws = new Voxeland.RasterWorkspace();
    }
    byte[][] Batch(int x, int y, int z)
    {
        if (x == lastBatchX && y == lastBatchY && z == lastBatchZ && lastBatch != null) return lastBatch;
        var key = (x, y, z);
        if (batches.TryGetValue(key, out var node))
        {
            // True LRU: a hit makes this the newest entry, so loading halo
            // neighbours cannot evict the batch currently being meshed.
            order.Remove(node); order.AddLast(node);
            lastBatchX = x; lastBatchY = y; lastBatchZ = z; lastBatch = node.Value.Batch;
            return lastBatch;
        }
        var result = new byte[125][];
        var file = Path.Combine(cache, $"compiled-batch-{x}-{y}-{z}.optoctrees");
        if (File.Exists(file))
        {
            // Parse the whole file from one read instead of a BinaryReader
            // call per tree. Out-of-world trees have no record in the
            // file; every present tree is a little-endian node count
            // followed by 4-byte nodes. A count of zero is an air tree,
            // versions newer than 4 keep the same layout, and trailing
            // bytes are ignored, matching the game's reader.
            byte[] raw = File.ReadAllBytes(file);
            if (raw.Length < 4) throw new EndOfStreamException($"Truncated terrain batch: {file}");
            int version = BinaryPrimitives.ReadInt32LittleEndian(raw);
            // The game regenerates below version 4 and accepts newer;
            // match it, warning instead of rejecting a future format
            // whose layout may still parse.
            if (version < 4) throw new InvalidDataException($"Unsupported terrain version: {file}");
            if (version > 4) Console.Error.WriteLine($"Terrain batch version {version} is newer than verified version 4: {file}");
            int position = 4;
            for (int a = 0; a < 5; a++) for (int b = 0; b < 5; b++) for (int c = 0; c < 5; c++)
                    {
                        if (x * 5 + a >= dims[0] || y * 5 + b >= dims[1] || z * 5 + c >= dims[2]) continue;
                        if (position + 2 > raw.Length) throw new EndOfStreamException($"Truncated terrain tree: {file}");
                        int count = BinaryPrimitives.ReadUInt16LittleEndian(raw.AsSpan(position));
                        // count == 0 is an empty (all-air) tree, as the
                        // game writes for uniform air.
                        if (raw.Length - position - 2 < count * 4) throw new InvalidDataException($"Truncated terrain tree: {file}");
                        if (count > 0) result[a * 25 + b * 5 + c] = raw.AsSpan(position + 2, count * 4).ToArray();
                        position += 2 + count * 4;
                    }
            if (position != raw.Length) Console.Error.WriteLine($"Ignoring {raw.Length - position} trailing terrain bytes: {file}");
        }
        batches[key] = order.AddLast((key, result));
        if (order.Count > BatchCacheCapacity)
        {
            var oldest = order.First!;
            order.RemoveFirst(); batches.Remove(oldest.Value.Key);
        }
        lastBatchX = x; lastBatchY = y; lastBatchZ = z; lastBatch = result;
        return result;
    }
    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    byte[]? Tree(int tx, int ty, int tz)
    {
        if (tx < 0 || ty < 0 || tz < 0 || tx >= dims[0] || ty >= dims[1] || tz >= dims[2]) return null;
        return Batch(tx / 5, ty / 5, tz / 5)[tx % 5 * 25 + ty % 5 * 5 + tz % 5];
    }
    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    static bool Solid(byte type, byte density) => density == 0 ? type > 0 : density >= 126;
    (byte type, byte density) Voxel(int x, int y, int z)
    {
        if (selfTest) return y <= 10 ? ((byte)1, y == 10 ? (byte)189 : (byte)0) : ((byte)0, y == 11 ? (byte)63 : (byte)0);
        if (x < 0 || y < 0 || z < 0 || x >= dims[0] * 32 || y >= dims[1] * 32 || z >= dims[2] * 32) return (0, 0);
        int tx = x >> 5, ty = y >> 5, tz = z >> 5;
        byte[]? nodes;
        if (tx == lastTreeX && ty == lastTreeY && tz == lastTreeZ) nodes = lastTree;
        else
        {
            nodes = Tree(tx, ty, tz);
            lastTreeX = tx; lastTreeY = ty; lastTreeZ = tz; lastTree = nodes;
        }
        if (nodes == null) return (0, 0);
        int node = 0;
        for (int bit = 16; ; bit >>= 1)
        {
            int p = node * 4;
            if (p + 4 > nodes.Length) throw new InvalidDataException("Terrain child outside tree.");
            int child = nodes[p + 2] | nodes[p + 3] << 8;
            if (child == 0) return (nodes[p], nodes[p + 1]);
            if ((child + 8) * 4 > nodes.Length) throw new InvalidDataException("Terrain child outside tree.");
            if (bit == 0) throw new InvalidDataException("Terrain tree exceeds one-metre depth.");
            node = child + ((x & bit) != 0 ? 4 : 0) + ((y & bit) != 0 ? 2 : 0) + ((z & bit) != 0 ? 1 : 0);
        }
    }
    public void RasterizeVoxels(Voxeland.RasterWorkspace raster, int x, int y, int z, int lod)
    {
        if (lod != 0) throw new InvalidOperationException("Full terrain must be meshed at LOD0.");
        var typesGrid = raster.typesGrid;
        var densityGrid = raster.densityGrid;
        int sizeX = raster.size.x, sizeY = raster.size.y, sizeZ = raster.size.z;
        if (selfTest)
        {
            for (int a = 0; a < sizeX; a++) for (int b = 0; b < sizeY; b++) for (int c = 0; c < sizeZ; c++)
                    {
                        var v = Voxel(x + a, y + b, z + c); typesGrid[a, b, c] = v.type; densityGrid[a, b, c] = v.density;
                    }
            return;
        }
        if (sizeX <= 0 || sizeY <= 0 || sizeZ <= 0) return;
        // The grids are the game's Array3<byte>, not byte[,,]: the only
        // proven API is the three-index indexer, so clearing and filling
        // go through it (hoisted locals, innermost index last). Only the
        // raster.size region is cleared, exactly as the original triple
        // loop did, so absent and out-of-world roots remain air in the
        // halo.
        for (int a = 0; a < sizeX; a++) for (int b = 0; b < sizeY; b++) for (int c = 0; c < sizeZ; c++)
                {
                    typesGrid[a, b, c] = 0; densityGrid[a, b, c] = 0;
                }
        int ex = x + sizeX, ey = y + sizeY, ez = z + sizeZ;
        // Explicit octree stack instead of a capturing local function, which
        // allocated a closure for every tree. Depth is at most six levels
        // (32 down to 1), so pending siblings never exceed 1 + 7 * 5 = 36.
        Span<int> stackNode = stackalloc int[64];
        Span<int> stackX = stackalloc int[64];
        Span<int> stackY = stackalloc int[64];
        Span<int> stackZ = stackalloc int[64];
        Span<int> stackSize = stackalloc int[64];
        // Arithmetic shift is floor division by 32, including the negative
        // halo coordinates at the world edge.
        for (int tx = Math.Max(0, x >> 5); tx <= Math.Min(dims[0] - 1, (ex - 1) >> 5); tx++)
            for (int ty = Math.Max(0, y >> 5); ty <= Math.Min(dims[1] - 1, (ey - 1) >> 5); ty++)
                for (int tz = Math.Max(0, z >> 5); tz <= Math.Min(dims[2] - 1, (ez - 1) >> 5); tz++)
                {
                    var nodes = Tree(tx, ty, tz); if (nodes == null) continue;
                    int sp = 0;
                    stackNode[sp] = 0; stackX[sp] = tx * 32; stackY[sp] = ty * 32; stackZ[sp] = tz * 32; stackSize[sp] = 32; sp++;
                    while (sp > 0)
                    {
                        sp--;
                        int node = stackNode[sp], ox = stackX[sp], oy = stackY[sp], oz = stackZ[sp], size = stackSize[sp];
                        int ax = Math.Max(x, ox), ay = Math.Max(y, oy), az = Math.Max(z, oz);
                        int bx = Math.Min(ex, ox + size), by = Math.Min(ey, oy + size), bz = Math.Min(ez, oz + size);
                        if (ax >= bx || ay >= by || az >= bz) continue;
                        int p = node * 4;
                        if (p < 0 || p + 4 > nodes.Length) throw new InvalidDataException("Terrain child outside tree.");
                        int child = nodes[p + 2] | nodes[p + 3] << 8;
                        if (child == 0)
                        {
                            byte type = nodes[p], density = nodes[p + 1];
                            // Leaves partition the raster without overlap and
                            // the grids were just cleared, so a zero type or
                            // density is already correct and needs no fill.
                            if (type == 0 && density == 0) continue;
                            for (int a = ax - x; a < bx - x; a++) for (int b = ay - y; b < by - y; b++) for (int c = az - z; c < bz - z; c++)
                                    {
                                        if (type != 0) typesGrid[a, b, c] = type;
                                        if (density != 0) densityGrid[a, b, c] = density;
                                    }
                        }
                        else
                        {
                            if (size <= 1) throw new InvalidDataException("Terrain tree exceeds one-metre depth.");
                            if ((child + 8) * 4 > nodes.Length) throw new InvalidDataException("Terrain child outside tree.");
                            int half = size / 2;
                            // Push in reverse so traversal order matches the
                            // original recursion, and skip children that do
                            // not overlap the raster at all (halo slivers).
                            for (int i = 7; i >= 0; i--)
                            {
                                int cx = ox + ((i & 4) != 0 ? half : 0);
                                int cy = oy + ((i & 2) != 0 ? half : 0);
                                int cz = oz + ((i & 1) != 0 ? half : 0);
                                if (cx + half <= x || cx >= ex || cy + half <= y || cy >= ey || cz + half <= z || cz >= ez) continue;
                                stackNode[sp] = child + i; stackX[sp] = cx; stackY[sp] = cy; stackZ[sp] = cz; stackSize[sp] = half; sp++;
                            }
                        }
                    }
                }
    }
    long ValidateRaster(int bx, int by, int bz)
    {
        long compared = 0; ws.SetSize(meshRes);
        for (int tx = 0; tx < 5; tx++) for (int ty = 0; ty < 5; ty++) for (int tz = 0; tz < 5; tz++)
                {
                    int x = (bx * 5 + tx) * 32 - 3, y = (by * 5 + ty) * 32 - 3, z = (bz * 5 + tz) * 32 - 3;
                    RasterizeVoxels(ws.rws, x, y, z, 0);
                    for (int a = 0; a < ws.rws.size.x; a++) for (int b = 0; b < ws.rws.size.y; b++) for (int c = 0; c < ws.rws.size.z; c++)
                            {
                                var expected = Voxel(x + a, y + b, z + c);
                                if (ws.rws.typesGrid[a, b, c] != expected.type || ws.rws.densityGrid[a, b, c] != expected.density)
                                    throw new InvalidDataException($"Raster mismatch at {x + a},{y + b},{z + c}");
                                compared++;
                            }
                }
        return compared;
    }
    // Binary stream stores world-space triangles and per-vertex normal Y; no OBJ axis conversion.
    // Mesher adapter divergences from a live game frame, none of
    // which are provably geometry-neutral from decompiled code:
    // LOD0 always, meshRes 32, tree offset x32, faceCreator null,
    // blank VoxelandBlockType[256] material metadata, meshMins and
    // meshMaxs -1, BuildMesh(false, int.MaxValue), grass disabled,
    // and Solid() threshold density >= 126 (type when density is 0).
    // Scanner Terrain inherits the simplified stored-mesh limits of
    // the game's scanner export rather than these.
    long WriteTree(BinaryWriter writer, int x, int y, int z)
    {
        offsetX = x * 32; offsetY = y * 32; offsetZ = z * 32;
        ws.SetSize(meshRes);
        VoxelandChunk.BuildMesh(this, false, int.MaxValue);
        long count = 0;
        // Same float additions as (pos + (offset + origin)) componentwise,
        // hoisted out of the per-vertex loop.
        float ox = offsetX + origin.x, oy = offsetY + origin.y, oz = offsetZ + origin.z;
        Span<float> faceValues = stackalloc float[96];
        int buffered = 0;
        foreach (var face in ws.visibleFaces)
        {
            var verts = face.verts;
            for (int i = 0; i < 8; i++)
            {
                int j = i * 3, k = i * 12;
                var a = verts[FaceTriangles[j]]; var b = verts[FaceTriangles[j + 1]]; var c = verts[FaceTriangles[j + 2]];
                faceValues[k] = a.pos.x + ox; faceValues[k + 1] = a.pos.y + oy; faceValues[k + 2] = a.pos.z + oz;
                faceValues[k + 3] = b.pos.x + ox; faceValues[k + 4] = b.pos.y + oy; faceValues[k + 5] = b.pos.z + oz;
                faceValues[k + 6] = c.pos.x + ox; faceValues[k + 7] = c.pos.y + oy; faceValues[k + 8] = c.pos.z + oz;
                faceValues[k + 9] = a.normal.y; faceValues[k + 10] = b.normal.y; faceValues[k + 11] = c.normal.y;
            }
            count += 8;
            // Faces accumulate in a reused buffer and flush in large writes;
            // byte order and face order remain identical to the original
            // per-triangle stream.
            if (BitConverter.IsLittleEndian)
            {
                MemoryMarshal.AsBytes(faceValues).CopyTo(faceBuffer.AsSpan(buffered, 384));
            }
            else
            {
                for (int j = 0; j < 96; j++) BinaryPrimitives.WriteSingleLittleEndian(faceBuffer.AsSpan(buffered + j * 4, 4), faceValues[j]);
            }
            buffered += 384;
            if (buffered == faceBuffer.Length) { writer.Write(faceBuffer, 0, buffered); buffered = 0; }
        }
        if (buffered > 0) writer.Write(faceBuffer, 0, buffered);
        return count;
    }
    // Sample the original viewer vertices: geometry is never rebuilt or reordered here.
    // BuildMesh treats density >=126 as solid, and density zero uses type occupancy.
    byte MaterialAt(Vector3 world, Vector3 normal, out int probeStage)
    {
        var point = world - origin;
        byte NearestCorners(Vector3 q)
        {
            int x = (int)Math.Floor(q.x), y = (int)Math.Floor(q.y), z = (int)Math.Floor(q.z);
            byte best = 0; float distance = float.PositiveInfinity;
            for (int a = 0; a < 2; a++) for (int b = 0; b < 2; b++) for (int c = 0; c < 2; c++)
            {
                var v = Voxel(x + a, y + b, z + c);
                if (v.type == 0 || !Solid(v.type, v.density)) continue;
                float dx = x + a - q.x, dy = y + b - q.y, dz = z + c - q.z;
                float d = dx * dx + dy * dy + dz * dz;
                if (d < distance) { distance = d; best = v.type; }
            }
            return best;
        }
        probeStage = 0;
        byte local = NearestCorners(point); if (local != 0) return local;
        float magnitude = (float)Math.Sqrt(normal.x * normal.x + normal.y * normal.y + normal.z * normal.z);
        if (magnitude > 0.00001f) normal /= magnitude; else normal = new Vector3(0, 1, 0);
        // Clustered viewer vertices can move several metres from the real boundary.
        // Probe inward first, then outward; both sides are required for cave surfaces.
        for (int radius = 1; radius <= 16; radius *= 2)
        {
            probeStage = radius;
            byte value = NearestCorners(point - normal * radius); if (value != 0) return value;
            value = NearestCorners(point + normal * radius); if (value != 0) return value;
        }
        // Averaged normals can be unreliable at corners. Bounded neighbouring probes
        // still use real occupied voxels, never a biome or colour approximation.
        for (int radius = 1; radius <= 16; radius *= 2)
        {
            probeStage = 32 + radius;
            foreach (var direction in MaterialAxes)
            {
                byte value = NearestCorners(point + direction * radius); if (value != 0) return value;
            }
        }
        probeStage = 0; return 0;
    }
    static readonly int[] FaceTriangles = { 0, 1, 7, 1, 8, 7, 8, 1, 2, 2, 3, 8, 5, 8, 3, 3, 4, 5, 6, 7, 8, 8, 5, 6 };
    static readonly (int, int, int)[] NeighbourTrees = { (1, 0, 0), (-1, 0, 0), (0, 1, 0), (0, -1, 0), (0, 0, 1), (0, 0, -1) };
    static readonly Vector3[] MaterialAxes = { new(1,0,0), new(-1,0,0), new(0,1,0), new(0,-1,0), new(0,0,1), new(0,0,-1) };
    // Per-tree state within one batch: 0 uniform air (including a missing
    // tree), 1 uniform solid, 2 non-uniform. A uniform tree can be skipped
    // only when every neighbour has the same state, because a differing
    // neighbour can put a surface on the shared boundary. Neighbours inside
    // the batch resolve from the precomputed states; only edge trees pay
    // for a cross-batch Tree() lookup.
    static byte TreeState(byte[]? nodes) => nodes == null ? (byte)0 : nodes.Length != 4 ? (byte)2 : Solid(nodes[0], nodes[1]) ? (byte)1 : (byte)0;
    static bool UniformNeighboursSame(Terrain terrain, Span<byte> states, int bx, int by, int bz, int x, int y, int z, byte want)
    {
        foreach (var d in NeighbourTrees)
        {
            int nx = x + d.Item1, ny = y + d.Item2, nz = z + d.Item3;
            byte state = nx >= 0 && nx < 5 && ny >= 0 && ny < 5 && nz >= 0 && nz < 5
                ? states[nx * 25 + ny * 5 + nz]
                : TreeState(terrain.Tree(bx * 5 + nx, by * 5 + ny, bz * 5 + nz));
            if (state != want) return false;
        }
        return true;
    }
    int SampleMaterials(string output, string mesh)
    {
        Directory.CreateDirectory(output);
        using var source = new FileStream(mesh, FileMode.Open, FileAccess.Read, FileShare.Read, 1024 * 1024);
        using var decoded = new MemoryStream();
        if (mesh.EndsWith(".z", StringComparison.OrdinalIgnoreCase))
        {
            using var inflater = new ZLibStream(source, CompressionMode.Decompress, leaveOpen: true);
            byte[] block = new byte[1024 * 1024]; int count;
            // ATLAS3D1's per-tile native budget is 10M vertices + 36M indices.
            const long maximumBytes = 40L + 10000000L * 24 + 36000000L * 4;
            while ((count = inflater.Read(block, 0, block.Length)) > 0)
            {
                if (decoded.Length + count > maximumBytes) throw new InvalidDataException("Terrain tile exceeds bounded decoding budget.");
                decoded.Write(block, 0, count);
            }
            decoded.Position = 0;
        }
        using var reader = new BinaryReader(mesh.EndsWith(".z", StringComparison.OrdinalIgnoreCase) ? decoded : source);
        if (reader.BaseStream.Length < 40 || Encoding.ASCII.GetString(reader.ReadBytes(8)) != "ATLAS3D1")
            throw new InvalidDataException("Invalid ATLAS3D1 terrain mesh header.");
        uint vertices = reader.ReadUInt32(), indices = reader.ReadUInt32();
        long expected = checked(40L + (long)vertices * 24 + (long)indices * 4);
        if (vertices == 0 || indices == 0 || indices % 3 != 0 || reader.BaseStream.Length != expected)
            throw new InvalidDataException("Terrain mesh counts or byte length are invalid.");
        for (int i = 0; i < 6; i++) if (!float.IsFinite(reader.ReadSingle())) throw new InvalidDataException("Nonfinite terrain bounds.");
        string target = Path.Combine(output, "vertex-types.bin"), temporary = target + "." + Guid.NewGuid().ToString("N") + ".tmp";
        var histogram = new long[256]; var stages = new SortedDictionary<int, long>(); long unresolved = 0, unresolvedMissingTree = 0, unresolvedPresentTree = 0;
        var started = System.Diagnostics.Stopwatch.StartNew();
        try
        {
            using (var writer = new BinaryWriter(new FileStream(temporary, FileMode.CreateNew, FileAccess.Write, FileShare.None, 1024 * 1024)))
            {
                for (uint i = 0; i < vertices; i++)
                {
                    float x = reader.ReadSingle(), y = reader.ReadSingle(), z = reader.ReadSingle();
                    float nx = reader.ReadSingle(), ny = reader.ReadSingle(), nz = reader.ReadSingle();
                    if (!float.IsFinite(x) || !float.IsFinite(y) || !float.IsFinite(z) || !float.IsFinite(nx) || !float.IsFinite(ny) || !float.IsFinite(nz))
                        throw new InvalidDataException($"Nonfinite terrain vertex {i}.");
                    // Reject enormous finite coordinates before float-to-int conversion.
                    if (Math.Abs(x - origin.x) > 1000000 || Math.Abs(y - origin.y) > 1000000 || Math.Abs(z - origin.z) > 1000000)
                        throw new InvalidDataException($"Terrain vertex {i} is outside supported coordinates.");
                    byte type = MaterialAt(new Vector3(x,y,z), new Vector3(nx,ny,nz), out int stage);
                    writer.Write(type); histogram[type]++;
                    if (type == 0)
                    {
                        unresolved++;
                        // Scanner Terrain includes a deep/outside hull for which some installations
                        // ship no editable octrees. Keep that absence visible as type 0.
                        int tx = (int)Math.Floor((x - origin.x) / 32), ty = (int)Math.Floor((y - origin.y) / 32), tz = (int)Math.Floor((z - origin.z) / 32);
                        if (Tree(tx, ty, tz) == null) unresolvedMissingTree++; else unresolvedPresentTree++;
                    }
                    stages.TryGetValue(stage, out long count); stages[stage] = count + 1;
                    if ((i + 1) % 100000 == 0) Console.WriteLine(JsonSerializer.Serialize(new { mode = "materials", sampled_vertices = i + 1, vertices, unmapped_vertices = unresolved, elapsed_seconds = started.Elapsed.TotalSeconds }));
                }
                for (uint i = 0; i < indices; i++) if (reader.ReadUInt32() >= vertices) throw new InvalidDataException($"Terrain index {i} is outside vertex array.");
            }
            ulong signature = 14695981039346656037UL;
            reader.BaseStream.Position = 0;
            byte[] hashBuffer = new byte[1024 * 1024]; int hashRead;
            while ((hashRead = reader.BaseStream.Read(hashBuffer, 0, hashBuffer.Length)) > 0)
                for (int i = 0; i < hashRead; i++) signature = unchecked((signature ^ hashBuffer[i]) * 1099511628211UL);
            reader.BaseStream.Position = 0;
            string sha256 = Convert.ToHexString(System.Security.Cryptography.SHA256.HashData(reader.BaseStream)).ToLowerInvariant();
            File.Move(temporary, target, true);
            var report = new { mode = "materials", mesh = Path.GetFullPath(mesh), vertices, indices, vertex_count = vertices, index_count = indices, geometry_signature = signature.ToString("x16"), source_mesh_sha256 = sha256, output = Path.GetFullPath(target), unmapped_vertices = unresolved, unmapped_missing_tree_vertices = unresolvedMissingTree, unmapped_present_tree_vertices = unresolvedPresentTree,
                elapsed_seconds = started.Elapsed.TotalSeconds, origin = new[] { origin.x, origin.y, origin.z }, solid_density_threshold = 126,
                material_counts = histogram.Select((count, type) => new { type, count }).Where(v => v.count > 0), probe_stages = stages };
            string json = JsonSerializer.Serialize(report, new JsonSerializerOptions { WriteIndented = true });
            File.WriteAllText(Path.Combine(output, "material-sampling.json"), json);
            Console.WriteLine(JsonSerializer.Serialize(report)); return 0;
        }
        finally { if (File.Exists(temporary)) File.Delete(temporary); }
    }
    public static int Run(string[] args)
    {
        var terrain = new Terrain(args[0], args[2]); Directory.CreateDirectory(args[1]);
        if (args.Length >= 4 && args[3] == "--materials-folder")
        {
            if (args.Length != 5) throw new ArgumentException("--materials-folder requires one mesh3d directory.");
            string folder = Path.GetFullPath(args[4]);
            // Validate every tile path before sampling any of them.
            var entriesList = new List<(string key, string mesh, string output)>();
            // Tile keys name per-tile output folders; keys differing
            // only by case collide on case-insensitive filesystems.
            var seenKeys = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
            using (var index = JsonDocument.Parse(File.ReadAllText(Path.Combine(folder, "index.json"))))
            {
                if (index.RootElement.TryGetProperty("tiles", out var entries)) foreach (var entry in entries.EnumerateArray())
                {
                    string key = entry.GetProperty("key").GetString() ?? throw new InvalidDataException("Missing tile key.");
                    if (key != Path.GetFileName(key) || key == "." || key == "..") throw new InvalidDataException("Invalid tile key.");
                    if (!seenKeys.Add(key)) throw new InvalidDataException($"Duplicate tile key: {key}");
                    string relative = entry.GetProperty("file").GetString() ?? throw new InvalidDataException("Missing tile path.");
                    string mesh = Path.GetFullPath(Path.Combine(folder, relative));
                    if (!mesh.StartsWith(folder + Path.DirectorySeparatorChar, StringComparison.Ordinal)) throw new InvalidDataException("Tile escapes mesh directory.");
                    entriesList.Add((key, mesh, Path.Combine(args[1], "tiles", key)));
                }
            }
            // The overview and each tile sample independently: material lookup
            // only reads the octrees, and each thread owns its Terrain (batch
            // cache and workspace are not shared), so per-tile outputs are
            // identical to serial sampling. Results are stored by index to
            // keep the sampling index in its original order. Sampling every
            // tile on one thread dominated this stage.
            var tiles = new object[entriesList.Count];
            var samplingStarted = System.Diagnostics.Stopwatch.StartNew();
            using var local = new ThreadLocal<Terrain>(() => new Terrain(args[0], args[2]));
            try
            {
                Parallel.For(0, entriesList.Count + 1,
                    new ParallelOptions { MaxDegreeOfParallelism = Math.Min(8, Environment.ProcessorCount) },
                    i =>
                    {
                        if (i == 0)
                        {
                            local.Value!.SampleMaterials(args[1], Path.Combine(folder, "terrain.bin"));
                            return;
                        }
                        var (key, mesh, output) = entriesList[i - 1];
                        local.Value!.SampleMaterials(output, mesh);
                        using var report = JsonDocument.Parse(File.ReadAllText(Path.Combine(output, "material-sampling.json")));
                        tiles[i - 1] = new { key, file = "tiles/" + key + "/vertex-types.bin", report = report.RootElement.Clone() };
                    });
            }
            catch (AggregateException error) { throw error.InnerExceptions[0]; }
            Console.WriteLine(JsonSerializer.Serialize(new { mode = "materials-folder", tiles = entriesList.Count, elapsed_seconds = samplingStarted.Elapsed.TotalSeconds }));
            File.WriteAllText(Path.Combine(args[1], "material-sampling-index.json"), JsonSerializer.Serialize(new { version = 1, overview = "material-sampling.json", tiles }, new JsonSerializerOptions { WriteIndented = true }));
            return 0;
        }
        if (args.Length >= 4 && args[3] == "--materials")
        {
            if (args.Length != 5) throw new ArgumentException("--materials requires exactly one existing ATLAS3D1 mesh path.");
            return terrain.SampleMaterials(args[1], args[4]);
        }
        if (args.Length == 4 && args[3] == "--self-test")
        {
            terrain.selfTest = true;
            var file = Path.Combine(args[1], "flat-plane.atlasmesh");
            using var writer = new BinaryWriter(File.Create(file));
            writer.Write(Encoding.ASCII.GetBytes("ATLASM01")); writer.Write(0L);
            var count = terrain.WriteTree(writer, 0, 0, 0); writer.BaseStream.Position = 8; writer.Write(count);
            Console.WriteLine(JsonSerializer.Serialize(new { triangles = count, expected_world_y = terrain.origin.y + 11 }));
            return 0;
        }
        if (Array.IndexOf(args, "--validate-raster") >= 0)
        {
            var xyz = args.Last().Split(',').Select(int.Parse).ToArray();
            Console.WriteLine(JsonSerializer.Serialize(new { validated_voxels = terrain.ValidateRaster(xyz[0], xyz[1], xyz[2]) })); return 0;
        }
        bool stream = Array.IndexOf(args, "--stream") >= 0;
        var shard = args.FirstOrDefault(v => v.StartsWith("--shard=", StringComparison.Ordinal));
        var selector = args.Skip(3).FirstOrDefault(v => v != "--stream" && !v.StartsWith("--shard=", StringComparison.Ordinal));
        var files = Directory.GetFiles(terrain.cache, "compiled-batch-*.optoctrees").OrderBy(p => p).ToArray();
        if (selector != null)
        {
            files = selector.Split(';').Select(value => { var xyz = value.Split(',').Select(int.Parse).ToArray(); return Path.Combine(terrain.cache, $"compiled-batch-{xyz[0]}-{xyz[1]}-{xyz[2]}.optoctrees"); }).ToArray();
            // An explicitly requested batch that is absent is an
            // error, not silently air.
            foreach (var requested in files)
                if (!File.Exists(requested)) throw new FileNotFoundException($"Requested terrain batch is missing: {requested}");
        }
        // Batch coordinates are the detail-tile identity
        // (batch-x-y-z), shared across every shard. Validate the whole
        // set before sharding: a non-canonical name (leading zeros, a
        // case variant the glob matched, an extra suffix) or a repeated
        // selector entry would otherwise mesh one batch twice under
        // one tile key, and the failure would surface far downstream
        // as a duplicate tile with no batch named. Coordinates must
        // also lie inside the world the index describes.
        var seenBatches = new HashSet<(int, int, int)>();
        foreach (var file in files)
        {
            var name = Path.GetFileName(file);
            var parts = name[15..^11].Split('-');
            if (parts.Length != 3 || !parts.All(part => int.TryParse(part, out _)))
                throw new InvalidDataException($"Invalid terrain batch name: {name}");
            var xyz = parts.Select(int.Parse).ToArray();
            if (name != $"compiled-batch-{xyz[0]}-{xyz[1]}-{xyz[2]}.optoctrees")
                throw new InvalidDataException($"Non-canonical terrain batch name: {name}");
            if (xyz[0] < 0 || xyz[1] < 0 || xyz[2] < 0
                || xyz[0] * 5 >= terrain.dims[0] || xyz[1] * 5 >= terrain.dims[1] || xyz[2] * 5 >= terrain.dims[2])
                throw new InvalidDataException($"Terrain batch outside the world: {name}");
            if (!seenBatches.Add((xyz[0], xyz[1], xyz[2])))
                throw new InvalidDataException($"Duplicate terrain batch: {name}");
        }
        if (selector == null && (shard == null || shard.StartsWith("--shard=0/", StringComparison.Ordinal)))
        {
            // Completeness census: missing batch files mesh as air,
            // so name the gap instead of silently holing the world.
            // A warning, not a failure: edge batches may legitimately
            // be absent, and only calibration can say which.
            var present = new HashSet<(int, int, int)>(seenBatches);
            var missing = new List<string>();
            for (int bx = 0; bx * 5 < terrain.dims[0]; bx++)
                for (int by = 0; by * 5 < terrain.dims[1]; by++)
                    for (int bz = 0; bz * 5 < terrain.dims[2]; bz++)
                        if (!present.Contains((bx, by, bz)))
                            missing.Add($"compiled-batch-{bx}-{by}-{bz}.optoctrees");
            int expected = (terrain.dims[0] + 4) / 5 * ((terrain.dims[1] + 4) / 5) * ((terrain.dims[2] + 4) / 5);
            Console.Error.WriteLine(JsonSerializer.Serialize(new
            {
                terrain_census = new
                {
                    expected_batches = expected,
                    found_batches = files.Length,
                    missing_batches = missing.Count,
                    missing_sample = missing.Take(20).ToArray(),
                }
            }));
        }
        if (shard != null)
        {
            var parts = shard[8..].Split('/').Select(int.Parse).ToArray();
            // Sixteen shards: the protocol is plain striding over the sorted
            // files, so the cap is only a sanity bound. The coordinator owns
            // the real limit (worker choices/defaults) and must raise it in
            // step; each extra worker costs one process, its batch cache and
            // its bounded prefetch files.
            if (parts.Length != 2 || parts[1] < 1 || parts[1] > 16 || parts[0] < 0 || parts[0] >= parts[1]) throw new ArgumentException("Invalid terrain worker shard.");
            // Separate processes isolate the game's static mesher state. Striding the
            // sorted files lets the coordinator restore the original global order.
            files = files.Where((_, i) => i % parts[1] == parts[0]).ToArray();
        }
        long total = 0; int completed = 0;
        Span<byte> states = stackalloc byte[125];
        foreach (var file in files)
        {
            var xyz = Path.GetFileNameWithoutExtension(file)[15..].Split('-').Select(int.Parse).ToArray();
            var batch = terrain.Batch(xyz[0], xyz[1], xyz[2]);
            for (int i = 0; i < 125; i++) states[i] = TreeState(batch[i]);
            var output = Path.Combine(args[1], $"batch-{xyz[0]}-{xyz[1]}-{xyz[2]}.atlasmesh");
            using (var writer = new BinaryWriter(new FileStream(output, FileMode.Create, FileAccess.Write, FileShare.Read, 1024 * 1024)))
            {
                writer.Write(Encoding.ASCII.GetBytes("ATLASM01")); writer.Write(0L); long count = 0;
                for (int x = 0; x < 5; x++) for (int y = 0; y < 5; y++) for (int z = 0; z < 5; z++)
                        {
                            var nodes = batch[x * 25 + y * 5 + z]; if (nodes == null) continue;
                            // Uniform trees can still have a surface on a neighbouring-tree boundary.
                            byte state = states[x * 25 + y * 5 + z];
                            if (state != 2 && UniformNeighboursSame(terrain, states, xyz[0], xyz[1], xyz[2], x, y, z, state)) continue;
                            count += terrain.WriteTree(writer, xyz[0] * 5 + x, xyz[1] * 5 + y, xyz[2] * 5 + z);
                        }
                writer.BaseStream.Position = 8; writer.Write(count); total += count;
            }
            Console.WriteLine(JsonSerializer.Serialize(new { batch = ++completed, batches = files.Length, triangles = total, file = Path.GetFullPath(output) }));
            // The coordinator acknowledges only after both rasterizers consume and release this batch.
            if (stream && Console.ReadLine() != "next") throw new IOException("Terrain coordinator disconnected.");
        }
        return 0;
    }
}
