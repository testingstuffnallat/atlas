"""Project the actual scene-transformed Aurora meshes into map-space silhouettes.

Requires numpy and shapely. Input dumps/OBJ are exported with AssetStudio from
`aurora.unity_c58052952278deb41432a90d929a7a40.bundle` using --load-all -m dump,
and -t mesh --filter-by-name '^starship_(crashed|exploded_exterior)$'.
AssetStudio negates OBJ vertex X; undo that before Unity transform composition.
"""

from pathlib import Path
from game_layout import game_root, find_bundle
import argparse, json, hashlib
import xml.etree.ElementTree as ET
import numpy as np
from shapely.geometry import Polygon
from shapely.ops import unary_union

BASE = Path(__file__).resolve().parents[1]


def rotation(q):
    x, y, z, w = [q[k] for k in "XYZW"]
    n = (x * x + y * y + z * z + w * w) ** 0.5
    x, y, z, w = [v / n for v in (x, y, z, w)]
    return np.array(
        [
            [1 - 2 * (y * y + z * z), 2 * (x * y - z * w), 2 * (x * z + y * w)],
            [2 * (x * y + z * w), 1 - 2 * (x * x + z * z), 2 * (y * z - x * w)],
            [2 * (x * z - y * w), 2 * (y * z + x * w), 1 - 2 * (x * x + y * y)],
        ]
    )


def local_matrix(t):
    m = np.eye(4)
    m[:3, :3] = rotation(t["m_LocalRotation"]) @ np.diag(
        [t["m_LocalScale"][k] for k in "XYZ"]
    )
    m[:3, 3] = [t["m_LocalPosition"][k] for k in "XYZ"]
    return m


def load_scene(root):
    # PathIDs are scoped to each serialized file: never combine scene/shared IDs.
    transforms = {}
    filters = []
    objects = {}
    for record in ET.parse(root / "assets.xml").getroot():
        typ = record.findtext("Type")
        source = record.findtext("Source")
        if source.endswith(".sharedAssets") or typ not in ["Transform", "MeshFilter"]:
            continue
        p = root / (record.findtext("Name") + ".txt")
        d = json.loads(p.read_text(encoding="utf-8-sig"))
        if not (d["type"] == typ and d["m_PathID"] == int(record.findtext("PathID"))):
            raise ValueError('Unexpected game data: d["type"] == typ and d["m_PathID"] == int(record.findtext("PathID"))')
        if typ == "Transform":
            if not (d["m_Father"]["m_FileID"] == 0 and d["m_GameObject"]["m_FileID"] == 0):
                raise ValueError('Unexpected game data: d["m_Father"]["m_FileID"] == 0 and d["m_GameObject"]["m_FileID"] == 0')
            transforms[d["m_PathID"]] = d
            go = d["m_GameObject"]
            objects[go["m_PathID"]] = dict(m_Name=go["Name"], m_Transform=d)
        else:
            if not (d["m_GameObject"]["m_FileID"] == 0):
                raise ValueError('Unexpected game data: d["m_GameObject"]["m_FileID"] == 0')
            filters.append(d)
    return transforms, filters, objects


def mesh_transform(mesh_name, transforms, filters, objects):
    matches = [f for f in filters if f["m_Mesh"].get("Name") == mesh_name]
    if not (len(matches) == 1):
        raise ValueError((mesh_name, len(matches)))
    f = matches[0]
    g = objects[f["m_GameObject"]["m_PathID"]]
    t = g["m_Transform"]
    matrix = local_matrix(t)
    chain = [t]
    while t["m_Father"]["m_PathID"]:
        father = t["m_Father"]["m_PathID"]
        if father not in transforms:
            raise ValueError(f"Father Transform {father} missing from Aurora dump index")
        t = transforms[father]
        chain.append(t)
        matrix = local_matrix(t) @ matrix
    if not (any(t["m_GameObject"]["Name"] == "Aurora" for t in chain)):
        raise ValueError('Unexpected game data: any(t["m_GameObject"]["Name"] == "Aurora" for t in chain)')
    return (
        matrix,
        [
            dict(
                path_id=t["m_PathID"],
                name=t["m_GameObject"]["Name"],
                position=t["m_LocalPosition"],
                rotation=t["m_LocalRotation"],
                scale=t["m_LocalScale"],
            )
            for t in chain
        ],
        f,
    )


def load_obj(path):
    vertices = []
    triangles = []
    for line in path.read_text(encoding="utf-8-sig").splitlines():
        if line.startswith("v "):
            x, y, z = map(float, line.split()[1:4])
            vertices.append([-x, y, z, 1])
        elif line.startswith("f "):
            ids = [int(v.split("/")[0]) - 1 for v in line.split()[1:]]
            for k in range(1, len(ids) - 1):
                triangles.append([ids[0], ids[k], ids[k + 1]])
    return np.array(vertices), np.array(triangles)


# Project scene-transformed triangles onto X/Z before combining them into the map outline.
def silhouette(mesh_inputs):
    worlds = []
    tris = []
    offset = 0
    for path, matrix in mesh_inputs:
        v, t = load_obj(path)
        worlds.append((matrix @ v.T).T[:, :3])
        tris.append(t + offset)
        offset += len(v)
    world = np.vstack(worlds)
    triangles = np.vstack(tris)
    xz = world[:, [0, 2]]
    parts = []
    for tri in triangles:
        p = Polygon(xz[tri])
        if p.area > 1e-7:
            parts.append(p)
    # Actual triangle projection union; neither convex hull nor anchor-derived outline.
    union = unary_union(parts)
    geoms = list(union.geoms) if hasattr(union, "geoms") else [union]
    # Remove sub-decimetre numerical slivers, then simplify only to 25cm fidelity.
    polys = [g for g in geoms if g.geom_type == "Polygon" and g.area >= 0.01]
    polys.sort(key=lambda p: -p.area)
    output = []
    for g in polys:
        coords = g.exterior.simplify(0.25, preserve_topology=True).coords
        output.append([[round(float(x), 3), round(float(z), 3)] for x, z in coords])
    return output, dict(
        vertices=len(world),
        triangles=len(triangles),
        projected_triangles=len(parts),
        bounds_xyz=[world.min(axis=0).tolist(), world.max(axis=0).tolist()],
        projected_area_m2=float(union.area),
        outer_ring_count=len(output),
        discarded_small_parts=len(geoms) - len(polys),
        holes_omitted=sum(len(p.interiors) for p in polys),
    )


def main():
    p = argparse.ArgumentParser()
    p.add_argument("--dump", type=Path, default=Path("work/aurora-dump"))
    p.add_argument("--meshes", type=Path, default=Path("work/aurora-meshes"))
    p.add_argument("--extra-meshes", type=Path, default=Path("work/aurora-all-meshes"))
    p.add_argument(
        "--bundle", type=Path, default=find_bundle(game_root(), "aurora.unity_")
    )
    a = p.parse_args()
    ts, fs, gs = load_scene(a.dump)
    states = {}
    evidence = {}
    for state, names in [
        (
            "exploded",
            [
                ("starship_exploded_exterior", 177),
                ("starship_exploded_interior_01", 176),
                ("starship_exploded_interior_02", 175),
                ("starship_exploded_interior_03", 174),
                ("starship_exploded_interior_04", 173),
                ("starship_exploded_interior_05", 172),
                ("starship_exploded_interior_07", 170),
                ("starship_exploded_interior_08", 180),
                ("starship_exploded_interior_plate", 179),
                ("hull", 178),
            ],
        ),
        ("intact", [("starship_crashed", 152)]),
    ]:
        inputs = []
        models = []
        for name, id in names:
            matrix, chain, f = mesh_transform(name, ts, fs, gs)
            if state == "exploded":
                if not (any(t["name"] == "starship_exploded_02" for t in chain)):
                    raise ValueError('Unexpected game data: any(t["name"] == "starship_exploded_02" for t in chain)')
            mesh = a.meshes / f"{name} @{id}.obj"
            if not mesh.exists():
                mesh = a.extra_meshes / f"{name} @{id}.obj"
            inputs.append((mesh, matrix))
            models.append(
                dict(
                    mesh_name=name,
                    mesh_path_id=id,
                    mesh_filter_path_id=f["m_PathID"],
                    transform_chain=chain,
                    world_matrix=matrix.tolist(),
                    obj_sha256=hashlib.sha256(mesh.read_bytes()).hexdigest(),
                )
            )
        polygons, report = silhouette(inputs)
        states[state] = polygons
        evidence[state] = dict(models=models, geometry=report)
    provenance = dict(
        source_bundle=str(a.bundle),
        source_bundle_sha256=hashlib.sha256(a.bundle.read_bytes()).hexdigest(),
        method="Union of actual authored Aurora model mesh triangles projected into world X/Z after undoing AssetStudio OBJ X negation and applying every serialized parent scale, quaternion rotation and translation.",
        states=evidence,
        limits=[
            "Exploded silhouette includes the authored high-detail exterior, hull and interior floor meshes, so open hull regions connect through actual deck geometry; decals, loose debris and effects are excluded. Intact state uses its complete starship_crashed mesh.",
            "Exploded and intact states are separate authored meshes selected by CrashedShipExploder, not inferred save state.",
            "Outer boundaries omit internal holes. Numerical pieces smaller than 0.01 square metres are discarded; ring simplification tolerance is 0.25m.",
        ],
    )
    result = dict(
        polygons=states["exploded"],
        intact_polygons=states["intact"],
        provenance=provenance,
    )
    target = BASE / "data/aurora-shape.json"
    temp = target.with_suffix(".tmp")
    temp.write_text(json.dumps(result, indent=2) + "\n", encoding="utf-8")
    temp.replace(target)
    (BASE / "evidence/aurora-shape-extraction.json").write_text(
        json.dumps(provenance, indent=2) + "\n", encoding="utf-8"
    )
    print(
        json.dumps({s: provenance["states"][s]["geometry"] for s in states}, indent=2)
    )


if __name__ == "__main__":
    main()
