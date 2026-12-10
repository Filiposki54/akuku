# Third-party software

The program itself is under the [MIT license](LICENSE). The Windows package also contains:

| What | License | Source |
| --- | --- | --- |
| FFmpeg: `avcodec-63.dll`, `avutil-61.dll`, `swresample-7.dll` (unmodified, from scrcpy 5.0.1) | LGPL 2.1 or later | [scrcpy build scripts](https://github.com/Genymobile/scrcpy/tree/v5.0.1/app/deps), [FFmpeg](https://ffmpeg.org/download.html) |
| FFmpeg: `swscale-10.dll` (unmodified, n9.0.2-39-g7adfbe40dc) | LGPL 3 or later | [build scripts](https://github.com/FFmpeg-Builds/FFmpeg-Builds/tree/autobuild-2026-10-31-12-59), [FFmpeg commit](https://github.com/FFmpeg/FFmpeg/commit/7adfbe40dc) |
| `scrcpy-server` 5.0.1 (unmodified) | Apache 2.0 | [scrcpy](https://github.com/Genymobile/scrcpy/tree/v5.0.1) |
| `scrcpy.exe` 5.0.1 (unmodified) | Apache 2.0 | [scrcpy](https://github.com/Genymobile/scrcpy/tree/v5.0.1) |
| `adb.exe`, `AdbWinApi.dll`, `AdbWinUsbApi.dll` (unmodified, Android platform-tools 37.0.1, from scrcpy 5.0.1) | Apache 2.0 | [Android Open Source Project](https://android.googlesource.com/platform/packages/modules/adb/) |
| FFmpeg: `avformat-63.dll` (unmodified, from scrcpy 5.0.1) | LGPL 2.1 or later | [scrcpy build scripts](https://github.com/Genymobile/scrcpy/tree/v5.0.1/app/deps), [FFmpeg](https://ffmpeg.org/download.html) |
| `SDL3.dll` (unmodified, from scrcpy 5.0.1) | zlib | [SDL](https://github.com/libsdl-org/SDL) |
| `libusb-1.0.dll` (unmodified, from scrcpy 5.0.1) | LGPL 2.1 or later | [libusb](https://github.com/libusb/libusb) |
| Inter Regular, Bold, ExtraBold (subsets, built into the program) | SIL OFL 1.1 | [Inter](https://github.com/google/fonts/tree/main/ofl/inter) |
| Dela Gothic One (subsets, built into the program) | SIL OFL 1.1 | [Dela Gothic One](https://github.com/google/fonts/tree/main/ofl/delagothicone) |
| DM Mono Regular (subset, built into the program) | SIL OFL 1.1 | [DM Mono](https://github.com/google/fonts/tree/main/ofl/dmmono) |
| Noto Sans JP Bold (subset, built into the program) | SIL OFL 1.1 | [Noto Sans JP](https://github.com/google/fonts/tree/main/ofl/notosansjp) |
| Rust libraries (built into the program) | MIT, Apache 2.0, BSD, ISC, MPL-2.0, Unlicense, WTFPL and similar | listed in `licenses/RUST-LIBRARIES.txt` |

The Linux package (`akuku-linux-x64.tar.gz`) contains `libavcodec`, `libavutil`, `libswscale` and
`libswresample` from the same FFmpeg-Builds release (n9.0.2-39-g7adfbe40dc, LGPL, unmodified) in its
`lib` folder.

The FFmpeg libraries are separate files (DLL or `.so`), so you can replace them with your own builds.
Full license texts are in the `licenses` folder. The program is not affiliated with any of these projects.

Each font is subset to the glyphs Akuku
draws; `scripts/brand-fonts.sh` rebuilds them from google/fonts at a pinned commit.
