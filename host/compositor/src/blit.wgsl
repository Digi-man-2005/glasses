// Exact copies: a rectangle of a texture to a rectangle of the target with no filtering (1:1),
// and the alpha overlay composite.

struct U {
    rect: vec4<f32>,    // destination x, y, w, h in target pixels
    dst: vec2<f32>,     // target size in pixels
    src_off: vec2<i32>, // source pixel that lands on the rect's top-left
    shift: vec2<i32>,   // overlay: extra pixel shift of the whole layer (disparity + burn-in)
    dim: f32,           // overlay brightness factor
    pad: f32,
};

@group(0) @binding(0) var<uniform> u: U;
@group(0) @binding(1) var src: texture_2d<f32>;

struct VOut { @builtin(position) pos: vec4<f32> };

@vertex
fn vs(@builtin(vertex_index) i: u32) -> VOut {
    var c = array<vec2<f32>, 6>(vec2<f32>(0.0, 0.0), vec2<f32>(1.0, 0.0), vec2<f32>(0.0, 1.0), vec2<f32>(1.0, 0.0), vec2<f32>(1.0, 1.0), vec2<f32>(0.0, 1.0));
    let px = u.rect.xy + c[i] * u.rect.zw;
    var o: VOut;
    o.pos = vec4<f32>(px.x / u.dst.x * 2.0 - 1.0, 1.0 - px.y / u.dst.y * 2.0, 0.0, 1.0);
    return o;
}

@fragment
fn fs_exact(i: VOut) -> @location(0) vec4<f32> {
    let p = vec2<i32>(i32(i.pos.x), i32(i.pos.y)) - vec2<i32>(i32(u.rect.x), i32(u.rect.y)) + u.src_off;
    let dims = vec2<i32>(textureDimensions(src));
    let q = clamp(p, vec2<i32>(0, 0), dims - vec2<i32>(1, 1));
    return vec4<f32>(textureLoad(src, q, 0).rgb * u.dim, 1.0);
}

// premultiplied-alpha overlay, shifted, dimmed; blended with (One, OneMinusSrcAlpha)
@fragment
fn fs_overlay(i: VOut) -> @location(0) vec4<f32> {
    let p = vec2<i32>(i32(i.pos.x), i32(i.pos.y)) - u.shift;
    let dims = vec2<i32>(textureDimensions(src));
    if (p.x < 0 || p.y < 0 || p.x >= dims.x || p.y >= dims.y) { return vec4<f32>(0.0); }
    let s = textureLoad(src, p, 0);
    return vec4<f32>(s.rgb * u.dim, s.a);
}
