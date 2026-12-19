// KRATOS HUD text — instanced glyph quads over an R8 coverage atlas.
//
// Every instance is one glyph cell (glyph bitmap plus a zero padding ring) placed 1:1 on the
// pixel grid of its batch's render target (the screen-space overlay or one of the holographic
// wing textures; `params.w` selects the batch viewport). The fragment stage reshapes coverage
// with a per-instance exponent (light text on dark glass needs a slightly heavier coverage curve
// when blending happens in linear space), writes premultiplied alpha, and can add a soft
// holographic halo sampled from the padding ring.

struct TextUniforms {
    // Per batch: xy = viewport width, height in physical pixels; zw unused.
    viewports: array<vec4<f32>, 4>,
};

@group(0) @binding(0) var<uniform> u: TextUniforms;
@group(0) @binding(1) var atlas: texture_2d<f32>;
@group(0) @binding(2) var atlas_sampler: sampler;

struct GlyphIn {
    // x, y, width, height of the cell in physical pixels.
    @location(0) rect: vec4<f32>,
    // u0, v0, u1, v1 of the cell in atlas texels.
    @location(1) uv: vec4<f32>,
    // Linear RGB + straight alpha.
    @location(2) color: vec4<f32>,
    // glow strength 0..1, coverage exponent, halo radius in texels, batch index.
    @location(3) params: vec4<f32>,
};

struct VsOut {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) color: vec4<f32>,
    @location(2) params: vec4<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) vertex: u32, glyph: GlyphIn) -> VsOut {
    // Triangle strip: (0,0) (1,0) (0,1) (1,1).
    let corner = vec2<f32>(f32(vertex & 1u), f32(vertex >> 1u));
    let pixel = glyph.rect.xy + corner * glyph.rect.zw;
    let batch = min(u32(max(glyph.params.w, 0.0) + 0.5), 3u);
    let viewport = max(u.viewports[batch].xy, vec2<f32>(1.0, 1.0));
    var out: VsOut;
    out.position = vec4<f32>(pixel.x / viewport.x * 2.0 - 1.0, 1.0 - pixel.y / viewport.y * 2.0, 0.0, 1.0);
    out.uv = mix(glyph.uv.xy, glyph.uv.zw, corner);
    out.color = glyph.color;
    out.params = glyph.params;
    return out;
}

fn coverage_at(texel: vec2<f32>, inv_size: vec2<f32>) -> f32 {
    return textureSampleLevel(atlas, atlas_sampler, texel * inv_size, 0.0).r;
}

const HALO_TAPS: u32 = 12u;
const TWO_PI: f32 = 6.28318530718;

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let inv_size = 1.0 / vec2<f32>(textureDimensions(atlas, 0));
    let raw = clamp(coverage_at(in.uv, inv_size), 0.0, 1.0);
    let shaped = pow(raw, max(in.params.y, 0.05));
    let alpha = shaped * in.color.a;
    var rgb = in.color.rgb * alpha;
    var out_alpha = alpha;

    let glow = in.params.x;
    if (glow > 0.0) {
        // Two interleaved rings (full and half radius) approximate a small gaussian.
        let radius = in.params.z;
        var halo = 0.0;
        for (var i = 0u; i < HALO_TAPS; i = i + 1u) {
            let angle = f32(i) * (TWO_PI / f32(HALO_TAPS));
            let ring = select(radius, radius * 0.5, (i & 1u) == 1u);
            halo = halo + coverage_at(in.uv + vec2<f32>(cos(angle), sin(angle)) * ring, inv_size);
        }
        halo = halo / f32(HALO_TAPS);
        // Mostly additive light: the halo brightens what is behind it and barely occludes it.
        let h = clamp(halo * glow * 1.6, 0.0, 1.0) * in.color.a * (1.0 - alpha);
        rgb = rgb + in.color.rgb * (h * 0.9);
        out_alpha = out_alpha + h * 0.3;
    }
    return vec4<f32>(rgb, out_alpha);
}
