// Solid, rounded-rect and image geometry for the draw-list painter.
// Positions arrive in physical pixels, origin top-left.

struct Params {
    size: vec2<f32>,
    _pad: vec2<f32>,
};

@group(0) @binding(0) var<uniform> params: Params;
@group(1) @binding(0) var tex: texture_2d<f32>;
@group(1) @binding(1) var samp: sampler;

struct VsIn {
    @location(0) pos: vec2<f32>,
    @location(1) color: vec4<f32>,
    @location(2) uv: vec2<f32>,
    // rounded rect: position relative to the rect centre, half size
    @location(3) local: vec2<f32>,
    @location(4) half_size: vec2<f32>,
    // radius, border width, mode (0 solid, 1 rounded rect, 2 dashed), unused
    @location(5) shape: vec4<f32>,
    @location(6) border: vec4<f32>,
    // dash phase, dash, gap, unused
    @location(7) dash: vec4<f32>,
};

struct VsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) color: vec4<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) local: vec2<f32>,
    @location(3) half_size: vec2<f32>,
    @location(4) shape: vec4<f32>,
    @location(5) border: vec4<f32>,
    @location(6) dash: vec4<f32>,
};

@vertex
fn vs(v: VsIn) -> VsOut {
    var o: VsOut;
    let ndc = vec2<f32>(v.pos.x / params.size.x * 2.0 - 1.0, 1.0 - v.pos.y / params.size.y * 2.0);
    o.clip = vec4<f32>(ndc, 0.0, 1.0);
    o.color = v.color;
    o.uv = v.uv;
    o.local = v.local;
    o.half_size = v.half_size;
    o.shape = v.shape;
    o.border = v.border;
    o.dash = v.dash;
    return o;
}

fn rounded_box(p: vec2<f32>, half_size: vec2<f32>, r: f32) -> f32 {
    let q = abs(p) - half_size + vec2<f32>(r, r);
    return length(max(q, vec2<f32>(0.0, 0.0))) + min(max(q.x, q.y), 0.0) - r;
}

@fragment
fn fs_solid(v: VsOut) -> @location(0) vec4<f32> {
    let mode = v.shape.z;
    if (mode > 2.5) {
        // Anti-aliased line (today's ui.py aa_line.frag.glsl): coverage by distance.
        let cov = clamp(v.shape.x + 0.5 - abs(v.local.x), 0.0, 1.0);
        if (cov <= 0.0) {
            discard;
        }
        return vec4<f32>(v.color.rgb, v.color.a * cov);
    }
    if (mode > 1.5) {
        let period = v.dash.y + v.dash.z;
        if (v.dash.z > 0.0 && period > 0.0) {
            let t = v.dash.x - floor(v.dash.x / period) * period;
            if (t > v.dash.y) {
                discard;
            }
        }
        return v.color;
    }
    if (mode > 0.5) {
        let r = min(v.shape.x, min(v.half_size.x, v.half_size.y));
        let d = rounded_box(v.local, v.half_size, r);
        let outer = clamp(0.5 - d, 0.0, 1.0);
        if (outer <= 0.0) {
            discard;
        }
        var c = v.color;
        let bw = v.shape.y;
        if (bw > 0.0) {
            let inner = clamp(0.5 - (d + bw), 0.0, 1.0);
            c = mix(v.border, v.color, inner);
        }
        return vec4<f32>(c.rgb, c.a * outer);
    }
    return v.color;
}

@fragment
fn fs_image(v: VsOut) -> @location(0) vec4<f32> {
    var c = textureSample(tex, samp, v.uv) * v.color;
    // Icon tone (MEASURED narwhal3d icon_tone.frag.glsl, display-referred target):
    // shape.z carries the draw-list IMAGE flags, TONE 1 / DARK 2 / UNAVAILABLE 4.
    let flags = u32(v.shape.z + 0.5);
    if (flags & 1u) != 0u {
        let unavailable = (flags & 4u) != 0u;
        if (flags & 2u) != 0u {
            c = vec4<f32>(clamp((c.rgb * 1.08 - 0.5) * 1.08 + 0.5, vec3<f32>(0.0), vec3<f32>(1.0)), c.a);
        } else if unavailable {
            c = vec4<f32>(vec3<f32>(dot(c.rgb, vec3<f32>(0.2126, 0.7152, 0.0722))), c.a);
        }
        if unavailable {
            c.a = c.a * 0.35;
        }
    }
    return c;
}
