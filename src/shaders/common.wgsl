// Struttura uniform condivisa da tutte le pipeline (deve combaciare con `Globals` in main.rs).
struct Globals {
    view_proj: mat4x4<f32>,
    camera_pos: vec3<f32>,
    time: f32,
    fog_color: vec3<f32>,
    fog_start: f32,
    fog_end: f32,
    ambient: f32,
    bg_aspect: f32,     // proporzioni (w/h) di sfondo.jpg; 0.0 = file assente -> gradiente procedurale
    screen_aspect: f32, // proporzioni (w/h) della finestra
};
@group(0) @binding(0) var<uniform> G: Globals;
