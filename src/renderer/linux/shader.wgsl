// Los colores de Frame ya están en el espacio de la pantalla. Mezcla premultiplicada en UNORM.
@group(0) @binding(0) var<uniform> viewport: vec2f;
@group(0) @binding(1) var mask: texture_2d<f32>;
@group(0) @binding(2) var color: texture_2d<f32>;
@group(0) @binding(3) var image: texture_2d<f32>;
@group(0) @binding(4) var nearest: sampler;
@group(0) @binding(5) var linear_filter: sampler;

fn corner(id: u32) -> vec2f {
    return vec2f(f32(id & 1u), f32(id >> 1u));
}

fn position(p: vec2f) -> vec4f {
    return vec4f(p / viewport * vec2f(2, -2) + vec2f(-1, 1), 0, 1);
}

struct Rect {
    @builtin(position) pos: vec4f,
    @location(0) rgba: vec4f,
    @location(1) local: vec2f,
    @location(2) @interpolate(flat) bounds: vec3f,
}

@vertex fn rect_vs(@builtin(vertex_index) id: u32, @location(0) xywh: vec4f,
                   @location(1) rgba: vec4f, @location(2) radius: f32) -> Rect {
    let c = corner(id);
    return Rect(position(xywh.xy + c * xywh.zw), vec4f(rgba.rgb * rgba.a, rgba.a),
                (c - 0.5) * xywh.zw, vec3f(xywh.zw * 0.5, radius));
}

@fragment fn rect_fs(r: Rect) -> @location(0) vec4f {
    if r.bounds.z <= 0.0 { return r.rgba; }
    let q = abs(r.local) - r.bounds.xy + r.bounds.z;
    let d = length(max(q, vec2f(0))) + min(max(q.x, q.y), 0.0) - r.bounds.z;
    return r.rgba * clamp(0.5 - d, 0.0, 1.0);
}

struct Glyph {
    @builtin(position) pos: vec4f,
    @location(0) uv: vec2f,
    @location(1) rgba: vec4f,
    @location(2) @interpolate(flat) kind: f32,
}

@vertex fn glyph_vs(@builtin(vertex_index) id: u32, @location(0) xywh: vec4f,
                    @location(1) uv: vec4f, @location(2) rgba: vec4f,
                    @location(3) kind_alpha: vec2f) -> Glyph {
    let c = corner(id);
    let rotated = kind_alpha.x > 3.5;
    let sample_at = select(c, vec2f(c.y, 1.0 - c.x), rotated);
    return Glyph(position(xywh.xy + c * xywh.zw), mix(uv.xy, uv.zw, sample_at),
                 vec4f(rgba.rgb, mix(rgba.a, kind_alpha.y, c.x)),
                 select(kind_alpha.x, kind_alpha.x - 4.0, rotated));
}

@fragment fn glyph_fs(g: Glyph) -> @location(0) vec4f {
    if g.kind > 1.5 { return textureSampleLevel(image, linear_filter, g.uv, 0) * g.rgba.a; }
    if g.kind > 0.5 { return textureSampleLevel(color, nearest, g.uv, 0) * g.rgba.a; }
    let a = textureSampleLevel(mask, nearest, g.uv, 0).r * g.rgba.a;
    return vec4f(g.rgba.rgb * a, a);
}
