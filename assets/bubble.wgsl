// Bollicine: billboard cilindrico (resta verticale), disco con bordo e riflesso.
struct VsIn {
    @location(0) local: vec2<f32>,
    @location(1) pos_scale: vec4<f32>, // xyz, raggio
    @location(2) alpha: f32,
};
struct VsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) local: vec2<f32>,
    @location(1) alpha: f32,
    @location(2) world_pos: vec3<f32>,
};

@vertex
fn vs_main(in: VsIn) -> VsOut {
    let center = in.pos_scale.xyz;
    let r = in.pos_scale.w;
    let to_cam = normalize(G.camera_pos - center);
    let right = normalize(cross(vec3<f32>(0.0, 1.0, 0.0), to_cam));
    let up = vec3<f32>(0.0, 1.0, 0.0);
    let world = center + right * in.local.x * r + up * in.local.y * r;
    var out: VsOut;
    out.clip = G.view_proj * vec4<f32>(world, 1.0);
    out.local = in.local;
    out.alpha = in.alpha;
    out.world_pos = world;
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let d = length(in.local);
    if (d > 1.0) { discard; }
    let rim = smoothstep(0.72, 0.98, d) * (1.0 - smoothstep(0.98, 1.02, d));
    let inner = (1.0 - d) * 0.08;
    let highlight = smoothstep(0.35, 0.0, length(in.local - vec2<f32>(-0.28, 0.32))) * 0.55;
    let a = clamp((rim * 0.65 + inner + highlight) * in.alpha, 0.0, 1.0);
    let col = vec3<f32>(0.78, 0.92, 1.0) + highlight * vec3<f32>(0.2, 0.2, 0.2);
    let dist = length(G.camera_pos - in.world_pos);
    let fog = clamp((dist - G.fog_start) / max(G.fog_end - G.fog_start, 0.001), 0.0, 1.0);
    let fogged = mix(col, G.fog_color, fog * 0.5);
    return vec4<f32>(fogged, a);
}
