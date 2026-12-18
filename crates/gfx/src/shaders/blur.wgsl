// Dual Kawase blur (down and up passes) used for glass frost.

struct BlurParams {
    // texel size of the *source* texture
    texel: vec2<f32>,
    offset: f32,
    _pad: f32,
};

@group(0) @binding(0) var src: texture_2d<f32>;
@group(0) @binding(1) var samp: sampler;
@group(0) @binding(2) var<uniform> bp: BlurParams;

struct VOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs(@builtin(vertex_index) vi: u32) -> VOut {
    let x = f32((vi << 1u) & 2u);
    let y = f32(vi & 2u);
    var o: VOut;
    o.pos = vec4<f32>(x * 2.0 - 1.0, 1.0 - y * 2.0, 0.0, 1.0);
    o.uv = vec2<f32>(x, y);
    return o;
}

@fragment
fn fs_down(in: VOut) -> @location(0) vec4<f32> {
    let h = bp.texel * 0.5 * bp.offset;
    var s = textureSampleLevel(src, samp, in.uv, 0.0) * 4.0;
    s = s + textureSampleLevel(src, samp, in.uv - h, 0.0);
    s = s + textureSampleLevel(src, samp, in.uv + h, 0.0);
    s = s + textureSampleLevel(src, samp, in.uv + vec2<f32>(h.x, -h.y), 0.0);
    s = s + textureSampleLevel(src, samp, in.uv - vec2<f32>(h.x, -h.y), 0.0);
    return s / 8.0;
}

@fragment
fn fs_up(in: VOut) -> @location(0) vec4<f32> {
    let h = bp.texel * 0.5 * bp.offset;
    var s = textureSampleLevel(src, samp, in.uv + vec2<f32>(-h.x * 2.0, 0.0), 0.0);
    s = s + textureSampleLevel(src, samp, in.uv + vec2<f32>(-h.x, h.y), 0.0) * 2.0;
    s = s + textureSampleLevel(src, samp, in.uv + vec2<f32>(0.0, h.y * 2.0), 0.0);
    s = s + textureSampleLevel(src, samp, in.uv + vec2<f32>(h.x, h.y), 0.0) * 2.0;
    s = s + textureSampleLevel(src, samp, in.uv + vec2<f32>(h.x * 2.0, 0.0), 0.0);
    s = s + textureSampleLevel(src, samp, in.uv + vec2<f32>(h.x, -h.y), 0.0) * 2.0;
    s = s + textureSampleLevel(src, samp, in.uv + vec2<f32>(0.0, -h.y * 2.0), 0.0);
    s = s + textureSampleLevel(src, samp, in.uv + vec2<f32>(-h.x, -h.y), 0.0) * 2.0;
    return s / 12.0;
}

// Plain copy (final blit to the swapchain).
@fragment
fn fs_copy(in: VOut) -> @location(0) vec4<f32> {
    return textureSampleLevel(src, samp, in.uv, 0.0);
}
