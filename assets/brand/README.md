# Akuku brand assets

Hand-written SVG masters and the raster files generated from them. The app icon and tray
glyph are part of the Akuku brand and are licensed under the MIT license, like the rest
of this repository (see [LICENSE](../../LICENSE)).

## App icon (viewBox 0 0 1024 1024)

| File | Purpose |
| --- | --- |
| `icon.svg` | Single 1024 master: yellow tile, ink lens with pupil and highlight peeking from under the yellow "eyelid", red live dot. |
| `icon-inverted.svg` | For yellow backgrounds: ink tile and eyelid, yellow lens, ink highlight, red live dot. |

## Tray icons (viewBox 0 0 24 24)

| File | Purpose |
| --- | --- |
| `tray-black.svg` | Tray glyph for light panels. |
| `tray-white.svg` | Tray glyph for dark panels. |
| `tray-black-live.svg` | Light-panel tray glyph with the red live dot. |
| `tray-white-live.svg` | Dark-panel tray glyph with the red live dot. |

## Raster files

`png/icon-{16,24,32,48,64,128,256,512,1024}.png`, `icon-64.rgba`, `tray/tray-{white,black}{,-live}-{16,20,22,24,28,32,40,48,64}.rgba`,
`akuku.ico` (16, 24, 32, 48, 64, 256), and `site/icon-{32,256}.png` are generated from `icon.svg` and the tray SVGs — do not edit them by hand; re-run `scripts/brand-icons.sh` after changing any SVG.

## Regenerating

```
scripts/brand-icons.sh
```

The script needs `rsvg-convert` (librsvg) and ImageMagick (`magick`) and fails with a clear
message if either is missing. It renders the PNGs with `rsvg-convert` and builds `akuku.ico`
with `magick`, stripping PNG date chunks (`-define png:exclude-chunks=date,time`,
`+set date:create +set date:modify`) so the output is byte-for-byte reproducible.
