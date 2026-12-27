//! Camera transforms and vector math.
use super::*;
pub(crate) use crate::common::{V3, add, cross, dot, mul, sub};
pub(crate) fn unit(a: V3) -> V3 {
    mul(a, 1.0 / dot(a, a).sqrt().max(1e-8))
}
pub(crate) fn matrix_mul(a: [f32; 16], b: [f32; 16]) -> [f32; 16] {
    std::array::from_fn(|i| (0..4).map(|k| a[k * 4 + i % 4] * b[i / 4 * 4 + k]).sum())
}

/// Keys that move either 3D camera (map and base planner share
/// one binding set so the two views cannot drift).
pub(crate) const CAMERA_MOVE_KEYS: [egui::Key; 6] = [
    egui::Key::W,
    egui::Key::A,
    egui::Key::S,
    egui::Key::D,
    egui::Key::C,
    egui::Key::Space,
];

/// WASD/Space/C movement for one frame at `step` metres, from the
/// camera yaw. Zero when no move key is held.
pub(crate) fn wasd_movement(ctx: &egui::Context, yaw: f32, step: f32) -> V3 {
    let right = [-yaw.cos(), 0.0, yaw.sin()];
    let forward = [-yaw.sin(), 0.0, -yaw.cos()];
    let mut movement = [0.0; 3];
    for (key, direction) in [
        (egui::Key::W, forward),
        (egui::Key::S, mul(forward, -1.0)),
        (egui::Key::D, right),
        (egui::Key::A, mul(right, -1.0)),
        (egui::Key::Space, [0.0, 1.0, 0.0]),
        (egui::Key::C, [0.0, -1.0, 0.0]),
    ] {
        if ctx.input(|i| i.key_down(key)) {
            movement = add(movement, mul(direction, step));
        }
    }
    movement
}

#[derive(Clone, Copy, Default)]
pub(crate) struct Hit {
    pub(crate) pick: Option<Pick>,
    pub(crate) position: Option<V3>,
    pub(crate) clicked: bool,
    pub(crate) focus: bool,
}
/// Invert a projection/view transform to recover the terrain point under the cursor.
pub(crate) fn world_from_depth(matrix: [f32; 16], ndc: V3) -> Option<V3> {
    let mut a = [[0.0f64; 8]; 4];
    for r in 0..4 {
        for c in 0..4 {
            a[r][c] = matrix[c * 4 + r] as f64;
        }
        a[r][r + 4] = 1.0;
    }
    for c in 0..4 {
        let pivot = (c..4).max_by(|&r, &s| a[r][c].abs().total_cmp(&a[s][c].abs()))?;
        if a[pivot][c].abs() < 1e-12 {
            return None;
        }
        a.swap(c, pivot);
        let scale = a[c][c];
        for x in &mut a[c] {
            *x /= scale;
        }
        for r in 0..4 {
            if r != c {
                let scale = a[r][c];
                let pivot_row = a[c];
                for (value, pivot) in a[r].iter_mut().zip(pivot_row) {
                    *value -= scale * pivot;
                }
            }
        }
    }
    let v = [ndc[0] as f64, ndc[1] as f64, ndc[2] as f64, 1.0];
    let p: [f64; 4] = std::array::from_fn(|r| (0..4).map(|c| a[r][c + 4] * v[c]).sum());
    if p[3].abs() < 1e-12 {
        return None;
    }
    Some(std::array::from_fn(|i| (p[i] / p[3]) as f32))
}

#[derive(Clone)]
pub(crate) struct Camera {
    pub(crate) target: V3,
    pub(crate) yaw: f32,
    pub(crate) pitch: f32,
    pub(crate) distance: f32,
    pub(crate) first_person: bool,
    pub(crate) position: V3,
}
impl Default for Camera {
    fn default() -> Self {
        Self {
            target: [0.0, -300.0, 0.0],
            yaw: std::f32::consts::PI - 0.45,
            pitch: 0.85,
            distance: 6000.0,
            first_person: false,
            position: [0.0, 100.0, 0.0],
        }
    }
}
impl Camera {
    /// Fresh 3D map camera: first person, standing where the orbit
    /// overview eye was, so the opening framing is unchanged and
    /// only the movement mode differs. Base Planning constructs its
    /// own first-person camera at plan scale. No camera mode is
    /// persisted, so this only sets the fresh/default state; an
    /// explicit Orbit choice in the session is preserved by reset.
    pub(crate) fn first_person_overview() -> Self {
        let mut camera = Self::default();
        camera.position = camera.eye();
        camera.first_person = true;
        camera
    }
    pub(crate) fn eye(&self) -> V3 {
        if self.first_person {
            return self.position;
        }
        add(
            self.target,
            mul(
                [
                    self.pitch.cos() * self.yaw.sin(),
                    self.pitch.sin(),
                    self.pitch.cos() * self.yaw.cos(),
                ],
                self.distance,
            ),
        )
    }
    pub(crate) fn pan(&mut self, delta: egui::Vec2, height: f32) {
        let forward = unit(sub(self.target, self.eye()));
        let right = unit(cross([0.0, 1.0, 0.0], forward));
        let up = cross(forward, right);
        let scale = self.distance * 0.85 / height.max(1.0);
        self.target = add(
            self.target,
            add(mul(right, -delta.x * scale), mul(up, delta.y * scale)),
        );
    }
    pub(crate) fn orbit(&mut self, delta: egui::Vec2) {
        let eye = self.eye();
        self.yaw += delta.x * 0.006;
        self.pitch = (self.pitch + delta.y * 0.006).clamp(-1.52, 1.52);
        if self.first_person {
            self.position = eye;
        }
    }
    pub(crate) fn zoom(&mut self, scroll: f32) {
        if self.first_person {
            return;
        }
        self.distance = (self.distance * (-scroll * 0.002).exp()).clamp(5.0, 16000.0);
    }
    pub(crate) fn forward(&self) -> V3 {
        [
            -self.pitch.cos() * self.yaw.sin(),
            -self.pitch.sin(),
            -self.pitch.cos() * self.yaw.cos(),
        ]
    }
    /// Screen-right, screen-up and forward directions in world space.
    /// Projection and the planner background share this basis so their
    /// view directions cannot drift apart.
    pub(crate) fn basis(&self) -> (V3, V3, V3) {
        let forward = self.forward();
        // Unity terrain uses a left-handed world: +X east, +Y up, +Z north.
        // Reflect the camera basis when projecting into OpenGL so north and east
        // agree with the 2D map, markers and picking transform.
        let right = unit(cross([0.0, 1.0, 0.0], forward));
        let up = cross(forward, right);
        (right, up, forward)
    }
    /// Coefficients for a pixel's unnormalised world view direction:
    /// `centre + ndc.x * right + ndc.y * up`.
    pub(crate) fn background_rays(&self, aspect: f32) -> [V3; 3] {
        let (right, up, forward) = self.basis();
        let tangent = (45.0_f32.to_radians() * 0.5).tan();
        [
            forward,
            mul(right, aspect.max(0.01) * tangent),
            mul(up, tangent),
        ]
    }
    pub(crate) fn set_first_person(&mut self, enabled: bool) {
        let eye = self.eye();
        if self.first_person && !enabled {
            self.target = add(eye, mul(self.forward(), self.distance));
        }
        self.position = eye;
        self.first_person = enabled;
    }
    pub(crate) fn matrix(&self, aspect: f32) -> [f32; 16] {
        let eye = self.eye();
        let (s, u, f) = self.basis();
        let view = [
            s[0],
            u[0],
            -f[0],
            0.0,
            s[1],
            u[1],
            -f[1],
            0.0,
            s[2],
            u[2],
            -f[2],
            0.0,
            -dot(s, eye),
            -dot(u, eye),
            dot(f, eye),
            1.0,
        ];
        let near = if self.first_person {
            0.1
        } else {
            (self.distance * 0.0001).clamp(0.1, 1.0)
        };
        let far = 30000.0;
        let scale = 1.0 / (45.0_f32.to_radians() * 0.5).tan();
        matrix_mul(
            [
                scale / aspect.max(0.01),
                0.0,
                0.0,
                0.0,
                0.0,
                scale,
                0.0,
                0.0,
                0.0,
                0.0,
                (far + near) / (near - far),
                -1.0,
                0.0,
                0.0,
                2.0 * far * near / (near - far),
                0.0,
            ],
            view,
        )
    }
}
