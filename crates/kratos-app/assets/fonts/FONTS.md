# Embedded HUD fonts

All three faces are licensed under the SIL Open Font License 1.1 (see `OFL.txt`; none declares a
Reserved Font Name). They are modified subsets built for the KRATOS HUD text renderer
(`crates/kratos-app/src/hud/text.rs`), which embeds them with `include_bytes!`.

| File | Role | Source | Version |
|---|---|---|---|
| `ChakraPetch-SemiBold-kratos.ttf` | `FontFace::Display` — wide technical caps, labels | google/fonts `ofl/chakrapetch/ChakraPetch-SemiBold.ttf` (upstream https://github.com/googlefonts/Chakra-Petch @ 6176529) | 1.000 |
| `Inter-Medium-kratos.ttf` | `FontFace::Body` — UI text, captions | google/fonts `ofl/inter/Inter[opsz,wght].ttf` instanced at `opsz=14, wght=500` (upstream https://github.com/rsms/inter, 4.001 @ 66647c0) | 4.001 |
| `JetBrainsMono-Medium-kratos.ttf` | `FontFace::Mono` — telemetry digits, code | google/fonts `ofl/jetbrainsmono/JetBrainsMono[wght].ttf` instanced at `wght=500` (upstream https://github.com/JetBrains/JetBrainsMono @ 1937130) | 2.211 |

Modifications (fontTools 4.67):
- variable fonts instanced to static weights (fontdue has no variation support);
- subset to Basic Latin, Latin-1, General Punctuation and the HUD symbols
  `• · ▲ ▼ ● ○ ◆ → ← ↑ ↓ ° % ⏻ ✓ ✕ …` (plus `▶ ◀ ■ □ ↔ ≈ ≤ ≥ ∞ − ₹ € ™ ★` where the face has them);
- symbols missing from a face were copied from another of these faces, scaled per em
  (Display: `● ○ ✓ µ` from Inter, `⏻ ✕` from JetBrains Mono; Body: `⏻ ✕` from JetBrains Mono;
  Mono: `○ ✓` from Inter, centred in the 600-unit cell);
- GPOS `kern` pair adjustments flattened into a legacy `kern` format-0 table (fontdue reads only
  `kern`); pairs below 0.6 % of the em are dropped (Display 3 224 pairs, Body 6 628 pairs, Mono is
  monospaced and has none). Checked against HarfBuzz shaping of the instanced originals;
- hinting, GSUB/GPOS/GDEF, glyph names and unused name records removed; the version string
  carries a "KRATOS HUD subset" suffix. Family names are unchanged.
