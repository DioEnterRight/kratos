#include <metal_stdlib>
using namespace metal;

// The KRATOS core for the phone, the same living sphere as the desktop overlay: fine dust in clumps on two sides of
// a shell, bright threads, a rough rim, slow filament arcs and a hot heart. One full-screen fragment, no buffers.

namespace {

float sq(float x) { return x * x; }
float wrap(float x) { return x - 6.28318531 * floor(x / 6.28318531); }

float hash1(float3 p) {
    p = fract(p * 0.1031);
    p += dot(p, p.zyx + 31.32);
    return fract((p.x + p.y) * p.z);
}

float3 hash3(float3 p) {
    p = fract(p * float3(0.1031, 0.1030, 0.0973));
    p += dot(p, p.yxz + 33.33);
    return fract((p.xxy + p.yxx) * p.zyx);
}

float noise(float3 p) {
    float3 i = floor(p), f = fract(p);
    f = f * f * (3.0 - 2.0 * f);
    float a = mix(mix(hash1(i), hash1(i + float3(1, 0, 0)), f.x), mix(hash1(i + float3(0, 1, 0)), hash1(i + float3(1, 1, 0)), f.x), f.y);
    float b = mix(mix(hash1(i + float3(0, 0, 1)), hash1(i + float3(1, 0, 1)), f.x), mix(hash1(i + float3(0, 1, 1)), hash1(i + float3(1, 1, 1)), f.x), f.y);
    return mix(a, b, f.z);
}

float fbm(float3 p) { return 0.55 * noise(p) + 0.28 * noise(p * 2.1 + 7.1) + 0.17 * noise(p * 4.3 + 3.7); }

float3 turnY(float3 p, float a) {
    float c = cos(a), s = sin(a);
    return float3(p.x * c + p.z * s, p.y, -p.x * s + p.z * c);
}

float3 tiltX(float3 p, float a) {
    float c = cos(a), s = sin(a);
    return float3(p.x, p.y * c - p.z * s, p.y * s + p.z * c);
}

/// Sparks scattered through the cells around a point. Smaller than a pixel they dim instead of flickering.
float dust(float3 q, float cells, float size, float px, float t) {
    float3 g = q * cells;
    float3 b = floor(g - 0.5);
    float sum = 0.0;
    for (int i = 0; i < 8; i++) {
        float3 c = b + float3(i & 1, (i >> 1) & 1, i >> 2);
        float3 h = hash3(c);
        float3 d = g - (c + 0.15 + 0.7 * h);
        float r = size * (0.45 + 1.1 * h.x * h.y);
        float w = max(r, px * cells);
        float twinkle = 0.7 + 0.3 * sin(t * (0.8 + 1.6 * h.z) + h.x * 40.0);
        sum += exp(-dot(d, d) / (w * w)) * (r * r) / (w * w) * twinkle * (0.35 + 0.9 * h.y);
    }
    return sum;
}

/// Thin bright threads: where warped noise crosses zero.
float threads(float3 q, float t, float width) {
    float3 w = q + 0.35 * float3(noise(q * 1.7 + t * 0.10), noise(q * 1.7 + 9.2 - t * 0.08), noise(q * 1.7 + 4.4)) - 0.17;
    float a = exp(-abs(noise(w * 2.6 + float3(0, t * 0.05, 0)) - 0.5) / width);
    float b = exp(-abs(noise(w * 5.1 + 3.0) - 0.5) / (width * 0.8));
    return a * (0.35 + 0.65 * noise(q * 3.0 + 11.0)) + 0.35 * b * noise(q * 2.0 + 5.0);
}

} // namespace

/// `active` = listening, thinking, speaking, working; `rest` = stopped, offline. Each 0...1, so states blend.
[[ stitchable ]] half4 kratosOrb(float2 position, half4 color, float2 size, float t, float spin, float level,
                                 half4 tint, float4 active, float2 rest) {
    float3 accent = float3(tint.rgb);
    float extent = min(size.x, size.y) * 0.5;
    float2 uv = (position - size * 0.5) / extent;
    uv.y = -uv.y;
    float d0 = length(uv);
    if (d0 >= 1.0) { return half4(0.0h); }

    float listen = active.x, think = active.y, speak = active.z, work = active.w;
    float stopped = rest.x, offline = rest.y;
    float live = (1.0 - stopped) * (1.0 - offline);
    float angle = atan2(uv.y, uv.x);
    float2 dir = uv / max(d0, 1e-4);

    float R = 0.66 * (1.0 + 0.012 * sin(t * 1.1) * live + 0.05 * listen * level + 0.03 * speak * level) * (1.0 - 0.42 * stopped);
    // Listening: the shell itself ripples with the voice.
    R *= 1.0 + listen * (0.010 + 0.050 * level)
        * (sin(angle * 7.0 + t * 3.1) * 0.40 + sin(angle * 12.0 - t * 4.3) * 0.36 + sin(angle * 19.0 + t * 5.7) * 0.24);
    float r = d0 / R;

    float rimNoise = 0.10 + 0.95 * smoothstep(0.30, 0.72, fbm(float3(dir * 2.6, t * 0.16))) + 0.35 * speak;
    float3 hollow = mix(accent, float3(0.62), 0.55)
        * (exp(-sq((r - 0.985) / 0.012)) * (0.55 + 0.45 * rimNoise) + 0.16 * exp(-abs(r - 0.985) / 0.06)) * 0.62;
    float edge = 1.0 - smoothstep(0.86, 1.0, d0);
    if (offline > 0.995) {
        float3 c = 1.0 - exp(-hollow * edge * 1.35);
        return half4(half3(c), half(max(c.r, max(c.g, c.b))));
    }

    float px = 1.0 / (extent * R);
    float body = 0.0, heat = 0.0;
    if (r < 1.0) {
        float z = sqrt(1.0 - r * r);
        float3 n = float3(uv / R, z);
        for (int side = 0; side < 2; side++) {
            float3 s = side == 0 ? n : float3(n.xy, -n.z);
            float near = side == 0 ? 1.0 : 0.30;
            float3 q = turnY(tiltX(s, 0.36), spin);
            float clump = smoothstep(0.34, 0.62, fbm(q * 2.9 + float3(0, t * 0.03, 0)));
            float limb = mix(0.55, 1.0, pow(max(1.0 - abs(s.z), 0.0), 1.5)) * (1.0 - smoothstep(0.86, 1.0, r) * 0.55);
            float fine = 0.9 * dust(q, 17.0, 0.17, px, t) + 1.1 * dust(q * 1.01 + 5.0, 30.0, 0.24, px, t + 3.0)
                + 1.2 * dust(q * 1.02 + 9.0, 46.0, 0.30, px, t + 6.0);
            float line = threads(q, t, 0.030 + 0.012 * work);
            body += near * (fine * (0.16 + 1.9 * clump) * limb + line * 0.40 * (0.15 + 0.85 * clump));
            heat += near * (fine * fine * clump * 0.10 + line * line * 0.5);
        }
        float smoke = fbm(turnY(tiltX(n, 0.36), spin * 0.8) * 1.9 + 2.0);
        body += (0.03 + 0.24 * smoothstep(0.40, 0.72, smoke)) * (0.35 + 0.65 * pow(max(1.0 - z, 0.0), 1.2));
    }

    // The rim: rough, uneven light that pulses with speech.
    float rough = (fbm(float3(dir * 7.0, t * 0.22)) - 0.5) * 0.050 + (noise(float3(dir * 26.0, t * 0.4)) - 0.5) * 0.022;
    float rim = (exp(-sq((r - 0.975 - rough) / (0.020 + 0.012 * speak))) + 0.35 * exp(-abs(r - 0.965 - rough) / 0.045)) * rimNoise;
    body += rim * (0.62 + 0.75 * speak * (0.35 + level) + 0.45 * listen);
    heat += rim * speak * (0.25 + 0.6 * level);

    // Dust and short flames leaving the edge.
    if (r > 0.97) {
        float out = r - 0.97;
        float lick = fbm(float3(dir * 5.0, t * 0.35)) * 0.6 + 0.4 * fbm(float3(dir * 13.0, t * 0.5 + 4.0));
        float reach = 0.055 + 0.20 * lick * lick + 0.05 * speak * level;
        float needle = pow(noise(float3(dir * 34.0, t * 0.7)), 3.0) * 1.35;
        body += exp(-out / reach * 1.5) * (smoothstep(0.30, 0.8, lick) * 0.6 + needle) * 0.55;
        body += dust(float3(dir * r, t * 0.02) - float3(dir * t * 0.012, 0.0), 30.0, 0.22, px, t) * 3.0 * exp(-out * 8.0) * (0.3 + lick);
    }

    // Three slow filament arcs. Thinking pulls them inward and faster.
    float arcs = 0.0;
    for (int k = 0; k < 3; k++) {
        float f = float(k);
        float at = mix(0.80 - 0.17 * f, 0.52 - 0.13 * f, think) * (1.0 + 0.03 * sin(t * 0.7 + f * 2.0));
        float head = spin * (0.8 + 0.4 * f) * (k == 1 ? -1.0 : 1.0) + f * 2.2 + 0.7;
        float da = wrap(angle - head + 3.14159265) - 3.14159265;
        float span = mix(0.95, 1.5, think);
        float away = abs(r - at - 0.05 * sin(da * 2.3 + t * 0.5 + f) - 0.10 * think * da / span);
        float w = 0.010 + 0.006 * think;
        float fade = 1.0 - smoothstep(0.0, span, abs(da));
        arcs += (exp(-sq(away / w)) + 0.22 * exp(-away / 0.05)) * fade * fade * (0.75 - 0.15 * f);
    }
    arcs *= 0.55 + think + 0.25 * listen;
    body += arcs;
    heat += arcs * 0.35;

    // Working: one bright arc travels around the shell.
    if (work > 0.001) {
        float behind = wrap(t * 1.5 + angle + 3.14159265);
        float fade = pow(max(1.0 - behind / 6.28318531, 0.0), 3.2);
        float away = r - 1.13;
        float tail = exp(-sq(away / (0.014 + 0.008 * fade))) * fade;
        float tip = exp(-sq(length(float2(away, min(behind, 6.28318531 - behind) * 1.13)) / 0.040));
        body += work * (tail * 1.3 + tip * 1.2 + 0.18 * exp(-abs(away) / 0.05) * fade);
        heat += work * (tail * 0.7 + tip * 1.4);
    }

    // The heart.
    float c1 = exp(-r * r / 0.012), c2 = exp(-r * r / 0.075), c3 = exp(-r * r / 0.32);
    float gain = 0.62 + 0.35 * listen * level + 0.45 * think + 0.5 * speak * (0.3 + level) + 0.2 * work;
    body += (c1 * 1.1 + c2 * 0.46 + c3 * 0.10) * gain;
    heat += (c1 * 1.6 + c2 * 0.28) * gain;

    float halo = exp(-max(d0 - R * 0.9, 0.0) * 5.2) * 0.20 * (1.0 + (0.6 * listen + 0.5 * speak) * level)
        * mix(0.25, 1.0, smoothstep(0.55, 1.0, r));

    float3 c = mix(accent * accent * 0.75, accent, smoothstep(0.0, 0.55, body)) * body
        + mix(accent, float3(1.0), 0.62) * heat + accent * halo;
    c *= mix(1.0, 0.42, stopped);
    c = mix(c, hollow, offline) * edge;
    c = 1.0 - exp(-c * 1.35);
    return half4(half3(c), half(max(c.r, max(c.g, c.b))));
}
