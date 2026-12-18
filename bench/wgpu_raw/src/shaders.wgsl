// ---------------- rounded rect (instanced, SDF AA) ----------------
struct Globals { screen: vec2<f32>, _pad: vec2<f32> };
@group(0) @binding(0) var<uniform> g: Globals;

struct Inst {
    @location(0) rect: vec4<f32>,   // x, y, w, h (px)
    @location(1) fill: vec4<f32>,   // linear rgba (straight alpha)
    @location(2) border: vec4<f32>,
    @location(3) params: vec4<f32>, // radius, border width
};

struct VOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) local: vec2<f32>,
    @location(1) half: vec2<f32>,
    @location(2) fill: vec4<f32>,
    @location(3) border: vec4<f32>,
    @location(4) params: vec4<f32>,
};

@vertex
fn vs_rect(@builtin(vertex_index) vi: u32, i: Inst) -> VOut {
    let corner = vec2<f32>(f32(vi & 1u), f32((vi >> 1u) & 1u));
    let pad = 1.0;
    let p = i.rect.xy - vec2<f32>(pad) + corner * (i.rect.zw + vec2<f32>(2.0 * pad));
    let half = i.rect.zw * 0.5;
    var o: VOut;
    o.local = p - (i.rect.xy + half);
    o.half = half;
    o.pos = vec4<f32>(p.x / g.screen.x * 2.0 - 1.0, 1.0 - p.y / g.screen.y * 2.0, 0.0, 1.0);
    o.fill = i.fill;
    o.border = i.border;
    o.params = i.params;
    return o;
}

@fragment
fn fs_rect(v: VOut) -> @location(0) vec4<f32> {
    let r = v.params.x;
    let bw = v.params.y;
    let q = abs(v.local) - v.half + vec2<f32>(r);
    let d = length(max(q, vec2<f32>(0.0))) + min(max(q.x, q.y), 0.0) - r;
    let a = clamp(0.5 - d, 0.0, 1.0);
    let inner = clamp(0.5 - (d + bw), 0.0, 1.0);
    let c = mix(v.border, v.fill, inner);
    return vec4<f32>(c.rgb, c.a * a);
}

// ---------------- post: downsample / blur / composite ----------------
struct Post {
    texel: vec2<f32>,   // texel size of t_src
    dir: vec2<f32>,     // blur direction
    panel: vec4<f32>,   // x, y, w, h (px)
    screen: vec2<f32>,
    _p: vec2<f32>,
    tint: vec4<f32>,    // linear rgb + mix amount
    edge: vec4<f32>,    // border colour
};
@group(0) @binding(0) var t_src: texture_2d<f32>;
@group(0) @binding(1) var samp: sampler;
@group(0) @binding(2) var<uniform> u: Post;
@group(0) @binding(3) var t_blur: texture_2d<f32>;

struct FOut { @builtin(position) pos: vec4<f32>, @location(0) uv: vec2<f32> };

@vertex
fn vs_full(@builtin(vertex_index) vi: u32) -> FOut {
    let uv = vec2<f32>(f32((vi << 1u) & 2u), f32(vi & 2u));
    var o: FOut;
    o.pos = vec4<f32>(uv * vec2<f32>(2.0, -2.0) + vec2<f32>(-1.0, 1.0), 0.0, 1.0);
    o.uv = uv;
    return o;
}

// 4 bilinear taps -> 4x4 box of the source
@fragment
fn fs_down(f: FOut) -> @location(0) vec4<f32> {
    let t = u.texel;
    var c = textureSample(t_src, samp, f.uv + vec2<f32>(-t.x, -t.y));
    c += textureSample(t_src, samp, f.uv + vec2<f32>(t.x, -t.y));
    c += textureSample(t_src, samp, f.uv + vec2<f32>(-t.x, t.y));
    c += textureSample(t_src, samp, f.uv + vec2<f32>(t.x, t.y));
    return c * 0.25;
}

// 9-tap gaussian via 5 linear taps
@fragment
fn fs_blur(f: FOut) -> @location(0) vec4<f32> {
    let o1 = 1.3846153846 * u.texel * u.dir;
    let o2 = 3.2307692308 * u.texel * u.dir;
    var c = textureSample(t_src, samp, f.uv) * 0.2270270270;
    c += textureSample(t_src, samp, f.uv + o1) * 0.3162162162;
    c += textureSample(t_src, samp, f.uv - o1) * 0.3162162162;
    c += textureSample(t_src, samp, f.uv + o2) * 0.0702702703;
    c += textureSample(t_src, samp, f.uv - o2) * 0.0702702703;
    return c;
}

@fragment
fn fs_comp(f: FOut) -> @location(0) vec4<f32> {
    let px = f.uv * u.screen;
    let base = textureSample(t_src, samp, f.uv);
    let blurred = textureSample(t_blur, samp, f.uv);
    let glass = mix(blurred.rgb, u.tint.rgb, u.tint.a);
    let inside = px.x >= u.panel.x && px.x < u.panel.x + u.panel.z && px.y >= u.panel.y && px.y < u.panel.y + u.panel.w;
    let on_edge = px.x >= u.panel.x + u.panel.z - 1.0;
    var col = select(base.rgb, glass, inside);
    col = select(col, u.edge.rgb, inside && on_edge);
    return vec4<f32>(col, 1.0);
}
