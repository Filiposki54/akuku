#!/usr/bin/env bash
# Regenerate the Akuku brand raster assets from the hand-written SVGs in assets/brand/.
# Requires rsvg-convert (librsvg) and ImageMagick (magick).
set -euo pipefail

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
brand_dir="$repo_root/assets/brand"
png_dir="$brand_dir/png"

for tool in rsvg-convert magick; do
    if ! command -v "$tool" >/dev/null 2>&1; then
        echo "error: '$tool' not found. Install it first:" >&2
        case "$tool" in
            rsvg-convert) echo "  Debian/Ubuntu: sudo apt install librsvg2-bin" >&2 ;;
            magick)       echo "  Debian/Ubuntu: sudo apt install imagemagick" >&2 ;;
        esac
        exit 1
    fi
done

mkdir -p "$png_dir"

# Pick the source SVG that reads best at each raster size.
source_for() {
    case "$1" in
        16)        echo "icon-16.svg" ;;
        24|32)     echo "icon-32.svg" ;;
        48|64)     echo "icon-64.svg" ;;
        *)         echo "icon.svg" ;;
    esac
}

# Render one PNG, stripping date chunks so the output is byte-reproducible.
render_png() {
    local size="$1"
    local src
    src="$brand_dir/$(source_for "$size")"
    local out="$png_dir/icon-$size.png"
    rsvg-convert --width "$size" --height "$size" "$src" \
        | magick png:- -define png:exclude-chunks=date,time +set date:create +set date:modify "png:$out"
    echo "rendered $out (from $src)"
}

for size in 16 24 32 48 64 128 256 512 1024; do
    render_png "$size"
done

# Raw RGBA of the 64 px icon: the preview window embeds it with include_bytes!, because winit's
# Icon::from_rgba takes pixels and the app has no PNG decoder.
magick "$png_dir/icon-64.png" -depth 8 "rgba:$brand_dir/icon-64.rgba"
echo "rendered $brand_dir/icon-64.rgba (64x64 straight RGBA)"

# Pre-rasterized straight RGBA tray icons embedded by src/tray/mod.rs with include_bytes!.
tray_dir="$brand_dir/tray"
mkdir -p "$tray_dir"
for variant in tray-white tray-white-live tray-black tray-black-live; do
    for size in 16 20 22 24 28 32 40 48 64; do
        out="$tray_dir/$variant-$size.rgba"
        rsvg-convert --width "$size" --height "$size" "$brand_dir/$variant.svg" \
            | magick png:- -depth 8 "rgba:$out"
        echo "rendered $out (${size}x${size} straight RGBA)"
    done
done

# Multi-size Windows icon from the rendered PNGs.
magick \
    "$png_dir/icon-16.png" \
    "$png_dir/icon-24.png" \
    "$png_dir/icon-32.png" \
    "$png_dir/icon-48.png" \
    "$png_dir/icon-64.png" \
    "$png_dir/icon-256.png" \
    -define png:exclude-chunks=date,time +set date:create +set date:modify \
    "$brand_dir/akuku.ico"
echo "rendered $brand_dir/akuku.ico (16, 24, 32, 48, 64, 256)"
