// Shared helpers. Concatenated in front of prim.wgsl and glass.wgsl at pipeline creation.

struct Globals {
    // viewport size in device pixels
    viewport: vec2<f32>,
    // logical -> device pixel scale
    scale: f32,
    time: f32,
};

@group(0) @binding(0) var<uniform> g: Globals;

// Radius for the quadrant `p` (relative to the center, y down) is in. radii = tl, tr, br, bl.
fn quadrant_radius(p: vec2<f32>, radii: vec4<f32>) -> f32 {
    if (p.x < 0.0) {
        return select(radii.w, radii.x, p.y < 0.0);
    }
    return select(radii.z, radii.y, p.y < 0.0);
}

// Signed distance (approximate for continuous corners) to a rounded rectangle.
// smoothing = 0: circular corners. smoothing = 1: Apple style continuous-curvature corners,
// approximated by a superellipse corner that extends 1.528 r along the edges with exponent ~3.2,
// which matches the 45 degree inset of a circular corner of radius r.
fn sd_rrect(p: vec2<f32>, half: vec2<f32>, radii: vec4<f32>, smoothing: f32) -> f32 {
    let maxr = max(min(half.x, half.y), 0.0);
    let r0 = min(quadrant_radius(p, radii), maxr);
    var rr = r0;
    var n = 2.0;
    if (smoothing > 0.0 && r0 > 0.0) {
        let ext = min(r0 * 1.528, maxr);
        let room = clamp((ext - r0) / max(r0 * 0.528, 1e-4), 0.0, 1.0);
        n = mix(2.0, 3.2, room * smoothing);
        rr = mix(r0, ext, smoothing);
    }
    let q = abs(p) - half + vec2<f32>(rr);
    let qa = max(q, vec2<f32>(0.0));
    var corner: f32;
    if (n <= 2.0001) {
        corner = length(qa);
    } else {
        let s = max(qa.x, qa.y);
        if (s <= 0.0) {
            corner = 0.0;
        } else {
            let u = qa / s;
            corner = s * pow(pow(u.x, n) + pow(u.y, n), 1.0 / n);
        }
    }
    return corner + min(max(q.x, q.y), 0.0) - rr;
}

// Antialiased coverage from a signed distance whose derivative is taken per device pixel.
fn coverage(d: f32) -> f32 {
    let fw = max(length(vec2<f32>(dpdx(d), dpdy(d))), 1e-4);
    return clamp(0.5 - d / fw, 0.0, 1.0);
}

fn to_clip(world: vec2<f32>) -> vec4<f32> {
    let px = world * g.scale;
    let ndc = vec2<f32>(px.x / g.viewport.x * 2.0 - 1.0, 1.0 - px.y / g.viewport.y * 2.0);
    return vec4<f32>(ndc, 0.0, 1.0);
}

fn clip_coverage(world: vec2<f32>, clip: vec4<f32>, radius: f32) -> f32 {
    let half = clip.zw * 0.5;
    let c = clip.xy + half;
    let d = sd_rrect(world - c, half, vec4<f32>(radius), 1.0);
    return coverage(d);
}

const QUAD: array<vec2<f32>, 4> = array<vec2<f32>, 4>(
    vec2<f32>(0.0, 0.0), vec2<f32>(1.0, 0.0), vec2<f32>(0.0, 1.0), vec2<f32>(1.0, 1.0)
);
