// Sfondo fisso a schermo intero: un solo triangolo, nessun vertex buffer, nessun depth write.
// Costo per pixel: 1 texture fetch + poche operazioni ALU (adatto a GPU lente).
@group(1) @binding(0) var bg_tex: texture_2d<f32>;
@group(1) @binding(1) var bg_samp: sampler;

struct VsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>, // 0..1, origine in alto a sinistra
};

@vertex
fn vs_main(@builtin(vertex_index) vi: u32) -> VsOut {
    var corners = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>(3.0, -1.0),
        vec2<f32>(-1.0, 3.0),
    );
    let p = corners[vi];
    var out: VsOut;
    out.clip = vec4<f32>(p, 0.0, 1.0);
    out.uv = vec2<f32>(p.x * 0.5 + 0.5, 0.5 - p.y * 0.5);
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let uv = in.uv;

    // "Cover": riempie lo schermo mantenendo le proporzioni dell'immagine (ritaglio centrato).
    var tuv = uv;
    let sa = max(G.screen_aspect, 0.01);
    let ia = max(G.bg_aspect, 0.01);
    if (sa > ia) {
        tuv.y = (uv.y - 0.5) * (ia / sa) + 0.5;
    } else {
        tuv.x = (uv.x - 0.5) * (sa / ia) + 0.5;
    }
    // Campionamento incondizionato (uniform control flow); con file assente la texture e' bianca 1x1.
    let photo = textureSample(bg_tex, bg_samp, tuv).rgb;

    // Fallback: gradiente acquatico (turchese in alto -> blu profondo in basso, un filo di sabbia sul fondo).
    var grad = mix(vec3<f32>(0.03, 0.30, 0.46), vec3<f32>(0.005, 0.07, 0.18), smoothstep(0.0, 0.9, uv.y));
    grad = mix(grad, vec3<f32>(0.10, 0.17, 0.17), smoothstep(0.88, 1.0, uv.y));

    var col = select(grad, photo, G.bg_aspect > 0.0);

    // Luce dall'alto (leggera) + due fasci di luce lentissimi che si sovrappongono ai raggi della foto.
    let top = 1.0 - smoothstep(0.0, 0.70, uv.y);
    col = col + vec3<f32>(0.03, 0.065, 0.075) * top;
    let r1 = sin(uv.x * 9.0 + uv.y * 1.6 + G.time * 0.12) * 0.5 + 0.5;
    let r2 = sin(uv.x * 17.0 - uv.y * 2.3 - G.time * 0.09) * 0.5 + 0.5;
    let shafts = pow(r1 * r2, 2.0) * top * top;
    col = col + vec3<f32>(0.030, 0.060, 0.065) * shafts;

    // Vignettatura morbida per far risaltare il centro.
    let d = length((uv - vec2<f32>(0.5, 0.5)) * vec2<f32>(1.0, 0.8));
    col = col * (1.0 - 0.20 * smoothstep(0.45, 0.95, d));

    return vec4<f32>(col, 1.0);
}
