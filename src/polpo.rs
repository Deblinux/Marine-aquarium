use std::f32::consts::{PI, TAU};
use std::io::Cursor;

use bytemuck::{Pod, Zeroable};
use glam::{Mat3, Mat4, Quat, Vec2, Vec3};
use image::{DynamicImage, ImageFormat, RgbaImage};
use rand::rngs::StdRng;
use rand::{Rng, SeedableRng};

// Il mantello del modello e' rivolto verso -Z: il "davanti" del polpo e' quindi +Z.
// Se nel tuo modello il polpo risultasse in retromarcia, imposta PI (180 gradi).
const POLPO_MODEL_YAW_OFFSET: f32 = 0.0;

// Zona di cammino sulla sabbia (piano XZ, unita' mondo).
pub const WALK_Z_MIN: f32 = -1.30;
pub const WALK_Z_MAX: f32 = 0.10;

// Andatura.
const WALK_SPEED: f32 = 0.20; // unita' mondo al secondo
const SWIM_SPEED: f32 = 0.75; // velocita' di picco durante la nuotata a getto
const GAIT_RATE: f32 = 0.9; // passi (cicli) al secondo
const JET_RATE: f32 = 0.7; // getti al secondo durante la nuotata
const BREATH_RATE: f32 = 0.35; // respiri al secondo

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct PolpoVertex {
    pub position: [f32; 3],
    pub normal: [f32; 3],
    pub uv: [f32; 2],
}

pub struct PolpoMeshData {
    pub vertices: Vec<PolpoVertex>,
    pub indices: Vec<u32>,
    /// Raggio massimo (in unita' modello) dell'impronta dei tentacoli sul piano XZ.
    pub radius: f32,
    pub base_color_rgba: [f32; 4],
    pub embedded_texture_bytes: Option<Vec<u8>>,
}

fn gltf_image_to_png_bytes(img: &gltf::image::Data) -> Option<Vec<u8>> {
    let rgba = match img.format {
        gltf::image::Format::R8G8B8A8 => {
            RgbaImage::from_raw(img.width, img.height, img.pixels.clone())?
        }
        gltf::image::Format::R8G8B8 => {
            let mut out = Vec::with_capacity((img.width * img.height * 4) as usize);
            for c in img.pixels.chunks(3) {
                out.extend_from_slice(c);
                out.push(255);
            }
            RgbaImage::from_raw(img.width, img.height, out)?
        }
        gltf::image::Format::R8 => {
            let mut out = Vec::with_capacity((img.width * img.height * 4) as usize);
            for &g in &img.pixels {
                out.extend_from_slice(&[g, g, g, 255]);
            }
            RgbaImage::from_raw(img.width, img.height, out)?
        }
        gltf::image::Format::R8G8 => {
            let mut out = Vec::with_capacity((img.width * img.height * 4) as usize);
            for c in img.pixels.chunks(2) {
                out.extend_from_slice(&[c[0], c[0], c[0], c[1]]);
            }
            RgbaImage::from_raw(img.width, img.height, out)?
        }
        _ => return None,
    };

    let mut png_bytes = Vec::new();
    DynamicImage::ImageRgba8(rgba)
        .write_to(&mut Cursor::new(&mut png_bytes), ImageFormat::Png)
        .ok()?;
    Some(png_bytes)
}

/// Geometria accumulata durante la visita del grafo di scena del glTF.
struct MeshAccum {
    vertices: Vec<PolpoVertex>,
    indices: Vec<u32>,
    base_color_rgba: [f32; 4],
    embedded_texture_bytes: Option<Vec<u8>>,
}

/// Visita il nodo e i suoi figli applicando le trasformazioni di nodo (matrici/TRS).
///
/// `polpo.glb` (export Sketchfab) ha il modello "in piedi" solo dopo aver composto le matrici
/// dei nodi: le posizioni grezze della mesh hanno invece il polpo steso su un fianco.
fn collect_node(
    node: &gltf::Node,
    parent: Mat4,
    buffers: &[gltf::buffer::Data],
    images: &[gltf::image::Data],
    acc: &mut MeshAccum,
) -> Result<(), String> {
    let world = parent * Mat4::from_cols_array_2d(&node.transform().matrix());

    if let Some(mesh) = node.mesh() {
        let normal_mat = Mat3::from_mat4(world).inverse().transpose();

        for prim in mesh.primitives() {
            if prim.mode() != gltf::mesh::Mode::Triangles {
                continue;
            }

            let pbr = prim.material().pbr_metallic_roughness();
            acc.base_color_rgba = pbr.base_color_factor();

            if acc.embedded_texture_bytes.is_none() {
                if let Some(info) = pbr.base_color_texture() {
                    let img_idx = info.texture().source().index();
                    if let Some(img_data) = images.get(img_idx) {
                        acc.embedded_texture_bytes = gltf_image_to_png_bytes(img_data);
                    }
                }
            }

            let reader = prim.reader(|buffer| buffers.get(buffer.index()).map(|b| b.as_ref()));

            let positions: Vec<[f32; 3]> = reader
                .read_positions()
                .ok_or_else(|| "Primitiva priva di POSITION".to_string())?
                .collect();

            let normals: Vec<[f32; 3]> = reader
                .read_normals()
                .map(|iter| iter.collect())
                .unwrap_or_else(|| vec![[0.0, 1.0, 0.0]; positions.len()]);

            let uvs: Vec<[f32; 2]> = reader
                .read_tex_coords(0)
                .map(|tc| tc.into_f32().collect())
                .unwrap_or_else(|| vec![[0.0, 0.0]; positions.len()]);

            let base_vertex = acc.vertices.len() as u32;
            for (i, p) in positions.iter().enumerate() {
                let pos = world.transform_point3(Vec3::from_array(*p));
                let n = normals.get(i).copied().unwrap_or([0.0, 1.0, 0.0]);
                let normal = (normal_mat * Vec3::from_array(n)).normalize_or_zero();
                acc.vertices.push(PolpoVertex {
                    position: pos.to_array(),
                    normal: normal.to_array(),
                    uv: uvs.get(i).copied().unwrap_or([0.0, 0.0]),
                });
            }

            if let Some(idx_reader) = reader.read_indices() {
                for idx in idx_reader.into_u32() {
                    acc.indices.push(base_vertex + idx);
                }
            } else {
                for i in 0..positions.len() as u32 {
                    acc.indices.push(base_vertex + i);
                }
            }
        }
    }

    for child in node.children() {
        collect_node(&child, world, buffers, images, acc)?;
    }
    Ok(())
}

/// Porta la mesh nello spazio locale standard: +Y = alto, +Z = avanti, origine sotto il corpo
/// (centro dell'impronta in XZ) e punto piu' basso dei tentacoli a Y = 0.
/// Restituisce il raggio massimo dell'impronta in XZ.
fn normalize_polpo_vertices(vertices: &mut [PolpoVertex]) -> f32 {
    let yaw_fix = Quat::from_rotation_y(POLPO_MODEL_YAW_OFFSET);

    let mut min_y = f32::INFINITY;
    let mut sum_xz = Vec2::ZERO;
    for v in vertices.iter_mut() {
        let p = yaw_fix * Vec3::from_array(v.position);
        let n = yaw_fix * Vec3::from_array(v.normal);
        v.position = p.to_array();
        v.normal = n.to_array();
        min_y = min_y.min(p.y);
        sum_xz += Vec2::new(p.x, p.z);
    }
    let center_xz = sum_xz / vertices.len().max(1) as f32;

    let mut radius = 0.0f32;
    for v in vertices.iter_mut() {
        let p = Vec3::new(
            v.position[0] - center_xz.x,
            v.position[1] - min_y,
            v.position[2] - center_xz.y,
        );
        radius = radius.max(Vec2::new(p.x, p.z).length());
        v.position = p.to_array();
    }
    radius
}

pub fn load_polpo_glb() -> Result<PolpoMeshData, String> {
    let glb_bytes = include_bytes!("../assets/polpo.glb");
    let (doc, buffers, images) =
        gltf::import_slice(glb_bytes).map_err(|e| format!("Errore lettura polpo.glb: {e}"))?;

    let mut acc = MeshAccum {
        vertices: Vec::new(),
        indices: Vec::new(),
        base_color_rgba: [0.75, 0.25, 0.35, 1.0],
        embedded_texture_bytes: None,
    };

    let scene = doc
        .default_scene()
        .or_else(|| doc.scenes().next())
        .ok_or_else(|| "polpo.glb non contiene scene".to_string())?;
    for node in scene.nodes() {
        collect_node(&node, Mat4::IDENTITY, &buffers, &images, &mut acc)?;
    }

    if acc.vertices.is_empty() || acc.indices.is_empty() {
        return Err("Nessuna mesh triangolare trovata in polpo.glb".to_string());
    }

    let radius = normalize_polpo_vertices(&mut acc.vertices);

    Ok(PolpoMeshData {
        vertices: acc.vertices,
        indices: acc.indices,
        radius,
        base_color_rgba: acc.base_color_rgba,
        embedded_texture_bytes: acc.embedded_texture_bytes,
    })
}

// ---------------------------------------------------------------------------------------------
// Comportamento
// ---------------------------------------------------------------------------------------------

fn smoothstep(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn wrap_angle(a: f32) -> f32 {
    (a + PI).rem_euclid(TAU) - PI
}

/// Fattore di smorzamento esponenziale indipendente dal frame rate.
fn damp(rate: f32, dt: f32) -> f32 {
    1.0 - (-rate * dt).exp()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// Cammina sul fondale.
    Walk,
    /// Sosta appoggiato alla sabbia.
    Rest,
    /// Si stacca dal fondo, nuota a getto e riatterra.
    Swim,
}

pub struct PolpoWalker {
    floor_y: f32,
    scale: f32,
    /// Raggio dell'impronta in unita' mondo (gia' scalato).
    radius: f32,
    rng: StdRng,

    mode: Mode,
    mode_time: f32,
    mode_duration: f32,
    swim_height: f32,

    pos: Vec2, // x, z sul fondale
    yaw: f32,  // direzione di marcia: il muso guarda sempre li'
    turn_rate: f32,
    turn_target: f32,
    turn_timer: f32,
    speed: f32,

    lift: f32, // altezza sopra la sabbia
    pitch: f32,

    gait_phase: f32,
    jet_phase: f32,
    breath_phase: f32,
}

impl PolpoWalker {
    pub fn new(floor_y: f32, scale: f32, model_radius: f32) -> Self {
        let mut rng = StdRng::from_entropy();
        let pos = Vec2::new(
            rng.gen_range(-0.8..0.8),
            0.5 * (WALK_Z_MIN + WALK_Z_MAX),
        );
        let yaw = rng.gen_range(-PI..PI);
        let mut walker = Self {
            floor_y,
            scale,
            radius: model_radius * scale,
            rng,
            mode: Mode::Walk,
            mode_time: 0.0,
            mode_duration: 8.0,
            swim_height: 0.0,
            pos,
            yaw,
            turn_rate: 0.0,
            turn_target: 0.0,
            turn_timer: 0.0,
            speed: 0.0,
            lift: 0.0,
            pitch: 0.0,
            gait_phase: 0.0,
            jet_phase: 0.0,
            breath_phase: 0.0,
        };
        walker.start_mode(Mode::Walk);
        walker
    }

    fn start_mode(&mut self, mode: Mode) {
        self.mode = mode;
        self.mode_time = 0.0;
        self.mode_duration = match mode {
            Mode::Walk => self.rng.gen_range(6.0..14.0),
            Mode::Rest => self.rng.gen_range(2.0..5.0),
            Mode::Swim => self.rng.gen_range(4.5..6.5),
        };
        if mode == Mode::Swim {
            self.swim_height = self.rng.gen_range(0.45..0.75);
            self.jet_phase = -0.5 * PI; // la nuotata parte da un getto a riposo
        }
    }

    fn pick_next_mode(&mut self) {
        let next = match self.mode {
            Mode::Walk => {
                if self.rng.gen_bool(0.35) {
                    Mode::Swim
                } else {
                    Mode::Rest
                }
            }
            Mode::Rest | Mode::Swim => Mode::Walk,
        };
        self.start_mode(next);
    }

    /// Avanza la simulazione di `dt` secondi e restituisce la matrice modello.
    /// `half_x` e' la semi-larghezza visibile della vasca alla profondita' del fondale.
    pub fn update_and_model_matrix(&mut self, dt: f32, half_x: f32) -> Mat4 {
        let dt = dt.clamp(0.0, 0.1);

        // --- Macchina a stati -------------------------------------------------------------
        self.mode_time += dt;
        if self.mode_time >= self.mode_duration {
            self.pick_next_mode();
        }

        // Inviluppo della nuotata: sale dolcemente, resta in quota, scende e riatterra.
        let swim_env = if self.mode == Mode::Swim {
            let u = self.mode_time / self.mode_duration;
            smoothstep(0.0, 0.30, u) * (1.0 - smoothstep(0.68, 1.0, u))
        } else {
            0.0
        };

        // --- Velocita' --------------------------------------------------------------------
        self.breath_phase += dt * TAU * BREATH_RATE;
        self.jet_phase += dt * TAU * JET_RATE;

        let mobility = (self.speed / WALK_SPEED).clamp(0.0, 1.0);
        self.gait_phase += dt * TAU * GAIT_RATE * mobility;

        // Camminata: passi morbidi, la velocita' pulsa leggermente a ogni passo.
        let step = 0.5 + 0.5 * self.gait_phase.sin();
        let walk_speed = WALK_SPEED * (0.65 + 0.35 * step);
        // Nuotata a getto: spinta a impulsi, poi scivolata.
        let jet = 0.5 + 0.5 * self.jet_phase.sin();
        let jet_pulse = jet * jet;
        let swim_speed = SWIM_SPEED * (0.25 + 0.75 * jet_pulse);

        let target_speed = match self.mode {
            Mode::Rest => 0.0,
            Mode::Walk => walk_speed,
            Mode::Swim => walk_speed + (swim_speed - walk_speed) * swim_env,
        };
        let speed_rate = if self.mode == Mode::Swim { 6.0 } else { 2.5 };
        self.speed += (target_speed - self.speed) * damp(speed_rate, dt);

        // --- Sterzata organica ------------------------------------------------------------
        self.turn_timer -= dt;
        if self.turn_timer <= 0.0 {
            self.turn_target = self.rng.gen_range(-0.45..0.45);
            self.turn_timer = self.rng.gen_range(1.5..3.5);
        }

        let limit_x = (half_x - self.radius).max(0.6);
        let swimming = self.mode == Mode::Swim;
        let margin_x = if swimming { 0.9 } else { 0.6 };
        let margin_z = if swimming { 0.45 } else { 0.3 }; // la fascia di sabbia e' poco profonda
        // Valuta la vicinanza ai bordi sia da dove si trova sia da dove arrivera' a breve
        // (previsione ~1.6 s): cosi' inizia a curvare in anticipo, anche a velocita' di nuotata.
        let ahead = self.pos + Vec2::new(self.yaw.sin(), self.yaw.cos()) * self.speed * 1.6;
        let mut wall = 0.0f32;
        for p in [self.pos, ahead] {
            let near_x = (p.x.abs() - (limit_x - margin_x)) / margin_x;
            let near_far = (WALK_Z_MIN + margin_z - p.y) / margin_z;
            let near_close = (p.y - (WALK_Z_MAX - margin_z)) / margin_z;
            wall = wall.max(near_x).max(near_far).max(near_close);
        }
        let wall = wall.clamp(0.0, 1.0);

        let mut turn_cmd = self.turn_target;
        if wall > 0.0 {
            // Vicino ai bordi curva dolcemente verso il centro della zona di cammino.
            let to_center = Vec2::new(-self.pos.x, 0.5 * (WALK_Z_MIN + WALK_Z_MAX) - self.pos.y);
            let desired = to_center.x.atan2(to_center.y);
            let diff = wrap_angle(desired - self.yaw);
            let steer = diff.clamp(-1.0, 1.0) * 1.4;
            turn_cmd += (steer - turn_cmd) * smoothstep(0.0, 0.5, wall);
        }
        // Da fermo non ruota su se stesso: gira solo mentre avanza.
        turn_cmd *= mobility;
        let turn_response = 2.0 + 2.5 * wall; // piu' pronto a sterzare quando e' vicino a un bordo
        self.turn_rate += (turn_cmd - self.turn_rate) * damp(turn_response, dt);
        self.yaw = wrap_angle(self.yaw + self.turn_rate * dt);

        // --- Spostamento (sempre lungo la direzione verso cui guarda) ---------------------
        let dir = Vec2::new(self.yaw.sin(), self.yaw.cos());
        self.pos += dir * self.speed * dt;
        self.pos.x = self.pos.x.clamp(-limit_x, limit_x);
        self.pos.y = self.pos.y.clamp(WALK_Z_MIN, WALK_Z_MAX);

        // --- Posa: quota, inclinazione, respiro e pulsazione ------------------------------
        let pitch_target = 0.8 * swim_env.powf(1.5);
        self.pitch += (pitch_target - self.pitch) * damp(5.0, dt);
        let roll = 0.03 * self.gait_phase.sin() * mobility;

        // Mai sotto la sabbia: quando il corpo e' inclinato i bordi dei tentacoli scendono.
        let clearance = self.radius * (self.pitch.sin().abs() + roll.sin().abs());
        self.lift = (self.swim_height * swim_env).max(clearance);

        let breath = self.breath_phase.sin();
        let pulse_walk = (self.gait_phase * 2.0).sin();
        let squash = 1.0
            + 0.03 * breath * (1.0 - 0.5 * mobility)
            + 0.04 * pulse_walk * mobility
            + 0.06 * swim_env * jet_pulse;
        let widen = 1.0 - 0.5 * (squash - 1.0);

        let rotation = Quat::from_rotation_y(self.yaw)
            * Quat::from_rotation_x(self.pitch)
            * Quat::from_rotation_z(roll);

        Mat4::from_scale_rotation_translation(
            Vec3::new(widen, squash, widen) * self.scale,
            rotation,
            Vec3::new(self.pos.x, self.floor_y + self.lift, self.pos.y),
        )
    }
}
