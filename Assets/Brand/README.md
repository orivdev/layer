# Oriv Layer Brand Assets

Visual identity for **Oriv Layer**, designed as part of the [Oriv](https://oriv.dev) macOS app family alongside Oriv Browser and Oriv Pulse.

## Family alignment

| App | Geometry | Light seed | Dark seed |
|---|---|---|---|
| **Oriv Browser** | Two interwoven loops, 66-unit stroke | `#652A3A` (Plum) | `#381925` |
| **Oriv Pulse** | Half-turn waveform & return, 76-unit closed outline | `#285457` (Teal) | `#2D5C60` |
| **Oriv Layer** | Two half-turn stacked ribbons with staggered underpasses, 66-unit closed outlines | `#374B74` (Slate Blue) | `#405986` |

- Mark colour: warm porcelain `#FFF7ED` on an unmasked `1024 × 1024` canvas.
- macOS 26 Liquid Glass styling: system gradient, neutral shadow `0.10`, translucency `0.06`.
- Menu-bar template: `18 × 16 pt`, black on transparent, with wider cuts and heavier strands (`NSImage.isTemplate = true`).

## Files

- `AppIcon.icon/` — Native macOS 26 Icon Composer package (open directly in Icon Composer / Xcode).
- `OrivLayer-Mark.svg` — Unmasked vector master mark.
- `OrivLayer-MenuBar-Template.svg` — Menu-bar status item template vector (`18 × 16 pt`).
- `OrivLayer-Light.svg` & `OrivLayer-Dark.svg` — Portable vector studies for web/docs use.
- `previews/` — Native macOS 26 Icon Composer PNG renders (`Light`, `Dark` at `1024`, `64`, `32`, `16 px` + `1×`/`2×` menu-bar proofs).
