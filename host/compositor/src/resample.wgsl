// Separable Lanczos-3 resampling of a crop of the source into an exactly-sized target.
// Pass 0 resamples horizontally, pass 1 vertically. Downscaling widens the kernel so it
// low-passes (no aliasing); upscaling uses the plain kernel.

struct U {
    crop: vec4<i32>,   // x, y, w, h of the region of `src` read (pass 0: source px; pass 1: tmp px)
    dst: vec2<i32>,    // target size
    axis: i32,         // 0 = horizontal, 1 = vertical
    pad: i32,
};

@group(0) @binding(0) var<uniform> u: U;
@group(0) @binding(1) var src: texture_2d<f32>;

const PI: f32 = 3.14159265358979;

fn lanczos3(x: f32) -> f32 {
    let ax = abs(x);
    if (ax >= 3.0) { return 0.0; }
    if (ax < 1e-6) { return 1.0; }
    let px = PI * ax;
    return 3.0 * sin(px) * sin(px / 3.0) / (px * px);
}

@vertex
fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    var xy = array<vec2<f32>, 3>(vec2<f32>(-1.0, -1.0), vec2<f32>(3.0, -1.0), vec2<f32>(-1.0, 3.0));
    return vec4<f32>(xy[i], 0.0, 1.0);
}

@fragment
fn fs(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let o = vec2<i32>(i32(pos.x), i32(pos.y));
    var n_in: i32;
    var n_out: i32;
    var oc: i32;
    if (u.axis == 0) { n_in = u.crop.z; n_out = u.dst.x; oc = o.x; }
    else { n_in = u.crop.w; n_out = u.dst.y; oc = o.y; }
    let scale = f32(n_in) / f32(n_out);
    let ks = max(1.0, scale);                       // kernel stretch when downscaling
    let centre = (f32(oc) + 0.5) * scale - 0.5;     // source coordinate of the output pixel centre
    let radius = min(3.0 * ks, 48.0);
    let first = i32(ceil(centre - radius));
    let last = i32(floor(centre + radius));
    var acc = vec3<f32>(0.0);
    var wsum = 0.0;
    for (var i = first; i <= last; i = i + 1) {
        let w = lanczos3((f32(i) - centre) / ks);
        let ic = clamp(i, 0, n_in - 1);              // clamp to the crop edge
        var p: vec4<f32>;
        if (u.axis == 0) { p = textureLoad(src, vec2<i32>(u.crop.x + ic, u.crop.y + o.y), 0); }
        else { p = textureLoad(src, vec2<i32>(u.crop.x + o.x, u.crop.y + ic), 0); }
        acc = acc + p.rgb * w;
        wsum = wsum + w;
    }
    return vec4<f32>(clamp(acc / wsum, vec3<f32>(0.0), vec3<f32>(1.0)), 1.0);
}
