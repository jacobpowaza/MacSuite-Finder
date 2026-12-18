// Primitives: filled/bordered/gradient rounded rects, gaussian shadows, inner shadows,
// alpha masks (glyphs, symbols) and images. Output is premultiplied alpha.

@group(1) @binding(0) var mask_tex: texture_2d<f32>;
@group(1) @binding(1) var color_tex: texture_2d<f32>;
@group(1) @binding(2) var lin_samp: sampler;

struct Inst {
    @location(0) rect: vec4<f32>,
    @location(1) radii: vec4<f32>,
    @location(2) color: vec4<f32>,
    @location(3) color2: vec4<f32>,
    @location(4) border_color: vec4<f32>,
    @location(5) uv: vec4<f32>,
    @location(6) clip: vec4<f32>,
    @location(7) xf: vec4<f32>,
    @location(8) misc: vec4<f32>,
    @location(9) params: vec4<f32>,
};

struct VOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) local: vec2<f32>,
    @location(1) world: vec2<f32>,
    @location(2) @interpolate(flat) rect: vec4<f32>,
    @location(3) @interpolate(flat) radii: vec4<f32>,
    @location(4) @interpolate(flat) color: vec4<f32>,
    @location(5) @interpolate(flat) color2: vec4<f32>,
    @location(6) @interpolate(flat) border_color: vec4<f32>,
    @location(7) @interpolate(flat) uv: vec4<f32>,
    @location(8) @interpolate(flat) clip: vec4<f32>,
    @location(9) @interpolate(flat) misc: vec4<f32>,
    @location(10) @interpolate(flat) params: vec4<f32>,
};

@vertex
fn vs(@builtin(vertex_index) vi: u32, i: Inst) -> VOut {
    let kind = u32(i.params.x);
    var margin = 1.5;
    if (kind == 1u) {
        margin = i.params.y * 3.0 + 1.0;
    } else if (kind == 2u) {
        margin = 0.0;
    }
    let corner = QUAD[vi];
    let local = i.rect.xy - vec2<f32>(margin) + corner * (i.rect.zw + vec2<f32>(margin * 2.0));
    let world = vec2<f32>(i.xf.x * local.x + i.xf.z * local.y, i.xf.y * local.x + i.xf.w * local.y) + i.misc.xy;
    var o: VOut;
    o.pos = to_clip(world);
    o.local = local;
    o.world = world;
    o.rect = i.rect;
    o.radii = i.radii;
    o.color = i.color;
    o.color2 = i.color2;
    o.border_color = i.border_color;
    o.uv = i.uv;
    o.clip = i.clip;
    o.misc = i.misc;
    o.params = i.params;
    return o;
}

fn erf2(x: vec2<f32>) -> vec2<f32> {
    let s = sign(x);
    let a = abs(x);
    var r = 1.0 + (0.278393 + (0.230389 + 0.078108 * (a * a)) * a) * a;
    r = r * r;
    return s - s / (r * r);
}

fn gaussian(x: f32, sigma: f32) -> f32 {
    return exp(-(x * x) / (2.0 * sigma * sigma)) / (2.5066283 * sigma);
}

fn rbs_x(x: f32, y: f32, sigma: f32, corner: f32, half: vec2<f32>) -> f32 {
    let delta = min(half.y - corner - abs(y), 0.0);
    let curved = half.x - corner + sqrt(max(0.0, corner * corner - delta * delta));
    let integral = 0.5 + 0.5 * erf2((vec2<f32>(x) + vec2<f32>(-curved, curved)) * (0.70710678 / sigma));
    return integral.y - integral.x;
}

// Evan Wallace's analytic rounded-box shadow.
fn rounded_box_shadow(p: vec2<f32>, half: vec2<f32>, sigma: f32, corner: f32) -> f32 {
    let low = p.y - half.y;
    let high = p.y + half.y;
    let start = clamp(-3.0 * sigma, low, high);
    let end = clamp(3.0 * sigma, low, high);
    let step = (end - start) / 4.0;
    var y = start + step * 0.5;
    var v = 0.0;
    for (var k = 0; k < 4; k = k + 1) {
        v = v + rbs_x(p.x, p.y - y, sigma, corner, half) * gaussian(y, sigma) * step;
        y = y + step;
    }
    return v;
}

@fragment
fn fs(in: VOut) -> @location(0) vec4<f32> {
    let kind = u32(in.params.x);
    let half = in.rect.zw * 0.5;
    let center = in.rect.xy + half;
    let p = in.local - center;
    let d = sd_rrect(p, half, in.radii, in.params.z);
    let cov = coverage(d);
    let ccov = clip_coverage(in.world, in.clip, in.misc.z);
    // Derivative-dependent values are computed above, in uniform control flow.
    let tex_uv = mix(in.uv.xy, in.uv.zw, clamp((in.local - in.rect.xy) / max(in.rect.zw, vec2<f32>(1e-4)), vec2<f32>(0.0), vec2<f32>(1.0)));
    let m = textureSampleLevel(mask_tex, lin_samp, tex_uv, 0.0).r;
    let img = textureSampleLevel(color_tex, lin_samp, tex_uv, 0.0);
    let bw = in.misc.w;
    let dbor = d + bw;
    let fwb = max(length(vec2<f32>(dpdx(dbor), dpdy(dbor))), 1e-4);
    let pr = length(p);
    let fwr = max(length(vec2<f32>(dpdx(pr), dpdy(pr))), 1e-4);

    var out = vec4<f32>(0.0);
    if (kind == 0u) {
        var fill = in.color;
        let gk = in.params.w;
        if (gk > 0.5) {
            var t = 0.0;
            if (gk < 1.5) {
                t = clamp((in.local.y - in.rect.y) / max(in.rect.w, 1e-4), 0.0, 1.0);
            } else {
                t = clamp((in.local.x - in.rect.x) / max(in.rect.z, 1e-4), 0.0, 1.0);
            }
            fill = mix(in.color, in.color2, t);
        }
        if (bw > 0.0) {
            let inner = clamp(0.5 + dbor / fwb, 0.0, 1.0);
            fill = fill * (1.0 - inner) + in.border_color * inner;
        }
        out = fill * cov;
    } else if (kind == 1u) {
        let sigma = in.params.y;
        let corner = min(max(max(in.radii.x, in.radii.y), max(in.radii.z, in.radii.w)), min(half.x, half.y));
        let a = rounded_box_shadow(p, half, sigma, corner);
        out = in.color * a;
    } else if (kind == 2u) {
        out = in.color * m;
    } else if (kind == 3u) {
        out = img * in.color.a * cov;
    } else if (kind == 4u) {
        let sigma = in.params.y;
        let corner = min(max(max(in.radii.x, in.radii.y), max(in.radii.z, in.radii.w)), min(half.x, half.y));
        let a = rounded_box_shadow(p - in.color2.xy, half, sigma, corner);
        out = in.color * (1.0 - a) * cov;
    } else if (kind == 5u) {
        // Annular sector: radial distance, then the distance to the two edge rays.
        let rr = pr;
        var dd = max(in.radii.x - rr, rr - in.radii.y);
        let span = in.radii.w - in.radii.z;
        if (span < 6.2831) {
            let ang = atan2(p.x, -p.y);
            let mid = (in.radii.z + in.radii.w) * 0.5;
            var delta = ang - mid;
            delta = delta - 6.2831853 * floor((delta + 3.14159265) / 6.2831853);
            let over = abs(delta) - span * 0.5;
            let da = sign(over) * rr * sin(min(abs(over), 1.5707963));
            dd = max(dd, da);
        }
        dd = dd + in.misc.w * 0.5;
        let rcov = clamp(0.5 - dd / fwr, 0.0, 1.0);
        out = in.color * rcov;
    }
    return out * ccov;
}
