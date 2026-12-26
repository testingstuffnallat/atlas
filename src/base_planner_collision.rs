//! Physics queries imported from the selected game's actual colliders.
//!
//! Construction OBBs are query shapes, not substitute physical colliders. We
//! preserve that asymmetry, skip only the ray-hit mounting collider, and surface
//! unsupported native/convex-cooking data rather than fabricate render-AABBs.
use crate::base_planner_rules::{self as rules, Candidate, Piece, Placement};
use crate::common::{V3 as V, add, cross, dot, mul, sub};
use serde::Deserialize;
use serde_json::Value;
const EPS: f32 = 1e-5;
fn length(a: V) -> f32 {
    dot(a, a).sqrt()
}
fn unit(a: V) -> V {
    let n = length(a);
    if n > EPS { mul(a, 1. / n) } else { [0.; 3] }
}
fn yes() -> bool {
    true
}
fn identity() -> [V; 3] {
    [[1., 0., 0.], [0., 1., 0.], [0., 0., 1.]]
}
#[derive(Clone, Debug, Deserialize)]
#[serde(default)]
struct Shape {
    id: String,
    kind: String,
    center: V,
    axes: [V; 3],
    half: V,
    radius: f32,
    segment: [V; 2],
    triangles: Vec<[V; 3]>,
    active: bool,
    enabled: bool,
    trigger: bool,
    supported: bool,
    obstacle: Option<bool>,
    constructable: Option<bool>,
    tag_id: Option<i32>,
    layer: Option<i32>,
}
impl Default for Shape {
    fn default() -> Self {
        Self {
            id: String::new(),
            kind: String::new(),
            center: [0.; 3],
            axes: identity(),
            half: [0.; 3],
            radius: 0.,
            segment: [[0.; 3]; 2],
            triangles: Vec::new(),
            active: yes(),
            enabled: yes(),
            trigger: false,
            supported: yes(),
            obstacle: None,
            constructable: None,
            tag_id: None,
            layer: None,
        }
    }
}
#[derive(Clone, Debug)]
pub struct AllowedCollider {
    pub placement_id: u64,
    pub collider_id: String,
}
#[derive(Clone, Debug)]
pub struct RayHit {
    pub placement_id: u64,
    pub collider_id: String,
    pub position: V,
    pub normal: V,
    pub constructable: Option<bool>,
    // Retained native metadata for future tag/layer filtering.
    #[allow(dead_code)]
    pub tag_id: Option<i32>,
    #[allow(dead_code)]
    pub layer: Option<i32>,
}
fn point(p: V, at: &Placement) -> V {
    add(rules::rotate(p, at.yaw), at.position)
}
fn transformed(mut s: Shape, at: &Placement) -> Shape {
    s.center = point(s.center, at);
    s.axes = s.axes.map(|a| rules::rotate(a, at.yaw));
    s.segment = s.segment.map(|p| point(p, at));
    for t in &mut s.triangles {
        *t = t.map(|p| point(p, at));
    }
    s
}
fn shapes(piece: &Piece, key: &str) -> Result<Vec<Shape>, String> {
    let Some(value) = piece.extra.get(key) else {
        return Ok(Vec::new());
    };
    serde_json::from_value(value.clone())
        .map_err(|e| format!("Invalid collision data for {}: {e}", piece.name))
}
fn local(p: V, b: &Shape) -> V {
    let d = sub(p, b.center);
    std::array::from_fn(|i| dot(d, b.axes[i]))
}
fn box_radius(b: &Shape, axis: V) -> f32 {
    (0..3).map(|i| b.half[i] * dot(b.axes[i], axis).abs()).sum()
}
fn box_overlap(a: &Shape, b: &Shape) -> bool {
    let mut axes = Vec::from(a.axes);
    axes.extend(b.axes);
    for aa in a.axes {
        for bb in b.axes {
            axes.push(cross(aa, bb));
        }
    }
    axes.into_iter().all(|axis| {
        length(axis) < EPS
            || dot(sub(a.center, b.center), axis).abs()
                <= box_radius(a, axis) + box_radius(b, axis) + EPS
    })
}
fn point_box_distance2(p: V, b: &Shape) -> f32 {
    let p = local(p, b);
    (0..3)
        .map(|i| (p[i].abs() - b.half[i]).max(0.).powi(2))
        .sum()
}
fn segment_box_distance2(segment: [V; 2], b: &Shape) -> f32 {
    // Squared distance is piecewise quadratic, with breakpoints when a segment
    // coordinate crosses a slab. Minimize each interval exactly, not by samples.
    let a = local(segment[0], b);
    let d = sub(local(segment[1], b), a);
    let mut breaks = vec![0f32, 1.];
    for i in 0..3 {
        if d[i].abs() > EPS {
            for edge in [-b.half[i], b.half[i]] {
                let t = (edge - a[i]) / d[i];
                if t > 0. && t < 1. {
                    breaks.push(t);
                }
            }
        }
    }
    breaks.sort_by(f32::total_cmp);
    let distance = |t: f32| -> f32 {
        (0..3)
            .map(|i| ((a[i] + d[i] * t).abs() - b.half[i]).max(0.).powi(2))
            .sum()
    };
    let mut best = f32::INFINITY;
    for pair in breaks.windows(2) {
        let middle = (pair[0] + pair[1]) * 0.5;
        let mut aa = 0.;
        let mut ab = 0.;
        for i in 0..3 {
            let v = a[i] + d[i] * middle;
            let edge = if v > b.half[i] {
                b.half[i]
            } else if v < -b.half[i] {
                -b.half[i]
            } else {
                continue;
            };
            aa += d[i] * d[i];
            ab += (a[i] - edge) * d[i];
        }
        let t = if aa > EPS {
            (-ab / aa).clamp(pair[0], pair[1])
        } else {
            pair[0]
        };
        best = best
            .min(distance(t))
            .min(distance(pair[0]))
            .min(distance(pair[1]));
    }
    best
}
fn triangle_box(triangle: [V; 3], b: &Shape) -> bool {
    let t = triangle.map(|p| local(p, b));
    let edges = [sub(t[1], t[0]), sub(t[2], t[1]), sub(t[0], t[2])];
    let mut axes = Vec::from(identity());
    let normal = cross(edges[0], edges[1]);
    if length(normal) < EPS {
        return false;
    }
    axes.push(normal);
    for e in edges {
        for a in identity() {
            axes.push(cross(e, a));
        }
    }
    axes.into_iter().all(|axis| {
        if length(axis) < EPS {
            return true;
        }
        let p = t.map(|v| dot(v, axis));
        let radius = (0..3).map(|i| b.half[i] * axis[i].abs()).sum::<f32>();
        p.into_iter().fold(f32::INFINITY, f32::min) <= radius + EPS
            && p.into_iter().fold(f32::NEG_INFINITY, f32::max) >= -radius - EPS
    })
}
fn overlaps(query: &Shape, collider: &Shape) -> Result<bool, String> {
    Ok(match collider.kind.as_str() {
        "box" => box_overlap(query, collider),
        "sphere" => point_box_distance2(collider.center, query) <= collider.radius.powi(2) + EPS,
        "capsule" => {
            segment_box_distance2(collider.segment, query) <= collider.radius.powi(2) + EPS
        }
        "mesh" => collider.triangles.iter().any(|t| triangle_box(*t, query)),
        "convex" => {
            collider.triangles.iter().any(|t| triangle_box(*t, query))
                || (!collider.triangles.is_empty()
                    && collider.triangles.iter().all(|t| {
                        dot(
                            cross(sub(t[1], t[0]), sub(t[2], t[0])),
                            sub(query.center, t[0]),
                        ) <= EPS
                    }))
        }
        other => return Err(format!("Unsupported physical collider {other}")),
    })
}
fn broad_box(piece: &Piece, at: &Placement) -> Shape {
    let min = [piece.bounds[0], piece.bounds[1], piece.bounds[2]];
    let max = [piece.bounds[3], piece.bounds[4], piece.bounds[5]];
    transformed(
        Shape {
            kind: "box".into(),
            center: mul(add(min, max), 0.5),
            half: mul(sub(max, min), 0.5),
            ..Default::default()
        },
        at,
    )
}
/// Old imports without physics metadata retain their existing engine fallback.
/// New imports must not silently treat unsupported data as empty physical space.
pub fn validate(
    candidate: &Piece,
    pieces: &(impl rules::PieceLookup + ?Sized),
    placed: &[Placement],
    at: &Candidate,
    allowed: Option<AllowedCollider>,
) -> Result<(), String> {
    if !candidate.extra.contains_key("collision_queries") {
        return Ok(());
    }
    if !shapes(candidate, "collision_queries")?.is_empty()
        && candidate
            .extra
            .get("physics_complete")
            .and_then(Value::as_bool)
            == Some(false)
    {
        return Err(format!(
            "{} has unsupported collision data; placement cannot be verified",
            candidate.name
        ));
    }
    let pose = Placement {
        position: at.position,
        yaw: at.yaw,
        ..Default::default()
    };
    let queries: Vec<_> = shapes(candidate, "collision_queries")?
        .into_iter()
        .map(|mut s| {
            s.kind = "box".into();
            transformed(s, &pose)
        })
        .filter(|s| s.half.iter().all(|v| *v > 0.))
        .collect();
    for other in placed {
        let Some(piece) = rules::find_piece(pieces, &other.tech) else {
            continue;
        };
        if queries.is_empty() {
            continue;
        }
        if !queries
            .iter()
            .any(|q| box_overlap(q, &broad_box(piece, other)))
        {
            continue;
        }
        if piece.extra.get("physics_complete").and_then(Value::as_bool) != Some(true) {
            return Err(format!(
                "Reimport collision data for {} before verifying this placement",
                piece.name
            ));
        }
        for collider in shapes(piece, "physical_colliders")? {
            if !collider.active || !collider.enabled || collider.trigger {
                continue;
            }
            if !collider.supported {
                return Err(format!("Unsupported collider on {}", piece.name));
            }
            // The ordinary Builder.CheckSpace excludes exactly its ray-hit
            // mounting collider. Never skip every collider belonging to a room.
            if !candidate.is_cell()
                && allowed
                    .as_ref()
                    .is_some_and(|a| a.placement_id == other.id && a.collider_id == collider.id)
            {
                continue;
            }
            // BaseGhost.GetObstacles ignores ordinary colliders under its target
            // Base but retains IObstacle children. Base membership is explicit.
            if candidate.is_cell()
                && piece.is_cell()
                && at.base_id.is_some_and(|id| id != 0 && id == other.base_id)
                && collider.obstacle == Some(false)
            {
                continue;
            }
            let collider = transformed(collider, other);
            for query in &queries {
                if overlaps(query, &collider)? {
                    return Err(format!("Construction clearance intersects {}", piece.name));
                }
            }
        }
    }
    Ok(())
}
fn ray_box(origin: V, direction: V, b: &Shape) -> Option<(f32, V)> {
    let o = local(origin, b);
    let d = std::array::from_fn::<_, 3, _>(|i| dot(direction, b.axes[i]));
    // Unity raycasts do not report a collider when the origin is inside it.
    if (0..3).all(|i| o[i].abs() < b.half[i] - EPS) {
        return None;
    }
    let mut near = 0.;
    let mut far = f32::INFINITY;
    let mut normal = [0.; 3];
    for i in 0..3 {
        if d[i].abs() < EPS {
            if o[i].abs() > b.half[i] {
                return None;
            }
        } else {
            let a = (-b.half[i] - o[i]) / d[i];
            let c = (b.half[i] - o[i]) / d[i];
            let lo = a.min(c);
            let hi = a.max(c);
            if lo > near {
                near = lo;
                normal = mul(b.axes[i], if d[i] > 0. { -1. } else { 1. });
            }
            far = far.min(hi);
            if near > far {
                return None;
            }
        }
    }
    (far >= 0.).then_some((near, normal))
}
fn ray_sphere(origin: V, direction: V, center: V, radius: f32) -> Option<(f32, V)> {
    let o = sub(origin, center);
    if dot(o, o) < radius * radius - EPS {
        return None;
    }
    let b = dot(o, direction);
    let h = b * b - dot(o, o) + radius * radius;
    if h < 0. {
        return None;
    }
    let t = -b - h.sqrt();
    (t >= 0.).then(|| (t, unit(sub(add(origin, mul(direction, t)), center))))
}
fn ray_triangle(origin: V, direction: V, t: [V; 3]) -> Option<(f32, V)> {
    let edge1 = sub(t[1], t[0]);
    let edge2 = sub(t[2], t[0]);
    let h = cross(direction, edge2);
    let det = dot(edge1, h);
    if det.abs() < EPS {
        return None;
    }
    let inv = 1. / det;
    let s = sub(origin, t[0]);
    let u = dot(s, h) * inv;
    if !(0.0..=1.0).contains(&u) {
        return None;
    }
    let q = cross(s, edge1);
    let v = dot(direction, q) * inv;
    if v < 0. || u + v > 1. {
        return None;
    }
    let distance = dot(edge2, q) * inv;
    (distance >= 0.).then_some((distance, unit(cross(edge1, edge2))))
}
fn ray_capsule(origin: V, direction: V, s: &Shape) -> Option<(f32, V)> {
    let a = s.segment[0];
    let ba = sub(s.segment[1], a);
    let oa = sub(origin, a);
    let baba = dot(ba, ba);
    if baba < EPS {
        return ray_sphere(origin, direction, a, s.radius);
    }
    let closest = add(a, mul(ba, (dot(oa, ba) / baba).clamp(0., 1.)));
    if dot(sub(origin, closest), sub(origin, closest)) < s.radius * s.radius - EPS {
        return None;
    }
    let bard = dot(ba, direction);
    let baoa = dot(ba, oa);
    let rdoa = dot(direction, oa);
    let oaoa = dot(oa, oa);
    let aa = baba - bard * bard;
    let bb = baba * rdoa - baoa * bard;
    let cc = baba * oaoa - baoa * baoa - s.radius * s.radius * baba;
    let mut hits = Vec::new();
    let discriminant = bb * bb - aa * cc;
    if aa.abs() > EPS && discriminant >= 0. {
        let t = (-bb - discriminant.sqrt()) / aa;
        let y = baoa + t * bard;
        if t >= 0. && y > 0. && y < baba {
            let p = add(origin, mul(direction, t));
            hits.push((t, unit(sub(p, add(a, mul(ba, y / baba))))));
        }
    }
    for (i, center) in s.segment.iter().enumerate() {
        if let Some(hit) = ray_sphere(origin, direction, *center, s.radius) {
            let p = add(origin, mul(direction, hit.0));
            let y = dot(sub(p, a), ba);
            if i == 0 && y <= 0. || i == 1 && y >= baba {
                hits.push(hit);
            }
        }
    }
    hits.into_iter().min_by(|a, b| a.0.total_cmp(&b.0))
}
/// Raycast imported physical geometry for exterior-device mounting. The caller
/// can pass the exact hit collider back to `validate` as its single exemption.
pub fn raycast(
    pieces: &(impl rules::PieceLookup + ?Sized),
    placed: &[Placement],
    origin: V,
    direction: V,
) -> Option<RayHit> {
    let direction = unit(direction);
    if length(direction) < EPS {
        return None;
    }
    let mut nearest = f32::INFINITY;
    let mut result = None;
    for at in placed {
        let Some(piece) = rules::find_piece(pieces, &at.tech) else {
            continue;
        };
        for shape in shapes(piece, "physical_colliders").ok()? {
            if !shape.active || !shape.enabled || shape.trigger || !shape.supported {
                continue;
            }
            let s = transformed(shape, at);
            let hit = match s.kind.as_str() {
                "box" => ray_box(origin, direction, &s),
                "sphere" => ray_sphere(origin, direction, s.center, s.radius),
                "capsule" => ray_capsule(origin, direction, &s),
                "mesh" | "convex" => s
                    .triangles
                    .iter()
                    .filter_map(|t| ray_triangle(origin, direction, *t))
                    .min_by(|a, b| a.0.total_cmp(&b.0)),
                _ => None,
            };
            if let Some((distance, normal)) = hit
                && distance < nearest
            {
                nearest = distance;
                result = Some(RayHit {
                    placement_id: at.id,
                    collider_id: s.id,
                    position: add(origin, mul(direction, distance)),
                    normal,
                    constructable: s.constructable,
                    tag_id: s.tag_id,
                    layer: s.layer,
                });
            }
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn fixture() -> (Piece, Piece, Placement, Candidate) {
        let mut query = Piece {
            name: "Panel".into(),
            ..Default::default()
        };
        query.extra.insert(
            "collision_queries".into(),
            json!([{"center":[0,0,0],"half":[1,1,1]}]),
        );
        query.extra.insert("physics_complete".into(), json!(true));
        let mut wall = Piece {
            tech: "Wall".into(),
            name: "Wall".into(),
            bounds: [-2., -2., -2., 2., 2., 2.],
            ..Default::default()
        };
        wall.extra.insert("physics_complete".into(), json!(true));
        wall.extra.insert(
            "physical_colliders".into(),
            json!([
                {"id":"mount","kind":"box","center":[0,0,0],"half":[1,1,1]},
                {"id":"other","kind":"box","center":[0,0,0],"half":[0.5,0.5,0.5]}
            ]),
        );
        (
            query,
            wall,
            Placement {
                id: 1,
                tech: "Wall".into(),
                ..Default::default()
            },
            Candidate::default(),
        )
    }
    #[test]
    fn excludes_only_the_actual_mounting_collider() {
        let (query, mut wall, at, candidate) = fixture();
        let allowed = Some(AllowedCollider {
            placement_id: 1,
            collider_id: "mount".into(),
        });
        assert!(
            validate(
                &query,
                &[wall.clone()],
                std::slice::from_ref(&at),
                &candidate,
                allowed.clone()
            )
            .is_err()
        );
        wall.extra.insert(
            "physical_colliders".into(),
            json!([{"id":"mount","kind":"box","center":[0,0,0],"half":[1,1,1]}]),
        );
        assert!(validate(&query, &[wall], &[at], &candidate, allowed).is_ok());
    }
    #[test]
    fn distant_clearance_is_not_blocked() {
        let (query, wall, at, mut candidate) = fixture();
        candidate.position = [20., 0., 0.];
        assert!(validate(&query, &[wall], &[at], &candidate, None).is_ok());
    }
    #[test]
    fn ray_hits_nearest_surface_and_ignores_inside_origin() {
        let (_, wall, at, _) = fixture();
        let hit = raycast(
            std::slice::from_ref(&wall),
            std::slice::from_ref(&at),
            [0., 0., 5.],
            [0., 0., -1.],
        )
        .unwrap();
        assert_eq!(hit.collider_id, "mount");
        assert!((hit.position[2] - 1.).abs() < 1e-5);
        assert!(raycast(&[wall], &[at], [0.; 3], [0., 0., 1.]).is_none());
    }
    #[test]
    fn unsupported_queries_are_explicit() {
        let (mut query, wall, at, candidate) = fixture();
        query.extra.insert("physics_complete".into(), json!(false));
        assert!(
            validate(&query, &[wall], &[at], &candidate, None)
                .unwrap_err()
                .contains("unsupported")
        );
    }
}
