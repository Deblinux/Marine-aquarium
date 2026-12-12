// Pesce: nello spazio locale il MUSO e' su +X, l'alto su +Y, il fianco su +Z.
// La mesh e' orientata cosi' (e normalizzata a lunghezza 1, x in -0.5..0.5) lato CPU in main.rs.
@group(1) @binding(0) var tex: texture_2d<f32>;
@group(1) @binding(1) var samp: sampler;

struct VsIn {
    @location(0) pos: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) color: vec3<f32>,
    @location(3) uv: vec2<f32>,
    @location(4) m0: vec4<f32>,
    @location(5) m1: vec4<f32>,
    @location(6) m2: vec4<f32>,
    @location(7) m3: vec4<f32>,
    @location(8) swim: vec4<f32>, // x: ampiezza coda, y: fase, z: -, w: compressione laterale
    @location(9) tint: vec3<f32>,
};

struct VsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) world_pos: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) color: vec3<f32>,
    @location(3) uv: vec2<f32>,
};

// Numero d'onda dell'ondulazione lungo il corpo (in unita' di lunghezza corpo).
const WAVE_K: f32 = 6.5;

@vertex
fn vs_main(in: VsIn) -> VsOut {
    let model = mat4x4<f32>(in.m0, in.m1, in.m2, in.m3);
    let amp = in.swim.x;
    let phase = in.swim.y;
    let side_amp = in.swim.w;

    // Coordinata longitudinale testa->coda: u = 0 al muso (+X locale), u = 1 sulla pinna caudale (-X locale).
    let u = clamp(0.5 - in.pos.x, 0.0, 1.0);
    // Inviluppo dell'ampiezza: 0 al muso, cresce con u^2, massimo (1) alla coda.
    let env = u * u;
    // Onda viaggiante dal muso verso la coda (la fase aumenta nel tempo).
    let theta = phase - WAVE_K * u;

    let sway = amp * env * sin(theta);                                     // spostamento laterale (asse Z)
    let heave = amp * 0.18 * env * sin(phase * 0.7 - WAVE_K * 0.6 * u);    // leggero moto verticale
    let squeeze = 1.0 - abs(cos(theta)) * env * side_amp * 0.15;           // compressione laterale

    var p = in.pos;
    p.z = p.z * squeeze + sway;
    p.y = p.y + heave;

    // Derivata analitica dello spostamento laterale rispetto a x (du/dx = -1): serve a ruotare le normali.
    let dzdx = amp * (WAVE_K * u * u * cos(theta) - 2.0 * u * sin(theta));
    let a = atan(dzdx);
    let c = cos(a);
    let s = sin(a);
    var n = in.normal;
    n = normalize(vec3<f32>(n.x * c - n.z * s, n.y, n.x * s + n.z * c));

    let world = model * vec4<f32>(p, 1.0);
    let world_n = normalize((model * vec4<f32>(n, 0.0)).xyz);

    var out: VsOut;
    out.clip = G.view_proj * world;
    out.world_pos = world.xyz;
    out.normal = world_n;
    out.color = in.color * in.tint;
    out.uv = in.uv;
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let texc = textureSample(tex, samp, in.uv);
    let base = in.color * texc.rgb;

    let n = normalize(in.normal);
    let light_dir = normalize(vec3<f32>(0.35, 1.0, 0.25));
    let view_dir = normalize(G.camera_pos - in.world_pos);
    let ndl = max(dot(n, light_dir), 0.0);
    let halfv = normalize(light_dir + view_dir);
    let spec = pow(max(dot(n, halfv), 0.0), 28.0) * 0.18;

    // Leggera modulazione "caustica" + luce che arriva dall'alto (piu' chiaro in alto, piu' scuro in basso).
    let ca = 0.97 + 0.03 * sin(in.world_pos.x * 3.0 + G.time * 1.2) * cos(in.world_pos.z * 2.5 + G.time * 0.8);
    let from_above = mix(0.90, 1.05, smoothstep(-0.8, 1.6, in.world_pos.y));

    let lit = base * (G.ambient + ndl * 0.85) * ca * from_above + vec3<f32>(spec);

    let dist = length(G.camera_pos - in.world_pos);
    let fog = clamp((dist - G.fog_start) / max(G.fog_end - G.fog_start, 0.001), 0.0, 1.0);
    let color = mix(lit, G.fog_color, fog);
    return vec4<f32>(color, texc.a);
}
