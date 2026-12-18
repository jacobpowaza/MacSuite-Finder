// Liquid Glass. Samples the sharp backdrop and a blurred copy of everything rendered before the
// glass layer, refracts it through a convex bezel at the rim, adds dispersion, saturation and a
// tint, then lights the rim with angle dependent specular highlights.

@group(1) @binding(0) var backdrop: texture_2d<f32>;
@group(1) @binding(1) var blurred: texture_2d<f32>;
@group(1) @binding(2) var lin_samp: sampler;

struct Inst {
    @location(0) rect: vec4<f32>,
    @location(1) radii: vec4<f32>,
    @location(2) xf: vec4<f32>,
    @location(3) misc: vec4<f32>,
    @location(4) clip: vec4<f32>,
    @location(5) tint: vec4<f32>,
    @location(6) p1: vec4<f32>,
    @location(7) p2: vec4<f32>,
    @location(8) p3: vec4<f32>,
    @location(9) glow: vec4<f32>,
};

struct VOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) local: vec2<f32>,
    @location(1) world: vec2<f32>,
    @location(2) @interpolate(flat) rect: vec4<f32>,
    @location(3) @interpolate(flat) radii: vec4<f32>,
    @location(4) @interpolate(flat) xf: vec4<f32>,
    @location(5) @interpolate(flat) misc: vec4<f32>,
    @location(6) @interpolate(flat) clip: vec4<f32>,
    @location(7) @interpolate(flat) tint: vec4<f32>,
    @location(8) @interpolate(flat) p1: vec4<f32>,
    @location(9) @interpolate(flat) p2: vec4<f32>,
    @location(10) @interpolate(flat) p3: vec4<f32>,
    @location(11) @interpolate(flat) glow: vec4<f32>,
};

@vertex
fn vs(@builtin(vertex_index) vi: u32, i: Inst) -> VOut {
    let margin = 1.5;
    let corner = QUAD[vi];
    let local = i.rect.xy - vec2<f32>(margin) + corner * (i.rect.zw + vec2<f32>(margin * 2.0));
    let world = vec2<f32>(i.xf.x * local.x + i.xf.z * local.y, i.xf.y * local.x + i.xf.w * local.y) + i.misc.xy;
    var o: VOut;
    o.pos = to_clip(world);
    o.local = local;
    o.world = world;
    o.rect = i.rect;
    o.radii = i.radii;
    o.xf = i.xf;
    o.misc = i.misc;
    o.clip = i.clip;
    o.tint = i.tint;
    o.p1 = i.p1;
    o.p2 = i.p2;
    o.p3 = i.p3;
    o.glow = i.glow;
    return o;
}

fn sample_both(uv: vec2<f32>, frost: f32) -> vec4<f32> {
    let s = textureSampleLevel(backdrop, lin_samp, uv, 0.0);
    let b = textureSampleLevel(blurred, lin_samp, uv, 0.0);
    return mix(s, b, frost);
}

@fragment
fn fs(in: VOut) -> @location(0) vec4<f32> {
    let half = in.rect.zw * 0.5;
    let center = in.rect.xy + half;
    let p = in.local - center;
    let smoothing = in.p3.x;
    let d = sd_rrect(p, half, in.radii, smoothing);
    var cov = coverage(d) * clip_coverage(in.world, in.clip, in.misc.z);

    // Outward normal from the distance field gradient.
    let e1 = 0.5;
    let gx = sd_rrect(p + vec2<f32>(e1, 0.0), half, in.radii, smoothing) - sd_rrect(p - vec2<f32>(e1, 0.0), half, in.radii, smoothing);
    let gy = sd_rrect(p + vec2<f32>(0.0, e1), half, in.radii, smoothing) - sd_rrect(p - vec2<f32>(0.0, e1), half, in.radii, smoothing);
    let n = normalize(vec2<f32>(gx, gy) + vec2<f32>(1e-6, 0.0));

    let inside = max(-d, 0.0);
    let edge = max(in.p1.w, 1.0);
    let t = clamp(inside / edge, 0.0, 1.0);
    // Convex bezel: steep at the rim, flat plateau inside. Displacement follows the surface slope.
    let prof = pow(1.0 - t, 2.4);
    let disp_local = -n * in.p1.z * prof;
    let disp = vec2<f32>(in.xf.x * disp_local.x + in.xf.z * disp_local.y, in.xf.y * disp_local.x + in.xf.w * disp_local.y);

    let fy = clamp((in.local.y - in.rect.y) / max(in.rect.w, 1e-4), 0.0, 1.0);
    let frost = clamp(mix(in.p1.x, in.p1.y, fy), 0.0, 1.0);

    let base_uv = (in.world + disp) * g.scale / g.viewport;
    let ch = in.p2.x * prof;
    let duv = disp * g.scale / g.viewport;
    var col: vec4<f32>;
    if (ch > 0.0005) {
        let r = sample_both(base_uv + duv * ch, frost);
        let gc = sample_both(base_uv, frost);
        let b = sample_both(base_uv - duv * ch, frost);
        col = vec4<f32>(r.r, gc.g, b.b, gc.a);
    } else {
        col = sample_both(base_uv, frost);
    }

    // Color adjustments (on premultiplied values; backdrop is normally opaque).
    let lum = dot(col.rgb, vec3<f32>(0.2126, 0.7152, 0.0722));
    col = vec4<f32>(mix(vec3<f32>(lum), col.rgb, in.p2.y) + vec3<f32>(in.p2.z) * col.a, col.a);
    col = vec4<f32>(clamp(col.rgb, vec3<f32>(0.0), vec3<f32>(col.a)), col.a);
    // Tint (premultiplied).
    col = col * (1.0 - in.tint.a) + in.tint;

    // Specular rim lighting.
    let dark = in.p3.z;
    let la = in.p3.y;
    let L = vec2<f32>(cos(la), sin(la));
    let facing = dot(n, L);
    let px = inside * g.scale;
    let rim = 1.0 - smoothstep(0.0, 1.6, px);
    let rim_wide = 1.0 - smoothstep(0.0, edge * g.scale * 0.55, px);
    let key = pow(max(facing, 0.0), 1.6);
    let fill = pow(max(-facing, 0.0), 1.6);
    var spec = rim * (0.22 + 0.78 * key + 0.55 * fill) + rim_wide * (0.16 * key + 0.06 * fill);
    spec = spec * in.p2.w * mix(1.0, 0.6, dark);
    col = vec4<f32>(col.rgb + vec3<f32>(spec) * max(col.a, in.tint.a), col.a);

    // Interactive glow (pressed): light blooming from the center.
    if (in.glow.w > 0.0) {
        let r = length(p / max(half, vec2<f32>(1.0)));
        let gl = in.glow.w * (1.0 - smoothstep(0.0, 1.2, r));
        col = vec4<f32>(col.rgb + in.glow.rgb * gl * col.a, col.a);
    }

    // Progressive fade at the bottom (scroll edge effect).
    if (in.p3.w > 0.0) {
        let f = clamp((in.rect.y + in.rect.w - in.local.y) / in.p3.w, 0.0, 1.0);
        cov = cov * f;
    }
    cov = cov * in.misc.w;
    return col * cov;
}
