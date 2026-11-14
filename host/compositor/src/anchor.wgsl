// 3DoF anchor: for every panel pixel, cast a ray, rotate it by the head orientation into the room
// frame, intersect the plane z = 1 and sample the (already scaled) screen texture there with a
// bilinear filter. Mirrors `anchor::project` exactly (tests compare them).

struct A {
    r0: vec4<f32>,      // rotation rows (head -> room)
    r1: vec4<f32>,
    r2: vec4<f32>,
    centre_f: vec4<f32>, // panel centre x, y, focal px, unused
    plane: vec4<f32>,    // plane centre (right, up) at identity, texture w, h
    dst: vec2<f32>,      // target size
    dim: f32,
    pad: f32,
};

@group(0) @binding(0) var<uniform> u: A;
@group(0) @binding(1) var src: texture_2d<f32>;

struct VOut { @builtin(position) pos: vec4<f32> };

@vertex
fn vs(@builtin(vertex_index) i: u32) -> VOut {
    var c = array<vec2<f32>, 6>(vec2<f32>(0.0, 0.0), vec2<f32>(1.0, 0.0), vec2<f32>(0.0, 1.0), vec2<f32>(1.0, 0.0), vec2<f32>(1.0, 1.0), vec2<f32>(0.0, 1.0));
    let px = c[i] * u.dst;
    var o: VOut;
    o.pos = vec4<f32>(px.x / u.dst.x * 2.0 - 1.0, 1.0 - px.y / u.dst.y * 2.0, 0.0, 1.0);
    return o;
}

fn texel(p: vec2<i32>, dims: vec2<i32>) -> vec3<f32> {
    return textureLoad(src, clamp(p, vec2<i32>(0, 0), dims - vec2<i32>(1, 1)), 0).rgb;
}

@fragment
fn fs(i: VOut) -> @location(0) vec4<f32> {
    let f = u.centre_f.z;
    let r = vec3<f32>((i.pos.x - u.centre_f.x) / f, -(i.pos.y - u.centre_f.y) / f, 1.0);
    let d = vec3<f32>(dot(u.r0.xyz, r), dot(u.r1.xyz, r), dot(u.r2.xyz, r));
    if (d.z <= 0.0001) { discard; }
    let t = d.xy / d.z;
    let uv = vec2<f32>(u.plane.z * 0.5 + (t.x - u.plane.x) * f, u.plane.w * 0.5 - (t.y - u.plane.y) * f);
    if (uv.x < 0.0 || uv.y < 0.0 || uv.x >= u.plane.z || uv.y >= u.plane.w) { discard; }
    let dims = vec2<i32>(textureDimensions(src));
    let p = uv - vec2<f32>(0.5, 0.5);
    let base = vec2<i32>(floor(p));
    let fr = p - floor(p);
    let a = texel(base, dims);
    let b = texel(base + vec2<i32>(1, 0), dims);
    let c = texel(base + vec2<i32>(0, 1), dims);
    let e = texel(base + vec2<i32>(1, 1), dims);
    let rgb = mix(mix(a, b, fr.x), mix(c, e, fr.x), fr.y);
    return vec4<f32>(rgb * u.dim, 1.0);
}
