struct Globals {
    viewport_size: vec2<f32>,
    mask_atlas_size: vec2<f32>,
    color_atlas_size: vec2<f32>,
    _pad: vec2<f32>,
};

@group(0) @binding(0)
var<uniform> globals: Globals;

fn quad_corner(vertex_index: u32) -> vec2<f32> {
    switch (vertex_index) {
        case 0u: { return vec2<f32>(0.0, 0.0); }
        case 1u: { return vec2<f32>(1.0, 0.0); }
        case 2u: { return vec2<f32>(0.0, 1.0); }
        case 3u: { return vec2<f32>(0.0, 1.0); }
        case 4u: { return vec2<f32>(1.0, 0.0); }
        default: { return vec2<f32>(1.0, 1.0); }
    }
}

fn to_ndc(px: vec2<f32>) -> vec4<f32> {
    let x = (px.x / max(globals.viewport_size.x, 1.0)) * 2.0 - 1.0;
    let y = 1.0 - (px.y / max(globals.viewport_size.y, 1.0)) * 2.0;
    return vec4<f32>(x, y, 0.0, 1.0);
}

// ---------- Rect & Undercurl ----------

struct RectIn {
    @location(0) pos: vec2<f32>,
    @location(1) size: vec2<f32>,
    @location(2) color: vec4<f32>,
    @location(3) kind: f32,
    @location(4) thickness: f32,
    @location(5) phase_origin: f32,
    @location(6) period: f32,
};

struct RectOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) local_pos: vec2<f32>,
    @location(1) size: vec2<f32>,
    @location(2) color: vec4<f32>,
    @location(3) kind: f32,
    @location(4) thickness: f32,
    @location(5) wave_x: f32,
    @location(6) period: f32,
};

@vertex
fn vs_rect(@builtin(vertex_index) vi: u32, inst: RectIn) -> RectOut {
    let c = quad_corner(vi);
    let local = c * inst.size;
    let world = inst.pos + local;
    var out: RectOut;
    out.clip_pos = to_ndc(world);
    out.local_pos = local;
    out.size = inst.size;
    out.color = inst.color;
    out.kind = inst.kind;
    out.thickness = inst.thickness;
    out.wave_x = world.x - inst.phase_origin;
    out.period = inst.period;
    return out;
}

@fragment
fn fs_rect(in: RectOut) -> @location(0) vec4<f32> {
    if (in.kind < 0.5) {
        return vec4<f32>(in.color.rgb * in.color.a, in.color.a);
    }
    let thickness = max(in.thickness, 1.0);
    let amp = max((in.size.y - thickness) * 0.5, 0.5);
    let mid = in.size.y * 0.5;
    let period = max(in.period, 2.0);
    let wave = mid + sin((in.wave_x / period) * 6.2831853) * amp;
    let dist = abs(in.local_pos.y - wave);
    let cov = clamp(thickness * 0.5 + 0.5 - dist, 0.0, 1.0);
    let a = in.color.a * cov;
    return vec4<f32>(in.color.rgb * a, a);
}

// ---------- Image ----------

@group(1) @binding(0) var img_tex: texture_2d<f32>;
@group(1) @binding(1) var img_samp: sampler;

struct ImageIn {
    @location(0) pos: vec2<f32>,
    @location(1) size: vec2<f32>,
    @location(2) uv_min: vec2<f32>,
    @location(3) uv_max: vec2<f32>,
    @location(4) mode: f32,
};

struct ImageOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) mode: f32,
};

@vertex
fn vs_image(@builtin(vertex_index) vi: u32, inst: ImageIn) -> ImageOut {
    let c = quad_corner(vi);
    let world = inst.pos + c * inst.size;
    var out: ImageOut;
    out.clip_pos = to_ndc(world);
    out.uv = mix(inst.uv_min, inst.uv_max, c);
    out.mode = inst.mode;
    return out;
}

@fragment
fn fs_image(in: ImageOut) -> @location(0) vec4<f32> {
    let c = textureSample(img_tex, img_samp, in.uv);
    if (in.mode < 0.5) {
        return vec4<f32>(c.rgb, 1.0);
    } else if (in.mode < 1.5) {
        return vec4<f32>(c.rgb * c.a, c.a);
    } else {
        return vec4<f32>(c.rgb, c.a);
    }
}

// ---------- Glyphs ----------

@group(1) @binding(0) var glyph_tex: texture_2d<f32>;
@group(1) @binding(1) var glyph_samp: sampler;

struct GlyphIn {
    @location(0) pos: vec2<f32>,
    @location(1) size: vec2<f32>,
    @location(2) uv_px_min: vec2<f32>,
    @location(3) uv_px_max: vec2<f32>,
    @location(4) color: vec4<f32>,
};

struct GlyphOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) color: vec4<f32>,
};

@vertex
fn vs_glyph_mask(@builtin(vertex_index) vi: u32, inst: GlyphIn) -> GlyphOut {
    let c = quad_corner(vi);
    let world = inst.pos + c * inst.size;
    let uv_px = mix(inst.uv_px_min, inst.uv_px_max, c);
    var out: GlyphOut;
    out.clip_pos = to_ndc(world);
    out.uv = uv_px / max(globals.mask_atlas_size, vec2<f32>(1.0, 1.0));
    out.color = inst.color;
    return out;
}

@fragment
fn fs_glyph_mask(in: GlyphOut) -> @location(0) vec4<f32> {
    let m = textureSample(glyph_tex, glyph_samp, in.uv).r;
    let a = in.color.a * m;
    return vec4<f32>(in.color.rgb * a, a);
}

@vertex
fn vs_glyph_color(@builtin(vertex_index) vi: u32, inst: GlyphIn) -> GlyphOut {
    let c = quad_corner(vi);
    let world = inst.pos + c * inst.size;
    let uv_px = mix(inst.uv_px_min, inst.uv_px_max, c);
    var out: GlyphOut;
    out.clip_pos = to_ndc(world);
    out.uv = uv_px / max(globals.color_atlas_size, vec2<f32>(1.0, 1.0));
    out.color = inst.color;
    return out;
}

@fragment
fn fs_glyph_color(in: GlyphOut) -> @location(0) vec4<f32> {
    let c = textureSample(glyph_tex, glyph_samp, in.uv);
    let a = c.a * in.color.a;
    return vec4<f32>(c.rgb * a, a);
}
