use std::collections::HashMap;
use std::env;
use std::f32::consts::PI;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bytemuck::{Pod, Zeroable};
use glam::{Mat3, Mat4, Vec3};

use rand::Rng;
use winit::dpi::PhysicalSize;
use winit::event::{ElementState, Event, WindowEvent};
use winit::event_loop::{ControlFlow, EventLoop};

use winit::window::{Fullscreen, Window, WindowBuilder};

mod polpo;

const TARGET_FPS: f32 = 30.0;
const FRAME_DT: f32 = 1.0 / TARGET_FPS;
const FISH_COUNT: usize = 12;
const BUBBLE_COUNT: usize = 36;
const MAX_BUBBLES: usize = 80;
const MAX_PER_FISH: usize = 6;
const MAX_TOTAL_FISH: usize = 18;

// Camera e vasca (unita' mondo). La vasca e' spostata verso l'alto per far nuotare i pesci
// nell'acqua aperta dello sfondo, sopra la sabbia.
const CAM_POS: Vec3 = Vec3::new(0.0, 0.1, 4.2);
const CAM_TARGET: Vec3 = Vec3::new(0.0, -0.05, 0.0);
const FOV_Y_DEG: f32 = 50.0;
const TANK_Y_MIN: f32 = -0.60;
const TANK_Y_MAX: f32 = 1.10;
const TANK_Z_MIN: f32 = -2.2;
const TANK_Z_MAX: f32 = 1.2;
const BUBBLE_Y_MIN: f32 = -1.2; // le bollicine salgono dal fondo fino oltre il bordo alto dello schermo
const BUBBLE_Y_MAX: f32 = 1.9;

const POLPO_FLOOR_Y: f32 = -1.56;
const POLPO_SCALE: f32 = 0.25;

// Sfondo
const BACKGROUND_MAX_WIDTH: u32 = 2048; // immagini piu' grandi vengono ridotte al caricamento

// Comportamento da screensaver: input ignorati nei primi istanti, poi uscita su tasto/clic/rotella/tocco
// o movimento del mouse oltre la soglia (in pixel, misurata dalla posizione di partenza).
const INPUT_GRACE: Duration = Duration::from_millis(800);
const MOUSE_EXIT_THRESHOLD_PX: f64 = 12.0;

// Shader WGSL (file separati in src/shaders/). `common.wgsl` viene anteposto a ciascuno.
const SHADER_COMMON: &str = include_str!("shaders/common.wgsl");
const SHADER_FISH: &str = include_str!("shaders/fish.wgsl");
const SHADER_BUBBLE: &str = include_str!("shaders/bubble.wgsl");
const SHADER_BACKGROUND: &str = include_str!("shaders/background.wgsl");

// Asset incorporati direttamente nel binario eseguibile
struct EmbeddedBg {
    id: &'static str,
    label: &'static str,
    bytes: &'static [u8],
}

const EMBEDDED_BGS: &[EmbeddedBg] = &[
    EmbeddedBg {
        id: "default",
        label: "Acquario classico",
        bytes: include_bytes!("../assets/sfondo.jpg"),
    },
    EmbeddedBg {
        id: "coralli",
        label: "Barriera corallina",
        bytes: include_bytes!("../assets/sfondo_coralli.jpg"),
    },
    EmbeddedBg {
        id: "abisso",
        label: "Fondale profondo",
        bytes: include_bytes!("../assets/sfondo_abisso.jpg"),
    },
    EmbeddedBg {
        id: "tropicale",
        label: "Laguna tropicale",
        bytes: include_bytes!("../assets/sfondo_tropicale.jpg"),
    },
    EmbeddedBg {
        id: "relitto",
        label: "Relitto sommerso",
        bytes: include_bytes!("../assets/sfondo_relitto.jpg"),
    },
];

struct EmbeddedGlb {
    name: &'static str,
    bytes: &'static [u8],
}

const EMBEDDED_GLBS: &[EmbeddedGlb] = &[
    EmbeddedGlb {
        name: "pesce1",
        bytes: include_bytes!("../assets/pesce1.glb"),
    },
    EmbeddedGlb {
        name: "pesce2",
        bytes: include_bytes!("../assets/pesce2.glb"),
    },
    EmbeddedGlb {
        name: "pesce3",
        bytes: include_bytes!("../assets/pesce3.glb"),
    },
    EmbeddedGlb {
        name: "pesce4",
        bytes: include_bytes!("../assets/pesce4.glb"),
    },
    EmbeddedGlb {
        name: "pesce5",
        bytes: include_bytes!("../assets/pesce5.glb"),
    },
    EmbeddedGlb {
        name: "pesce6",
        bytes: include_bytes!("../assets/pesce6.glb"),
    },
];

struct AquariumConfig {
    polpo: bool,
    counts: HashMap<String, usize>,
    has_file: bool,
    bubbles_count: usize,
    bubble_speed_mult: f32,
}

fn load_aquarium_config() -> AquariumConfig {
    let mut cfg = AquariumConfig {
        polpo: true,
        counts: HashMap::new(),
        has_file: false,
        bubbles_count: BUBBLE_COUNT,
        bubble_speed_mult: 1.0,
    };

    let Some(base) = env::var_os("XDG_CONFIG_HOME")
        .map(std::path::PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join(".config")))
    else {
        return cfg;
    };

    let path = base.join("marine_aquarium").join("acquario.txt");
    let Ok(raw) = std::fs::read_to_string(path) else {
        return cfg;
    };

    cfg.has_file = true;
    for line in raw.lines() {
        let line = line.split('#').next().unwrap_or("").trim();
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let key = k.trim().to_ascii_lowercase();
        let val = v.trim().to_ascii_lowercase();
        if key == "polpo" {
            cfg.polpo = matches!(val.as_str(), "1" | "true" | "si" | "sì" | "yes" | "on");
        } else if key == "bollicine" {
            cfg.bubbles_count = match val.as_str() {
                "0" | "no" | "off" | "nessuna" | "none" => 0,
                "poche" | "low" | "few" => 16,
                "normali" | "normale" | "normal" | "medium" => BUBBLE_COUNT,
                "tante" | "molte" | "high" | "many" => 64,
                _ => val.parse::<usize>().unwrap_or(BUBBLE_COUNT).min(MAX_BUBBLES),
            };
        } else if key == "velocita_bollicine" {
            cfg.bubble_speed_mult = match val.as_str() {
                "lente" | "lenta" | "slow" => 0.6,
                "normali" | "normale" | "normal" | "medium" => 1.0,
                "veloci" | "veloce" | "fast" => 1.65,
                _ => val.parse::<f32>().unwrap_or(1.0).clamp(0.25, 3.0),
            };
        } else if let Ok(n) = val.parse::<usize>() {
            cfg.counts.insert(key, n.min(MAX_PER_FISH));
        }
    }

    let mut total: usize = cfg.counts.values().copied().sum();
    while total > MAX_TOTAL_FISH {
        let Some((max_key, _)) = cfg
            .counts
            .iter()
            .max_by_key(|(_, &count)| count)
            .map(|(k, &c)| (k.clone(), c))
        else {
            break;
        };
        if let Some(c) = cfg.counts.get_mut(&max_key) {
            if *c > 0 {
                *c -= 1;
                total -= 1;
            } else {
                break;
            }
        }
    }

    cfg
}

fn shader_source(body: &str) -> String {
    format!("{SHADER_COMMON}\n{body}")
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Vertex {
    pos: [f32; 3],
    normal: [f32; 3],
    color: [f32; 3],
    uv: [f32; 2],
}

impl Vertex {
    fn desc() -> wgpu::VertexBufferLayout<'static> {
        wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<Vertex>() as wgpu::BufferAddress,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &[
                wgpu::VertexAttribute {
                    offset: 0,
                    shader_location: 0,
                    format: wgpu::VertexFormat::Float32x3,
                },
                wgpu::VertexAttribute {
                    offset: 12,
                    shader_location: 1,
                    format: wgpu::VertexFormat::Float32x3,
                },
                wgpu::VertexAttribute {
                    offset: 24,
                    shader_location: 2,
                    format: wgpu::VertexFormat::Float32x3,
                },
                wgpu::VertexAttribute {
                    offset: 36,
                    shader_location: 3,
                    format: wgpu::VertexFormat::Float32x2,
                },
            ],
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Globals {
    view_proj: [[f32; 4]; 4],
    camera_pos: [f32; 3],
    time: f32,
    fog_color: [f32; 3],
    fog_start: f32,
    fog_end: f32,
    ambient: f32,
    bg_aspect: f32,
    screen_aspect: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct FishInstanceRaw {
    model_col0: [f32; 4],
    model_col1: [f32; 4],
    model_col2: [f32; 4],
    model_col3: [f32; 4],
    swim: [f32; 4],
    color_tint: [f32; 3],
    _pad: f32,
}

impl FishInstanceRaw {
    fn desc() -> wgpu::VertexBufferLayout<'static> {
        wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<FishInstanceRaw>() as wgpu::BufferAddress,
            step_mode: wgpu::VertexStepMode::Instance,
            attributes: &[
                wgpu::VertexAttribute {
                    offset: 0,
                    shader_location: 4,
                    format: wgpu::VertexFormat::Float32x4,
                },
                wgpu::VertexAttribute {
                    offset: 16,
                    shader_location: 5,
                    format: wgpu::VertexFormat::Float32x4,
                },
                wgpu::VertexAttribute {
                    offset: 32,
                    shader_location: 6,
                    format: wgpu::VertexFormat::Float32x4,
                },
                wgpu::VertexAttribute {
                    offset: 48,
                    shader_location: 7,
                    format: wgpu::VertexFormat::Float32x4,
                },
                wgpu::VertexAttribute {
                    offset: 64,
                    shader_location: 8,
                    format: wgpu::VertexFormat::Float32x4,
                },
                wgpu::VertexAttribute {
                    offset: 80,
                    shader_location: 9,
                    format: wgpu::VertexFormat::Float32x3,
                },
            ],
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct BubbleInstanceRaw {
    pos_scale: [f32; 4],
    alpha: f32,
    _pad: [f32; 3],
}

impl BubbleInstanceRaw {
    fn desc() -> wgpu::VertexBufferLayout<'static> {
        wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<BubbleInstanceRaw>() as wgpu::BufferAddress,
            step_mode: wgpu::VertexStepMode::Instance,
            attributes: &[
                wgpu::VertexAttribute {
                    offset: 0,
                    shader_location: 1,
                    format: wgpu::VertexFormat::Float32x4,
                },
                wgpu::VertexAttribute {
                    offset: 16,
                    shader_location: 2,
                    format: wgpu::VertexFormat::Float32,
                },
            ],
        }
    }
}

struct MeshGpu {
    vertex_buf: wgpu::Buffer,
    index_buf: wgpu::Buffer,
    index_count: u32,
}

struct TextureGpu {
    _texture: wgpu::Texture,
    view: wgpu::TextureView,
}

struct FishModel {
    mesh: MeshGpu,
    texture_index: Option<usize>,
}

struct Fish {
    model_index: usize,
    pos: Vec3,
    velocity: Vec3,
    yaw: f32,
    pitch: f32,
    speed: f32,
    base_speed: f32,
    target_yaw: f32,
    target_pitch: f32,
    wander_timer: f32,
    turn_speed: f32,
    pitch_turn_speed: f32,
    scale: f32,
    phase: f32,
    swim_freq: f32,
    tail_amp: f32,
    tint: [f32; 3],
}

struct Bubble {
    pos: Vec3,
    radius: f32,
    speed: f32,
    wobble_phase: f32,
    wobble_amp: f32,
    wobble_speed: f32,
    base_x: f32,
    base_z: f32,
    alpha: f32,
}

struct AppState {
    surface: wgpu::Surface<'static>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    config: wgpu::SurfaceConfiguration,
    size: PhysicalSize<u32>,
    window: Arc<Window>,

    fish_pipeline: wgpu::RenderPipeline,
    bubble_pipeline: wgpu::RenderPipeline,
    globals_buf: wgpu::Buffer,
    globals_bind: wgpu::BindGroup,
    _texture_bind_layout: wgpu::BindGroupLayout,
    white_bind_group: wgpu::BindGroup,

    bg_pipeline: wgpu::RenderPipeline,
    bg_bind_group: Option<wgpu::BindGroup>,
    _bg_texture: Option<TextureGpu>,
    bg_aspect: f32,

    fish_models: Vec<FishModel>,
    _textures: Vec<TextureGpu>,
    texture_binds: Vec<wgpu::BindGroup>,
    fish: Vec<Fish>,
    fish_instance_buf: wgpu::Buffer,
    fish_instance_capacity: usize,

    polpo_mesh: Option<MeshGpu>,
    polpo_tex_bind: Option<wgpu::BindGroup>,
    _polpo_tex: Option<TextureGpu>,
    polpo_walker: Option<polpo::PolpoWalker>,
    polpo_model_mat: Mat4,
    polpo_instance_buf: wgpu::Buffer,

    bubble_mesh_vb: wgpu::Buffer,
    bubble_mesh_ib: wgpu::Buffer,
    bubble_index_count: u32,
    bubbles: Vec<Bubble>,
    bubble_speed_mult: f32,
    bubble_instance_buf: wgpu::Buffer,

    depth_view: wgpu::TextureView,
    start_time: Instant,
    last_frame: Instant,
    mouse_anchor: Option<(f64, f64)>,
}

fn clamp(v: f32, lo: f32, hi: f32) -> f32 {
    v.max(lo).min(hi)
}
fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}
fn wrap_angle(mut a: f32) -> f32 {
    while a > PI {
        a -= PI * 2.0;
    }
    while a < -PI {
        a += PI * 2.0;
    }
    a
}

fn make_white_texture(device: &wgpu::Device, queue: &wgpu::Queue) -> TextureGpu {
    let size = wgpu::Extent3d {
        width: 1,
        height: 1,
        depth_or_array_layers: 1,
    };
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("white"),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8UnormSrgb,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    queue.write_texture(
        wgpu::ImageCopyTexture {
            texture: &texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        &[255u8, 255, 255, 255],
        wgpu::ImageDataLayout {
            offset: 0,
            bytes_per_row: Some(4),
            rows_per_image: Some(1),
        },
        size,
    );
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    TextureGpu {
        _texture: texture,
        view,
    }
}

fn texture_from_image(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    img: &image::RgbaImage,
    label: &str,
) -> TextureGpu {
    let (w, h) = img.dimensions();
    let size = wgpu::Extent3d {
        width: w.max(1),
        height: h.max(1),
        depth_or_array_layers: 1,
    };
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8UnormSrgb,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    queue.write_texture(
        wgpu::ImageCopyTexture {
            texture: &texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        img.as_raw(),
        wgpu::ImageDataLayout {
            offset: 0,
            bytes_per_row: Some(4 * w),
            rows_per_image: Some(h),
        },
        size,
    );
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    TextureGpu {
        _texture: texture,
        view,
    }
}

fn make_texture_bind_group_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("texture_bind_layout"),
        entries: &[
            wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 1,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                count: None,
            },
        ],
    })
}

fn make_texture_bind_group(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    view: &wgpu::TextureView,
    sampler: &wgpu::Sampler,
    label: &str,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some(label),
        layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(view),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::Sampler(sampler),
            },
        ],
    })
}

fn create_depth_view(
    device: &wgpu::Device,
    config: &wgpu::SurfaceConfiguration,
) -> wgpu::TextureView {
    let tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("depth"),
        size: wgpu::Extent3d {
            width: config.width.max(1),
            height: config.height.max(1),
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Depth32Float,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    tex.create_view(&wgpu::TextureViewDescriptor::default())
}

#[derive(Clone)]
struct CpuMesh {
    vertices: Vec<Vertex>,
    indices: Vec<u32>,
    texture_index: Option<usize>,
}

fn load_glb_models(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
) -> (Vec<FishModel>, Vec<TextureGpu>) {
    let mut models: Vec<FishModel> = Vec::new();
    let mut textures: Vec<TextureGpu> = Vec::new();

    for glb in EMBEDDED_GLBS {
        println!("Carico modello GLB incorporato: {}.glb", glb.name);
        match load_one_glb_from_bytes(glb.bytes) {
            Ok((mesh, images)) => {
                let base_tex = textures.len();
                for (i, img) in images.iter().enumerate() {
                    textures.push(texture_from_image(
                        device,
                        queue,
                        img,
                        &format!("{}.glb#{}", glb.name, i),
                    ));
                }
                let tex_index = mesh
                    .texture_index
                    .filter(|&ti| ti < images.len())
                    .map(|ti| base_tex + ti);
                models.push(cpu_mesh_to_model(
                    device,
                    mesh.vertices,
                    mesh.indices,
                    tex_index,
                    Path::new(glb.name),
                    None,
                ));
            }
            Err(e) => {
                eprintln!("  errore caricamento {}.glb: {}", glb.name, e);
            }
        }
    }

    if models.is_empty() {
        eprintln!("Nessun modello .glb incorporato valido, uso pesce procedurale.");
        let (verts, idxs) = make_fallback_fish_mesh();
        let orientation = ModelOrientation {
            nose: Vec3::X,
            up: Vec3::Y,
        };
        models.push(cpu_mesh_to_model(
            device,
            verts,
            idxs,
            None,
            Path::new("fallback"),
            Some(orientation),
        ));
    }

    (models, textures)
}

fn parse_bg_arg() -> Option<String> {
    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--bg" {
            return args
                .next()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
        }
        if let Some(val) = arg.strip_prefix("--bg=") {
            let t = val.trim();
            if !t.is_empty() {
                return Some(t.to_string());
            }
        }
    }
    None
}

fn config_bg_id() -> Option<String> {
    let base = env::var_os("XDG_CONFIG_HOME")
        .map(std::path::PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join(".config")))?;
    let cfg_file = base.join("marine_aquarium").join("sfondo.txt");
    let raw = std::fs::read_to_string(cfg_file).ok()?;
    let trimmed = raw.trim().to_string();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed)
    }
}

fn pick_embedded_bg(id: Option<&str>) -> &'static EmbeddedBg {
    if let Some(target) = id {
        if let Some(found) = EMBEDDED_BGS
            .iter()
            .find(|b| b.id.eq_ignore_ascii_case(target))
        {
            return found;
        }
    }
    &EMBEDDED_BGS[0]
}

fn load_background(
    bg_id: Option<&str>,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    layout: &wgpu::BindGroupLayout,
    sampler: &wgpu::Sampler,
) -> (Option<TextureGpu>, Option<wgpu::BindGroup>, f32) {
    let chosen = pick_embedded_bg(bg_id);
    match image::load_from_memory(chosen.bytes) {
        Ok(img) => {
            let mut rgba = img.to_rgba8();
            let (w, h) = rgba.dimensions();
            if w > BACKGROUND_MAX_WIDTH {
                let nh = ((h as f32) * BACKGROUND_MAX_WIDTH as f32 / w as f32)
                    .round()
                    .max(1.0) as u32;
                rgba = image::imageops::resize(
                    &rgba,
                    BACKGROUND_MAX_WIDTH,
                    nh,
                    image::imageops::FilterType::Triangle,
                );
            }
            let (w, h) = rgba.dimensions();
            let tex = texture_from_image(device, queue, &rgba, "sfondo");
            let bind = make_texture_bind_group(device, layout, &tex.view, sampler, "sfondo_bg");
            println!(
                "Sfondo '{}' ({}) caricato ({}x{})",
                chosen.id, chosen.label, w, h
            );
            (Some(tex), Some(bind), w as f32 / h.max(1) as f32)
        }
        Err(e) => {
            eprintln!(
                "Sfondo '{}' non disponibile ({e}): uso il gradiente acquatico.",
                chosen.id
            );
            (None, None, 0.0)
        }
    }
}

fn load_one_glb_from_bytes(bytes: &[u8]) -> Result<(CpuMesh, Vec<image::RgbaImage>), String> {
    let (doc, buffers, images) = gltf::import_slice(bytes).map_err(|e| format!("{e}"))?;

    let mut rgba_images: Vec<image::RgbaImage> = Vec::new();
    for img in images.iter() {
        let rgba = match img.format {
            gltf::image::Format::R8G8B8A8 => {
                image::RgbaImage::from_raw(img.width, img.height, img.pixels.clone())
                    .ok_or_else(|| "bad rgba image".to_string())?
            }
            gltf::image::Format::R8G8B8 => {
                let mut out = Vec::with_capacity((img.width * img.height * 4) as usize);
                for c in img.pixels.chunks(3) {
                    out.extend_from_slice(c);
                    out.push(255);
                }
                image::RgbaImage::from_raw(img.width, img.height, out)
                    .ok_or_else(|| "bad rgb image".to_string())?
            }
            gltf::image::Format::R8 => {
                let mut out = Vec::with_capacity((img.width * img.height * 4) as usize);
                for &g in &img.pixels {
                    out.extend_from_slice(&[g, g, g, 255]);
                }
                image::RgbaImage::from_raw(img.width, img.height, out)
                    .ok_or_else(|| "bad r image".to_string())?
            }
            gltf::image::Format::R8G8 => {
                let mut out = Vec::with_capacity((img.width * img.height * 4) as usize);
                for c in img.pixels.chunks(2) {
                    out.extend_from_slice(&[c[0], c[0], c[0], c[1]]);
                }
                image::RgbaImage::from_raw(img.width, img.height, out)
                    .ok_or_else(|| "bad rg image".to_string())?
            }
            _ => {
                if img.pixels.len() == (img.width * img.height * 4) as usize {
                    image::RgbaImage::from_raw(img.width, img.height, img.pixels.clone())
                        .ok_or_else(|| "bad image".to_string())?
                } else {
                    let mut out = vec![255u8; (img.width * img.height * 4) as usize];
                    let n = out.len().min(img.pixels.len());
                    out[..n].copy_from_slice(&img.pixels[..n]);
                    image::RgbaImage::from_raw(img.width, img.height, out)
                        .ok_or_else(|| "bad image".to_string())?
                }
            }
        };
        rgba_images.push(rgba);
    }

    let mut node_world: HashMap<usize, Mat4> = HashMap::new();
    for scene in doc.scenes() {
        for node in scene.nodes() {
            collect_node_transforms(node, Mat4::IDENTITY, &mut node_world);
        }
    }

    let mut vertices: Vec<Vertex> = Vec::new();
    let mut indices: Vec<u32> = Vec::new();
    let mut used_texture: Option<usize> = None;

    for node in doc.nodes() {
        let Some(mesh) = node.mesh() else {
            continue;
        };
        let world = node_world
            .get(&node.index())
            .copied()
            .unwrap_or_else(|| Mat4::IDENTITY);
        let normal_mat = Mat3::from_mat4(world).inverse().transpose();
        for prim in mesh.primitives() {
            let reader = prim.reader(|buffer| Some(&buffers[buffer.index()]));
            let Some(pos_reader) = reader.read_positions() else {
                continue;
            };
            let positions: Vec<[f32; 3]> = pos_reader.collect();
            let normals: Vec<[f32; 3]> = reader
                .read_normals()
                .map(|it| it.collect())
                .unwrap_or_else(|| vec![[0.0, 1.0, 0.0]; positions.len()]);
            let uvs: Vec<[f32; 2]> = reader
                .read_tex_coords(0)
                .map(|it| it.into_f32().collect())
                .unwrap_or_else(|| vec![[0.0, 0.0]; positions.len()]);
            let colors: Vec<[f32; 3]> = if let Some(cr) = reader.read_colors(0) {
                cr.into_rgb_f32().collect()
            } else {
                vec![[1.0, 1.0, 1.0]; positions.len()]
            };

            let base_color = prim.material().pbr_metallic_roughness().base_color_factor();
            let mat_color = [base_color[0], base_color[1], base_color[2]];

            if used_texture.is_none() {
                if let Some(info) = prim
                    .material()
                    .pbr_metallic_roughness()
                    .base_color_texture()
                {
                    let tex = info.texture();
                    let img_index = tex.source().index();
                    if img_index < rgba_images.len() {
                        used_texture = Some(img_index);
                    }
                }
            }

            let base_vertex = vertices.len() as u32;
            let vcount = positions.len().min(normals.len()).min(uvs.len());
            for i in 0..vcount {
                let p = world.transform_point3(Vec3::from_array(positions[i]));
                let n = (normal_mat * Vec3::from_array(normals[i])).normalize_or_zero();
                let c = [
                    colors[i][0] * mat_color[0],
                    colors[i][1] * mat_color[1],
                    colors[i][2] * mat_color[2],
                ];
                vertices.push(Vertex {
                    pos: p.to_array(),
                    normal: n.to_array(),
                    color: c,
                    uv: uvs.get(i).copied().unwrap_or([0.0, 0.0]),
                });
            }

            if let Some(read_indices) = reader.read_indices() {
                for idx in read_indices.into_u32() {
                    if idx < vcount as u32 {
                        indices.push(base_vertex + idx);
                    }
                }
            } else {
                for i in 0..(vcount as u32) {
                    indices.push(base_vertex + i);
                }
            }
        }
    }

    if vertices.is_empty() || indices.is_empty() {
        return Err("nessuna geometria trovata".into());
    }

    Ok((
        CpuMesh {
            vertices,
            indices,
            texture_index: used_texture,
        },
        rgba_images,
    ))
}

fn collect_node_transforms(node: gltf::Node, parent: Mat4, out: &mut HashMap<usize, Mat4>) {
    let local = Mat4::from_cols_array_2d(&node.transform().matrix());
    let world = parent * local;
    out.insert(node.index(), world);
    for child in node.children() {
        collect_node_transforms(child, world, out);
    }
}

#[derive(Clone, Copy, Debug)]
struct ModelOrientation {
    nose: Vec3,
    up: Vec3,
}

fn known_orientation(stem: &str) -> Option<ModelOrientation> {
    match stem.to_ascii_lowercase().as_str() {
        "pesce1" => Some(ModelOrientation {
            nose: Vec3::NEG_X,
            up: Vec3::Y,
        }),
        "pesce2" => Some(ModelOrientation {
            nose: Vec3::NEG_Z,
            up: Vec3::Y,
        }),
        "pesce5" => Some(ModelOrientation {
            nose: Vec3::Z,
            up: Vec3::Y,
        }),
        _ => None,
    }
}

fn auto_orientation(vertices: &[Vertex]) -> ModelOrientation {
    let (min, max) = bounds(vertices);
    let size = max - min;
    let long = if size.x >= size.y && size.x >= size.z {
        0
    } else if size.y >= size.z {
        1
    } else {
        2
    };
    let up_axis = if long != 1 {
        1
    } else if size.x >= size.z {
        0
    } else {
        2
    };
    let center = (min + max) * 0.5;
    let mut centroid = Vec3::ZERO;
    for v in vertices {
        centroid += Vec3::from_array(v.pos);
    }
    centroid /= vertices.len().max(1) as f32;
    let sign = if (centroid - center)[long] >= 0.0 {
        1.0
    } else {
        -1.0
    };
    ModelOrientation {
        nose: axis_unit(long) * sign,
        up: axis_unit(up_axis),
    }
}

fn bounds(vertices: &[Vertex]) -> (Vec3, Vec3) {
    let mut min = Vec3::splat(f32::INFINITY);
    let mut max = Vec3::splat(f32::NEG_INFINITY);
    for v in vertices {
        let p = Vec3::from_array(v.pos);
        min = min.min(p);
        max = max.max(p);
    }
    (min, max)
}

fn orient_and_normalize(vertices: &mut [Vertex], o: ModelOrientation) {
    let (min, max) = bounds(vertices);
    let center = (min + max) * 0.5;
    let nose = o.nose.normalize();
    let up = (o.up - nose * o.up.dot(nose)).normalize();
    let side = nose.cross(up);
    let rot = Mat3::from_cols(nose, up, side).transpose();
    for v in vertices.iter_mut() {
        let p = rot * (Vec3::from_array(v.pos) - center);
        let n = (rot * Vec3::from_array(v.normal)).normalize_or_zero();
        v.pos = p.to_array();
        v.normal = n.to_array();
    }

    let (min2, max2) = bounds(vertices);
    let center2 = (min2 + max2) * 0.5;
    let scale = 1.0 / (max2.x - min2.x).max(0.001);
    for v in vertices.iter_mut() {
        v.pos = ((Vec3::from_array(v.pos) - center2) * scale).to_array();
    }
}

fn cpu_mesh_to_model(
    device: &wgpu::Device,
    mut vertices: Vec<Vertex>,
    indices: Vec<u32>,
    texture_index: Option<usize>,
    path: &Path,
    forced: Option<ModelOrientation>,
) -> FishModel {
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
    let (orientation, origin) = match forced.or_else(|| known_orientation(stem)) {
        Some(o) => (o, "tabella"),
        None => (
            auto_orientation(&vertices),
            "AUTOMATICO (stima: verificare il muso)",
        ),
    };
    orient_and_normalize(&mut vertices, orientation);

    println!(
        "  {}: {} vertici, {} indici | muso file {:?}, dorso file {:?} [{}]",
        path.display(),
        vertices.len(),
        indices.len(),
        orientation.nose.to_array(),
        orientation.up.to_array(),
        origin
    );

    let vertex_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("fish_vb"),
        contents: bytemuck::cast_slice(&vertices),
        usage: wgpu::BufferUsages::VERTEX,
    });
    let index_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("fish_ib"),
        contents: bytemuck::cast_slice(&indices),
        usage: wgpu::BufferUsages::INDEX,
    });
    FishModel {
        mesh: MeshGpu {
            vertex_buf,
            index_buf,
            index_count: indices.len() as u32,
        },
        texture_index,
    }
}

fn axis_unit(axis: usize) -> Vec3 {
    match axis {
        0 => Vec3::X,
        1 => Vec3::Y,
        _ => Vec3::Z,
    }
}

fn heading_dir(yaw: f32, pitch: f32) -> Vec3 {
    Vec3::new(
        yaw.cos() * pitch.cos(),
        pitch.sin(),
        yaw.sin() * pitch.cos(),
    )
}

fn orientation_from_forward(forward: Vec3) -> Mat3 {
    let x = if forward.length_squared() > 1e-8 {
        forward.normalize()
    } else {
        Vec3::X
    };
    let mut side = x.cross(Vec3::Y);
    if side.length_squared() < 1e-6 {
        side = x.cross(Vec3::Z);
    }
    let z = side.normalize();
    let y = z.cross(x);
    Mat3::from_cols(x, y, z)
}

use wgpu::util::DeviceExt;

fn make_fallback_fish_mesh() -> (Vec<Vertex>, Vec<u32>) {
    let mut verts: Vec<Vertex> = Vec::new();
    let mut idxs: Vec<u32> = Vec::new();
    let rings = 10usize;
    let segs = 14usize;
    for i in 0..=rings {
        let t = i as f32 / rings as f32;
        let x = (t - 0.5) * 1.0;
        let body = (1.0 - (2.0 * (t - 0.55)).powi(2)).max(0.0).sqrt();
        let tail = if t < 0.2 { (0.2 - t) * 0.6 } else { 0.0 };
        let ry = (0.18 * body + tail * 0.1).max(0.01);
        let rz = (0.10 * body + tail * 0.2).max(0.01);
        for j in 0..=segs {
            let a = (j as f32 / segs as f32) * PI * 2.0;
            let y = ry * a.sin();
            let z = rz * a.cos();
            let nx = (0.15 * (t - 0.5)).clamp(-0.6, 0.6);
            let ny = a.sin();
            let nz = a.cos();
            let n = Vec3::new(nx, ny, nz).normalize_or_zero();
            let color = if t > 0.75 {
                [1.0, 0.65, 0.2]
            } else {
                [1.0, 0.45, 0.15]
            };
            verts.push(Vertex {
                pos: [x, y, z],
                normal: n.to_array(),
                color,
                uv: [t, j as f32 / segs as f32],
            });
        }
    }
    let row = (segs + 1) as u32;
    for i in 0..(rings as u32) {
        for j in 0..(segs as u32) {
            let a = i * row + j;
            let b = a + row;
            idxs.extend_from_slice(&[a, b, a + 1, a + 1, b, b + 1]);
        }
    }
    let base = verts.len() as u32;
    let tail_x = -0.5;
    let tail_pts = [
        ([-0.35, 0.0, 0.0], [0.0, 0.0, 1.0]),
        ([-0.62, 0.18, 0.0], [0.0, 0.0, 1.0]),
        ([-0.62, -0.18, 0.0], [0.0, 0.0, 1.0]),
        ([-0.35, 0.0, 0.0], [0.0, 0.0, -1.0]),
        ([-0.62, -0.18, 0.0], [0.0, 0.0, -1.0]),
        ([-0.62, 0.18, 0.0], [0.0, 0.0, -1.0]),
    ];
    for (p, n) in tail_pts {
        verts.push(Vertex {
            pos: p,
            normal: n,
            color: [1.0, 0.55, 0.1],
            uv: [0.0, 0.5],
        });
    }
    for i in 0..6 {
        idxs.push(base + i);
    }
    let _ = tail_x;
    (verts, idxs)
}

fn make_bubble_mesh() -> (Vec<[f32; 2]>, Vec<u16>) {
    let mut v = vec![[0.0f32, 0.0]];
    let mut idx: Vec<u16> = Vec::new();
    let n = 16u16;
    for i in 0..=n {
        let a = (i as f32 / n as f32) * PI * 2.0;
        v.push([a.cos(), a.sin()]);
    }
    for i in 1..=n {
        idx.extend_from_slice(&[0, i, i + 1]);
    }
    (v, idx)
}

impl AppState {
    async fn new(window: Arc<Window>) -> Self {
        let size = window.inner_size().max(PhysicalSize::new(800, 600));
        let env_backends = wgpu::util::backend_bits_from_env();
        let force_software = env::var("LIBGL_ALWAYS_SOFTWARE")
            .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
            .unwrap_or(false);

        let backend_candidates = match env_backends {
            Some(b) => vec![b, wgpu::Backends::GL],
            None => vec![
                wgpu::Backends::PRIMARY | wgpu::Backends::GL,
                wgpu::Backends::GL,
            ],
        };

        let mut chosen: Option<(wgpu::Surface<'static>, wgpu::Adapter)> = None;
        for backends in backend_candidates {
            let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
                backends,
                ..Default::default()
            });
            let Ok(surface) = instance.create_surface(window.clone()) else {
                continue;
            };
            if let Some(adapter) = instance
                .request_adapter(&wgpu::RequestAdapterOptions {
                    power_preference: wgpu::PowerPreference::LowPower,
                    compatible_surface: Some(&surface),
                    force_fallback_adapter: force_software,
                })
                .await
                .or(instance
                    .request_adapter(&wgpu::RequestAdapterOptions {
                        power_preference: wgpu::PowerPreference::LowPower,
                        compatible_surface: Some(&surface),
                        force_fallback_adapter: !force_software,
                    })
                    .await)
            {
                chosen = Some((surface, adapter));
                break;
            }
        }

        let (surface, adapter) = match chosen {
            Some(pair) => pair,
            None => {
                if reexec_with_software() {
                    unreachable!();
                }
                panic!("Impossibile creare superficie o adapter grafico su questo PC");
            }
        };

        let (device, queue) = adapter
            .request_device(
                &wgpu::DeviceDescriptor {
                    label: Some("device"),
                    required_features: wgpu::Features::empty(),
                    required_limits: wgpu::Limits::downlevel_webgl2_defaults()
                        .using_resolution(adapter.limits()),
                },
                None,
            )
            .await
            .expect("device");

        let surface_caps = surface.get_capabilities(&adapter);
        let format = surface_caps
            .formats
            .iter()
            .copied()
            .find(|f| f.is_srgb())
            .unwrap_or(surface_caps.formats[0]);
        let present_mode = if surface_caps
            .present_modes
            .contains(&wgpu::PresentMode::Fifo)
        {
            wgpu::PresentMode::Fifo
        } else {
            surface_caps.present_modes[0]
        };
        let alpha_mode = if surface_caps
            .alpha_modes
            .contains(&wgpu::CompositeAlphaMode::Opaque)
        {
            wgpu::CompositeAlphaMode::Opaque
        } else {
            surface_caps.alpha_modes[0]
        };
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            width: size.width,
            height: size.height,
            present_mode,
            alpha_mode,
            view_formats: vec![],
            desired_maximum_frame_latency: 1,
        };
        surface.configure(&device, &config);

        let globals_bind_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("globals_layout"),
                entries: &[wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX | wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                }],
            });
        let globals_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("globals"),
            size: std::mem::size_of::<Globals>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let globals_bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("globals_bind"),
            layout: &globals_bind_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: globals_buf.as_entire_binding(),
            }],
        });

        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::Repeat,
            address_mode_w: wgpu::AddressMode::Repeat,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::FilterMode::Nearest,
            ..Default::default()
        });
        let texture_bind_layout = make_texture_bind_group_layout(&device);
        let white = make_white_texture(&device, &queue);
        let white_bind_group = make_texture_bind_group(
            &device,
            &texture_bind_layout,
            &white.view,
            &sampler,
            "white_bg",
        );

        let (fish_models, textures) = load_glb_models(&device, &queue);
        let aq_cfg = load_aquarium_config();

        let mut polpo_mesh = None;
        let mut _polpo_tex = None;
        let mut polpo_tex_bind = None;
        let mut polpo_walker = None;

        if aq_cfg.polpo {
            match polpo::load_polpo_glb() {
                Ok(data) => {
                    let verts: Vec<Vertex> = data
                        .vertices
                        .iter()
                        .map(|v| Vertex {
                            pos: v.position,
                            normal: v.normal,
                            color: [
                                data.base_color_rgba[0],
                                data.base_color_rgba[1],
                                data.base_color_rgba[2],
                            ],
                            uv: v.uv,
                        })
                        .collect();

                    let vertex_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                        label: Some("polpo_vb"),
                        contents: bytemuck::cast_slice(&verts),
                        usage: wgpu::BufferUsages::VERTEX,
                    });
                    let index_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                        label: Some("polpo_ib"),
                        contents: bytemuck::cast_slice(&data.indices),
                        usage: wgpu::BufferUsages::INDEX,
                    });
                    polpo_mesh = Some(MeshGpu {
                        vertex_buf,
                        index_buf,
                        index_count: data.indices.len() as u32,
                    });

                    if let Some(tex_bytes) = data.embedded_texture_bytes.as_deref() {
                        if let Ok(img) = image::load_from_memory(tex_bytes) {
                            let rgba = img.to_rgba8();
                            let tex = texture_from_image(&device, &queue, &rgba, "polpo_tex");
                            polpo_tex_bind = Some(make_texture_bind_group(
                                &device,
                                &texture_bind_layout,
                                &tex.view,
                                &sampler,
                                "polpo_bg",
                            ));
                            _polpo_tex = Some(tex);
                        }
                    }

                    polpo_walker = Some(polpo::PolpoWalker::new(
                        POLPO_FLOOR_Y,
                        POLPO_SCALE,
                        data.radius,
                    ));
                }
                Err(e) => {
                    eprintln!("Polpo non caricato: {e}");
                }
            }
        }

        let polpo_instance_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("polpo_instance"),
            size: std::mem::size_of::<FishInstanceRaw>() as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let bg_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });

        // Risoluzione dello sfondo: priorità ad argomento riga di comando, poi a file di config
        let chosen_bg_id = parse_bg_arg().or_else(config_bg_id);
        let (bg_texture, bg_bind_group, bg_aspect) = load_background(
            chosen_bg_id.as_deref(),
            &device,
            &queue,
            &texture_bind_layout,
            &bg_sampler,
        );

        let fish_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("fish_shader"),
            source: wgpu::ShaderSource::Wgsl(shader_source(SHADER_FISH).into()),
        });
        let bubble_shader_mod = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("bubble_shader"),
            source: wgpu::ShaderSource::Wgsl(shader_source(SHADER_BUBBLE).into()),
        });

        let fish_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("fish_pl"),
            bind_group_layouts: &[&globals_bind_layout, &texture_bind_layout],
            push_constant_ranges: &[],
        });
        let fish_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("fish_pipeline"),
            layout: Some(&fish_pipeline_layout),
            vertex: wgpu::VertexState {
                module: &fish_shader,
                entry_point: "vs_main",
                buffers: &[Vertex::desc(), FishInstanceRaw::desc()],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &fish_shader,
                entry_point: "fs_main",
                targets: &[Some(wgpu::ColorTargetState {
                    format: config.format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                cull_mode: None,
                ..Default::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: wgpu::TextureFormat::Depth32Float,
                depth_write_enabled: true,
                depth_compare: wgpu::CompareFunction::Less,
                stencil: wgpu::StencilState::default(),
                bias: wgpu::DepthBiasState::default(),
            }),
            multisample: wgpu::MultisampleState::default(),
            multiview: None,
        });

        let bubble_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("bubble_pl"),
                bind_group_layouts: &[&globals_bind_layout],
                push_constant_ranges: &[],
            });
        let bubble_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("bubble_pipeline"),
            layout: Some(&bubble_pipeline_layout),
            vertex: wgpu::VertexState {
                module: &bubble_shader_mod,
                entry_point: "vs_main",
                buffers: &[
                    wgpu::VertexBufferLayout {
                        array_stride: 8,
                        step_mode: wgpu::VertexStepMode::Vertex,
                        attributes: &[wgpu::VertexAttribute {
                            offset: 0,
                            shader_location: 0,
                            format: wgpu::VertexFormat::Float32x2,
                        }],
                    },
                    BubbleInstanceRaw::desc(),
                ],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &bubble_shader_mod,
                entry_point: "fs_main",
                targets: &[Some(wgpu::ColorTargetState {
                    format: config.format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                ..Default::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: wgpu::TextureFormat::Depth32Float,
                depth_write_enabled: false,
                depth_compare: wgpu::CompareFunction::Less,
                stencil: wgpu::StencilState::default(),
                bias: wgpu::DepthBiasState::default(),
            }),
            multisample: wgpu::MultisampleState::default(),
            multiview: None,
        });

        let bg_shader_mod = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("background_shader"),
            source: wgpu::ShaderSource::Wgsl(shader_source(SHADER_BACKGROUND).into()),
        });
        let bg_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("background_pl"),
            bind_group_layouts: &[&globals_bind_layout, &texture_bind_layout],
            push_constant_ranges: &[],
        });
        let bg_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("background_pipeline"),
            layout: Some(&bg_pipeline_layout),
            vertex: wgpu::VertexState {
                module: &bg_shader_mod,
                entry_point: "vs_main",
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &bg_shader_mod,
                entry_point: "fs_main",
                targets: &[Some(wgpu::ColorTargetState {
                    format: config.format,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: Some(wgpu::DepthStencilState {
                format: wgpu::TextureFormat::Depth32Float,
                depth_write_enabled: false,
                depth_compare: wgpu::CompareFunction::Always,
                stencil: wgpu::StencilState::default(),
                bias: wgpu::DepthBiasState::default(),
            }),
            multisample: wgpu::MultisampleState::default(),
            multiview: None,
        });

        let (bubble_v, bubble_i) = make_bubble_mesh();
        let bubble_mesh_vb = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("bubble_vb"),
            contents: bytemuck::cast_slice(&bubble_v),
            usage: wgpu::BufferUsages::VERTEX,
        });
        let bubble_mesh_ib = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("bubble_ib"),
            contents: bytemuck::cast_slice(&bubble_i),
            usage: wgpu::BufferUsages::INDEX,
        });
        let bubble_index_count = bubble_i.len() as u32;

        let fish_instance_capacity = MAX_TOTAL_FISH.max(8);
        let fish_instance_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("fish_instances"),
            size: (fish_instance_capacity * std::mem::size_of::<FishInstanceRaw>()) as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bubble_instance_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("bubble_instances"),
            size: (MAX_BUBBLES.max(1) * std::mem::size_of::<BubbleInstanceRaw>()) as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let depth_view = create_depth_view(&device, &config);

        let mut texture_binds: Vec<wgpu::BindGroup> = Vec::new();
        for (i, t) in textures.iter().enumerate() {
            texture_binds.push(make_texture_bind_group(
                &device,
                &texture_bind_layout,
                &t.view,
                &sampler,
                &format!("tex_bg_{i}"),
            ));
        }

        let bubble_speed_mult = aq_cfg.bubble_speed_mult;

        let mut state = Self {
            surface,
            device,
            queue,
            config,
            size,
            window,
            fish_pipeline,
            bubble_pipeline,
            globals_buf,
            globals_bind,
            _texture_bind_layout: texture_bind_layout,
            white_bind_group,
            bg_pipeline,
            bg_bind_group,
            _bg_texture: bg_texture,
            bg_aspect,
            fish_models,
            _textures: textures,
            texture_binds,
            fish: Vec::new(),
            fish_instance_buf,
            fish_instance_capacity,
            polpo_mesh,
            polpo_tex_bind,
            _polpo_tex,
            polpo_walker,
            polpo_model_mat: Mat4::IDENTITY,
            polpo_instance_buf,
            bubble_mesh_vb,
            bubble_mesh_ib,
            bubble_index_count,
            bubbles: Vec::new(),
            bubble_speed_mult,
            bubble_instance_buf,
            depth_view,
            start_time: Instant::now(),
            last_frame: Instant::now(),
            mouse_anchor: None,
        };

        state.spawn_fish();
        state.spawn_bubbles();
        state
    }
}

impl AppState {
    fn aspect(&self) -> f32 {
        self.config.width as f32 / self.config.height.max(1) as f32
    }

    fn input_armed(&self) -> bool {
        self.start_time.elapsed() >= INPUT_GRACE
    }

    fn spawn_fish(&mut self) {
        let mut rng = rand::thread_rng();
        let aspect = self.aspect();
        self.fish.clear();

        let aq_cfg = load_aquarium_config();
        let mut model_list: Vec<usize> = Vec::new();

        if aq_cfg.has_file {
            let mut remaining = MAX_TOTAL_FISH;
            for (mi, glb) in EMBEDDED_GLBS.iter().enumerate() {
                if remaining == 0 {
                    break;
                }
                let count = aq_cfg
                    .counts
                    .get(glb.name)
                    .copied()
                    .unwrap_or(0)
                    .min(MAX_PER_FISH)
                    .min(remaining);
                remaining -= count;
                for _ in 0..count {
                    model_list.push(mi);
                }
            }
        } else {
            let n = FISH_COUNT.clamp(5, MAX_TOTAL_FISH);
            for i in 0..n {
                model_list.push(if self.fish_models.is_empty() {
                    0
                } else {
                    i % self.fish_models.len()
                });
            }
        }

        for (i, &model_index) in model_list.iter().enumerate() {
            let z = rng.gen_range(TANK_Z_MIN + 0.3..TANK_Z_MAX - 0.2);
            let hx = (tank_half_x(z, aspect) - 0.6).max(0.5);
            let x = rng.gen_range(-hx..hx);
            let y = rng.gen_range(TANK_Y_MIN + 0.2..TANK_Y_MAX - 0.2);
            let yaw = (if rng.gen_bool(0.5) { 0.0 } else { PI }) + rng.gen_range(-0.35..0.35);
            let pitch = rng.gen_range(-0.12..0.12);
            let base_speed = rng.gen_range(0.35..0.65);
            let scale = rng.gen_range(0.34..0.52) * (1.0 + (z + 0.3) * 0.05);
            let tint = match i % 4 {
                0 => [1.0, 1.0, 1.0],
                1 => [1.02, 0.95, 0.90],
                2 => [0.95, 1.02, 1.0],
                _ => [1.0, 0.98, 0.92],
            };
            self.fish.push(Fish {
                model_index,
                pos: Vec3::new(x, y, z),
                velocity: heading_dir(yaw, pitch) * base_speed,
                yaw,
                pitch,
                speed: base_speed,
                base_speed,
                target_yaw: yaw,
                target_pitch: pitch,
                wander_timer: rng.gen_range(1.0..3.5),
                turn_speed: rng.gen_range(0.55..0.95),
                pitch_turn_speed: rng.gen_range(0.35..0.65),
                scale,
                phase: rng.gen_range(0.0..PI * 2.0),
                swim_freq: rng.gen_range(2.8..4.2),
                tail_amp: rng.gen_range(0.10..0.16),
                tint,
            });
        }
    }

    fn spawn_bubbles(&mut self) {
        let mut rng = rand::thread_rng();
        let aq_cfg = load_aquarium_config();
        self.bubble_speed_mult = aq_cfg.bubble_speed_mult;
        self.bubbles.clear();
        for _ in 0..aq_cfg.bubbles_count {
            let x = rng.gen_range(-2.6..2.6);
            let z = rng.gen_range(-1.8..1.0);
            let y = rng.gen_range(BUBBLE_Y_MIN..BUBBLE_Y_MAX);
            self.bubbles.push(Bubble {
                pos: Vec3::new(x, y, z),
                radius: rng.gen_range(0.012..0.038),
                speed: rng.gen_range(0.12..0.28),
                wobble_phase: rng.gen_range(0.0..PI * 2.0),
                wobble_amp: rng.gen_range(0.01..0.04),
                wobble_speed: rng.gen_range(1.2..2.6),
                base_x: x,
                base_z: z,
                alpha: rng.gen_range(0.25..0.55),
            });
        }
    }

    fn resize(&mut self, new_size: PhysicalSize<u32>) {
        if new_size.width == 0 || new_size.height == 0 {
            return;
        }
        self.size = new_size;
        self.config.width = new_size.width;
        self.config.height = new_size.height;
        self.surface.configure(&self.device, &self.config);
        self.depth_view = create_depth_view(&self.device, &self.config);
    }

    fn update(&mut self, dt: f32) {
        let mut rng = rand::thread_rng();
        let aspect = self.aspect();
        let margin = 0.55;
        let margin_y = 0.35;

        for fish in &mut self.fish {
            fish.wander_timer -= dt;
            if fish.wander_timer <= 0.0 {
                let turn_big = rng.gen::<f32>() < 0.18;
                let yaw_delta = if turn_big {
                    rng.gen_range(-1.2..1.2)
                } else {
                    rng.gen_range(-0.6..0.6)
                };
                fish.target_yaw = wrap_angle(fish.target_yaw + yaw_delta);
                fish.target_pitch =
                    clamp(fish.target_pitch + rng.gen_range(-0.25..0.25), -0.35, 0.35);
                fish.wander_timer = rng.gen_range(1.6..4.2);
            }

            let hx = tank_half_x(fish.pos.z, aspect);
            let mut desired_yaw = fish.target_yaw;
            let mut desired_pitch = fish.target_pitch;
            let mut wall = 0.0f32;

            if fish.pos.x < -hx + margin {
                let t = clamp((-hx + margin - fish.pos.x) / margin, 0.0, 1.0);
                wall = wall.max(t);
                desired_yaw = lerp_angle(desired_yaw, 0.0, t * 0.9);
                desired_pitch *= 1.0 - t * 0.5;
            } else if fish.pos.x > hx - margin {
                let t = clamp((fish.pos.x - (hx - margin)) / margin, 0.0, 1.0);
                wall = wall.max(t);
                desired_yaw = lerp_angle(desired_yaw, PI, t * 0.9);
                desired_pitch *= 1.0 - t * 0.5;
            }

            if fish.pos.z < TANK_Z_MIN + margin {
                let t = clamp((TANK_Z_MIN + margin - fish.pos.z) / margin, 0.0, 1.0);
                wall = wall.max(t);
                desired_yaw = steer_yaw_away_from_z(desired_yaw, -1.0, t);
            } else if fish.pos.z > TANK_Z_MAX - margin {
                let t = clamp((fish.pos.z - (TANK_Z_MAX - margin)) / margin, 0.0, 1.0);
                wall = wall.max(t);
                desired_yaw = steer_yaw_away_from_z(desired_yaw, 1.0, t);
            }

            if fish.pos.y < TANK_Y_MIN + margin_y {
                let t = clamp((TANK_Y_MIN + margin_y - fish.pos.y) / margin_y, 0.0, 1.0);
                desired_pitch = lerp(desired_pitch, 0.35, t);
            } else if fish.pos.y > TANK_Y_MAX - margin_y {
                let t = clamp((fish.pos.y - (TANK_Y_MAX - margin_y)) / margin_y, 0.0, 1.0);
                desired_pitch = lerp(desired_pitch, -0.35, t);
            }

            if wall > 0.15 {
                fish.target_yaw = desired_yaw;
                fish.wander_timer = fish.wander_timer.max(1.0);
            }

            let yaw_diff = wrap_angle(desired_yaw - fish.yaw);
            let max_yaw_step = fish.turn_speed * (1.0 + 1.5 * wall) * dt;
            fish.yaw = wrap_angle(fish.yaw + clamp(yaw_diff, -max_yaw_step, max_yaw_step));

            let pitch_diff = clamp(desired_pitch, -0.4, 0.4) - fish.pitch;
            let max_pitch_step = fish.pitch_turn_speed * dt;
            fish.pitch += clamp(pitch_diff, -max_pitch_step, max_pitch_step);
            fish.pitch = clamp(fish.pitch, -0.4, 0.4);

            let turn_factor = yaw_diff.abs().min(1.0);
            let target_speed = fish.base_speed * (1.0 - 0.25 * turn_factor);
            fish.speed = lerp(fish.speed, target_speed, 1.0 - (-2.0 * dt).exp());

            fish.velocity = heading_dir(fish.yaw, fish.pitch) * fish.speed;
            fish.pos += fish.velocity * dt;

            fish.phase += dt * (fish.swim_freq + fish.speed * 2.5);

            fish.pos.x = clamp(fish.pos.x, -hx - 0.1, hx + 0.1);
            fish.pos.y = clamp(fish.pos.y, TANK_Y_MIN - 0.1, TANK_Y_MAX + 0.1);
            fish.pos.z = clamp(fish.pos.z, TANK_Z_MIN - 0.1, TANK_Z_MAX + 0.1);
        }

        if let Some(walker) = &mut self.polpo_walker {
            // Larghezza visibile alla profondita' piu' vicina della zona di cammino.
            let half_x = tank_half_x(polpo::WALK_Z_MAX, aspect);
            self.polpo_model_mat = walker.update_and_model_matrix(dt, half_x);
        }

        for b in &mut self.bubbles {
            b.wobble_phase += b.wobble_speed * self.bubble_speed_mult * dt;
            b.pos.y += b.speed * self.bubble_speed_mult * dt;
            b.pos.x = b.base_x + b.wobble_phase.sin() * b.wobble_amp;
            b.pos.z = b.base_z + (b.wobble_phase * 0.8).cos() * b.wobble_amp * 0.5;
            if b.pos.y > BUBBLE_Y_MAX {
                b.pos.y = rng.gen_range(BUBBLE_Y_MIN - 0.3..BUBBLE_Y_MIN);
                b.base_x = rng.gen_range(-2.6..2.6);
                b.base_z = rng.gen_range(-1.8..1.0);
                b.pos.x = b.base_x;
                b.pos.z = b.base_z;
                b.radius = rng.gen_range(0.012..0.038);
                b.speed = rng.gen_range(0.12..0.28);
                b.alpha = rng.gen_range(0.25..0.55);
            }
        }
    }

    fn fish_instance(fish: &Fish) -> FishInstanceRaw {
        let orient = orientation_from_forward(fish.velocity);
        let model = Mat4::from_translation(fish.pos)
            * Mat4::from_mat3(orient)
            * Mat4::from_scale(Vec3::splat(fish.scale));
        let cols = model.to_cols_array_2d();
        FishInstanceRaw {
            model_col0: cols[0],
            model_col1: cols[1],
            model_col2: cols[2],
            model_col3: cols[3],
            swim: [fish.tail_amp, fish.phase, 1.0, 0.35],
            color_tint: fish.tint,
            _pad: 0.0,
        }
    }

    fn render(&mut self) -> Result<(), wgpu::SurfaceError> {
        let current_size = self.window.inner_size();
        if current_size.width > 0
            && current_size.height > 0
            && (current_size.width != self.config.width || current_size.height != self.config.height)
        {
            self.resize(current_size);
        }

        let frame = self.surface.get_current_texture()?;
        let view = frame
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("encoder"),
            });

        let aspect = self.aspect();
        let proj = Mat4::perspective_rh(FOV_Y_DEG.to_radians(), aspect, 0.05, 20.0);
        let view_m = Mat4::look_at_rh(CAM_POS, CAM_TARGET, Vec3::Y);
        let vp = proj * view_m;
        let time = self.start_time.elapsed().as_secs_f32();
        let globals = Globals {
            view_proj: vp.to_cols_array_2d(),
            camera_pos: CAM_POS.to_array(),
            time,
            fog_color: [0.03, 0.17, 0.30],
            fog_start: 3.5,
            fog_end: 10.0,
            ambient: 0.50,
            bg_aspect: self.bg_aspect,
            screen_aspect: aspect,
        };
        self.queue
            .write_buffer(&self.globals_buf, 0, bytemuck::bytes_of(&globals));

        let model_count = self.fish_models.len().max(1);
        let mut instances: Vec<FishInstanceRaw> = Vec::with_capacity(self.fish.len());
        let mut ranges: Vec<std::ops::Range<u32>> = Vec::with_capacity(model_count);
        for mi in 0..model_count {
            let start = instances.len() as u32;
            for fish in self
                .fish
                .iter()
                .filter(|f| f.model_index.min(model_count - 1) == mi)
            {
                instances.push(Self::fish_instance(fish));
            }
            ranges.push(start..instances.len() as u32);
        }

        if instances.len() > self.fish_instance_capacity {
            self.fish_instance_capacity = instances.len().next_power_of_two().max(8);
            self.fish_instance_buf = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("fish_instances"),
                size: (self.fish_instance_capacity * std::mem::size_of::<FishInstanceRaw>()) as u64,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
        }
        if !instances.is_empty() {
            self.queue
                .write_buffer(&self.fish_instance_buf, 0, bytemuck::cast_slice(&instances));
        }

        if self.polpo_mesh.is_some() {
            let cols = self.polpo_model_mat.to_cols_array_2d();
            let polpo_inst = FishInstanceRaw {
                model_col0: cols[0],
                model_col1: cols[1],
                model_col2: cols[2],
                model_col3: cols[3],
                swim: [0.0, 0.0, 0.0, 0.0],
                color_tint: [1.0, 1.0, 1.0],
                _pad: 0.0,
            };
            self.queue.write_buffer(
                &self.polpo_instance_buf,
                0,
                bytemuck::bytes_of(&polpo_inst),
            );
        }

        let mut bubble_instances: Vec<BubbleInstanceRaw> = Vec::with_capacity(self.bubbles.len());
        for b in &self.bubbles {
            bubble_instances.push(BubbleInstanceRaw {
                pos_scale: [b.pos.x, b.pos.y, b.pos.z, b.radius],
                alpha: b.alpha,
                _pad: [0.0; 3],
            });
        }
        if !bubble_instances.is_empty() {
            self.queue.write_buffer(
                &self.bubble_instance_buf,
                0,
                bytemuck::cast_slice(&bubble_instances),
            );
        }

        {
            let mut rp = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color {
                            r: 0.01,
                            g: 0.07,
                            b: 0.14,
                            a: 1.0,
                        }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &self.depth_view,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.0),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
            });

            rp.set_pipeline(&self.bg_pipeline);
            rp.set_bind_group(0, &self.globals_bind, &[]);
            rp.set_bind_group(
                1,
                self.bg_bind_group
                    .as_ref()
                    .unwrap_or(&self.white_bind_group),
                &[],
            );
            rp.draw(0..3, 0..1);

            rp.set_pipeline(&self.fish_pipeline);
            rp.set_bind_group(0, &self.globals_bind, &[]);
            let inst_size = std::mem::size_of::<FishInstanceRaw>() as u64;
            for (mi, range) in ranges.iter().enumerate() {
                if range.is_empty() || mi >= self.fish_models.len() {
                    continue;
                }
                let model = &self.fish_models[mi];
                let bind = match model.texture_index {
                    Some(ti) if ti < self.texture_binds.len() => &self.texture_binds[ti],
                    _ => &self.white_bind_group,
                };
                rp.set_bind_group(1, bind, &[]);
                rp.set_vertex_buffer(
                    1,
                    self.fish_instance_buf
                        .slice(range.start as u64 * inst_size..range.end as u64 * inst_size),
                );
                rp.set_vertex_buffer(0, model.mesh.vertex_buf.slice(..));
                rp.set_index_buffer(model.mesh.index_buf.slice(..), wgpu::IndexFormat::Uint32);
                rp.draw_indexed(0..model.mesh.index_count, 0, 0..(range.end - range.start));
            }

            if let Some(mesh) = &self.polpo_mesh {
                let bind = self.polpo_tex_bind.as_ref().unwrap_or(&self.white_bind_group);
                rp.set_pipeline(&self.fish_pipeline);
                rp.set_bind_group(0, &self.globals_bind, &[]);
                rp.set_bind_group(1, bind, &[]);
                rp.set_vertex_buffer(0, mesh.vertex_buf.slice(..));
                rp.set_vertex_buffer(1, self.polpo_instance_buf.slice(..));
                rp.set_index_buffer(mesh.index_buf.slice(..), wgpu::IndexFormat::Uint32);
                rp.draw_indexed(0..mesh.index_count, 0, 0..1);
            }

            if !bubble_instances.is_empty() {
                rp.set_pipeline(&self.bubble_pipeline);
                rp.set_bind_group(0, &self.globals_bind, &[]);
                rp.set_vertex_buffer(0, self.bubble_mesh_vb.slice(..));
                rp.set_vertex_buffer(1, self.bubble_instance_buf.slice(..));
                rp.set_index_buffer(self.bubble_mesh_ib.slice(..), wgpu::IndexFormat::Uint16);
                rp.draw_indexed(
                    0..self.bubble_index_count,
                    0,
                    0..bubble_instances.len() as u32,
                );
            }
        }

        self.queue.submit(Some(encoder.finish()));
        frame.present();
        Ok(())
    }
}

fn tank_half_x(z: f32, aspect: f32) -> f32 {
    let dist = (CAM_POS.z - z).max(1.0);
    let half_w = dist * (FOV_Y_DEG.to_radians() * 0.5).tan() * aspect;
    (half_w * 0.80).clamp(1.4, 6.0)
}

fn lerp_angle(a: f32, b: f32, t: f32) -> f32 {
    let d = wrap_angle(b - a);
    wrap_angle(a + d * clamp(t, 0.0, 1.0))
}

fn steer_yaw_away_from_z(yaw: f32, z_dir: f32, t: f32) -> f32 {
    let goal = if z_dir < 0.0 {
        std::f32::consts::FRAC_PI_2
    } else {
        -std::f32::consts::FRAC_PI_2
    };
    lerp_angle(yaw, goal, t * 0.9)
}

fn reexec_with_software() -> bool {
    if env::var_os("MARINE_AQUARIUM_SW_TRIED").is_some() {
        return false;
    }
    let already_sw = env::var_os("LIBGL_ALWAYS_SOFTWARE")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false);
    if already_sw {
        return false;
    }

    if let Ok(exe) = env::current_exe() {
        if let Ok(st) = std::process::Command::new(exe)
            .env("LIBGL_ALWAYS_SOFTWARE", "1")
            .env("MARINE_AQUARIUM_SW_TRIED", "1")
            .status()
        {
            std::process::exit(st.code().unwrap_or(0));
        }
    }
    false
}

fn maybe_reexec_software_for_nouveau() {
    let is_nouveau = std::fs::read_to_string("/proc/modules")
        .map(|s| s.lines().any(|line| line.starts_with("nouveau ")))
        .unwrap_or(false);

    if is_nouveau {
        let _ = reexec_with_software();
    }
}

fn main() {
    maybe_reexec_software_for_nouveau();
    let event_loop = EventLoop::new().expect("event loop");
    event_loop.set_control_flow(ControlFlow::Wait);

    let window = Arc::new(
        WindowBuilder::new()
            .with_title("Marine Aquarium 3D")
            .with_decorations(false)
            .with_resizable(true)
            .build(&event_loop)
            .expect("window"),
    );
    if let Some(monitor) = window.current_monitor().or_else(|| window.primary_monitor()) {
        window.set_fullscreen(Some(Fullscreen::Borderless(Some(monitor))));
    } else {
        window.set_fullscreen(Some(Fullscreen::Borderless(None)));
    }
    window.set_cursor_visible(false);

    let mut state = pollster::block_on(AppState::new(window.clone()));
    let frame_time = Duration::from_secs_f32(FRAME_DT);
    let mut next_frame = Instant::now();

    let _ = event_loop.run(move |event, elwt| match event {
        Event::WindowEvent { event, .. } => match event {
            WindowEvent::CloseRequested => elwt.exit(),
            WindowEvent::Resized(size) => state.resize(size),
            WindowEvent::ScaleFactorChanged { .. } => {
                let s = state.window.inner_size();
                state.resize(s);
            }
            WindowEvent::KeyboardInput { event, .. } => {
                if event.state == ElementState::Pressed && !event.repeat && state.input_armed() {
                    elwt.exit();
                }
            }
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                ..
            }
            | WindowEvent::MouseWheel { .. }
            | WindowEvent::Touch(_) => {
                if state.input_armed() {
                    elwt.exit();
                }
            }
            WindowEvent::CursorMoved { position, .. } => {
                let p = (position.x, position.y);
                if !state.input_armed() {
                    state.mouse_anchor = Some(p);
                } else if let Some((ax, ay)) = state.mouse_anchor {
                    if (p.0 - ax).hypot(p.1 - ay) > MOUSE_EXIT_THRESHOLD_PX {
                        elwt.exit();
                    }
                } else {
                    state.mouse_anchor = Some(p);
                }
            }
            WindowEvent::RedrawRequested => {
                let now = Instant::now();
                let dt = (now - state.last_frame).as_secs_f32().clamp(0.0, 0.1);
                state.last_frame = now;
                state.update(dt);
                match state.render() {
                    Ok(()) => {}
                    Err(wgpu::SurfaceError::Lost) | Err(wgpu::SurfaceError::Outdated) => {
                        let s = state.size;
                        state.resize(s);
                    }
                    Err(wgpu::SurfaceError::OutOfMemory) => elwt.exit(),
                    Err(wgpu::SurfaceError::Timeout) => {}
                }
            }
            _ => {}
        },
        Event::AboutToWait => {
            let now = Instant::now();
            if now >= next_frame {
                state.window.request_redraw();
                next_frame += frame_time;
                if next_frame <= now {
                    next_frame = now + frame_time;
                }
            }
            elwt.set_control_flow(ControlFlow::WaitUntil(next_frame));
        }
        _ => {}
    });
}
