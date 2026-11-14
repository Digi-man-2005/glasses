// Eye pass: draw one eye's rendered image through its distortion mesh with per-channel
// scaling. Identity optics (2x2 mesh, scale 1) reproduces the source pixel for pixel.

struct U {
    rect: vec4<f32>,    // viewport x, y, w, h in target pixels (already shifted by the eye offset)
    dst: vec2<f32>,     // target size in pixels
    srgb: f32,          // > 0.5 when the target is an sRGB format (decode before write)
    pad: f32,
    scale: vec4<f32>,   // per-channel scale r, g, b (a unused)
};

@group(0) @binding(0) var<uniform> u: U;
@group(0) @binding(1) var tex: texture_2d<f32>;
@group(0) @binding(2) var samp: sampler;

struct VIn {
    @location(0) p: vec2<f32>,   // position within the viewport, 0..1
    @location(1) uv: vec2<f32>,  // source uv for this vertex
};

struct VOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs(v: VIn) -> VOut {
    let px = u.rect.xy + v.p * u.rect.zw;
    var o: VOut;
    o.pos = vec4<f32>(px.x / u.dst.x * 2.0 - 1.0, 1.0 - px.y / u.dst.y * 2.0, 0.0, 1.0);
    o.uv = v.uv;
    return o;
}

fn inside(uv: vec2<f32>) -> f32 {
    return select(0.0, 1.0, uv.x >= 0.0 && uv.x <= 1.0 && uv.y >= 0.0 && uv.y <= 1.0);
}

fn srgb_to_linear(c: f32) -> f32 {
    return select(pow((c + 0.055) / 1.055, 2.4), c / 12.92, c <= 0.04045);
}

@fragment
fn fs(i: VOut) -> @location(0) vec4<f32> {
    let c = vec2<f32>(0.5, 0.5);
    let ur = c + (i.uv - c) / u.scale.x;
    let ug = c + (i.uv - c) / u.scale.y;
    let ub = c + (i.uv - c) / u.scale.z;
    var o = vec3<f32>(
        textureSampleLevel(tex, samp, ur, 0.0).r * inside(ur),
        textureSampleLevel(tex, samp, ug, 0.0).g * inside(ug),
        textureSampleLevel(tex, samp, ub, 0.0).b * inside(ub),
    );
    if (u.srgb > 0.5) {
        o = vec3<f32>(srgb_to_linear(o.r), srgb_to_linear(o.g), srgb_to_linear(o.b));
    }
    return vec4<f32>(o, 1.0);
}
