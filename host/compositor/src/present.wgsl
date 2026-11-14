// Blit the composed frame onto the window surface (scaled in preview, 1:1 full-screen).
struct P { srgb: f32, a: f32, b: f32, c: f32 };
@group(0) @binding(0) var<uniform> p: P;
@group(0) @binding(1) var tex: texture_2d<f32>;
@group(0) @binding(2) var samp: sampler;

struct VOut { @builtin(position) pos: vec4<f32>, @location(0) uv: vec2<f32> };

@vertex
fn vs(@builtin(vertex_index) i: u32) -> VOut {
    // one oversized triangle covering the viewport
    var xy = array<vec2<f32>, 3>(vec2<f32>(-1.0, -1.0), vec2<f32>(3.0, -1.0), vec2<f32>(-1.0, 3.0));
    var o: VOut;
    o.pos = vec4<f32>(xy[i], 0.0, 1.0);
    o.uv = vec2<f32>((xy[i].x + 1.0) * 0.5, 1.0 - (xy[i].y + 1.0) * 0.5);
    return o;
}

fn srgb_to_linear(c: f32) -> f32 {
    return select(pow((c + 0.055) / 1.055, 2.4), c / 12.92, c <= 0.04045);
}

@fragment
fn fs(i: VOut) -> @location(0) vec4<f32> {
    var c = textureSampleLevel(tex, samp, i.uv, 0.0).rgb;
    if (p.srgb > 0.5) {
        c = vec3<f32>(srgb_to_linear(c.r), srgb_to_linear(c.g), srgb_to_linear(c.b));
    }
    return vec4<f32>(c, 1.0);
}
