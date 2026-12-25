# icons — raster derivatives

Source-of-truth vector marks live in `assets/brand/`:

- `assets/brand/skarn-mark.svg` — full 3-plane beveled Split Hexagonal Mineral Monolith (32–256px)
- `assets/brand/skarn-mark-16.svg` — optical simplified small mark (16–24px)
- `assets/brand/skarn-wordmark-dark.svg` / `skarn-wordmark-light.svg` — horizontal lockups

Generated raster files (committed; regenerate after any brand SVG change):

- `assets/icons/skarn.ico` — multi-resolution Windows icon (`16, 24, 32, 48, 64, 128, 256` px), used by `installer/skarn.iss`
- `apps/skarn-gpui/assets/icons/icon.ico` — embedded Windows exe resource (`apps/skarn-gpui/build.rs`)
- `apps/skarn-gpui/assets/icons/32x32.png`, `128x128.png`, `icon.png`
- `assets/icons/wizard_large.bmp`, `assets/icons/wizard_small.bmp` — Inno Setup wizard art

## Regeneration

```powershell
python assets/icons/generate_icons.py
```

Inside the GPUI app itself, UI chrome uses native vector icons (`apps/skarn-gpui/src/ui/icons.rs`) and the pure-GPUI Cleavage Shear indicator (`apps/skarn-gpui/src/ui/primitives.rs`).
