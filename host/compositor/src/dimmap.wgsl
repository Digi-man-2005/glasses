// Static-region dimming: multiply a monitor's pixels by a coarse (32 x 18) brightness map, bilinearly
// interpolated so no block edges show. Mirrors `screen_burnin` / the CPU reference in the tests.

struct D {
    size: vec2<f32>, // pixels of the target (= the monitor texture)
    grid: vec2<f32>, // map size in blocks
};

@group(0) @binding(0) var<uniform> u: D;
@group(0) @binding(1) var src: texture_2d<f32>;
@group(0) @binding(2) var dmap: texture_2d<f32>;

struct VOut { @builtin(position) pos: vec4<f32> };

@vertex
fn vs(@builtin(vertex_index) i: u32) -> VOut {
    var c = array<vec2<f32>, 3>(vec2<f32>(-1.0, -1.0), vec2<f32>(3.0, -1.0), vec2<f32>(-1.0, 3.0));
    var o: VOut;
    o.pos = vec4<f32>(c[i], 0.0, 1.0);
    return o;
}

fn cell(p: vec2<i32>) -> f32 {
    let g = vec2<i32>(u.grid);
    return textureLoad(dmap, clamp(p, vec2<i32>(0, 0), g - vec2<i32>(1, 1)), 0).r;
}

@fragment
fn fs(i: VOut) -> @location(0) vec4<f32> {
    let c = textureLoad(src, vec2<i32>(i.pos.xy), 0).rgb;
    let q = (i.pos.xy / u.size) * u.grid - vec2<f32>(0.5, 0.5);
    let b = vec2<i32>(floor(q));
    let f = q - floor(q);
    let k = mix(mix(cell(b), cell(b + vec2<i32>(1, 0)), f.x), mix(cell(b + vec2<i32>(0, 1)), cell(b + vec2<i32>(1, 1)), f.x), f.y);
    return vec4<f32>(c * k, 1.0);
}
