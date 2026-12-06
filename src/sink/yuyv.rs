pub struct Yuyv;

impl Yuyv {
    pub fn convert(pixels: &[u32], yuyv: &mut [u8]) {
        let parts = if pixels.len() > 1920 * 1080 { 4 } else { 1 };
        if parts == 1 {
            Self::convert_part(pixels, yuyv);
            return;
        }
        let chunk = pixels.len().div_ceil(parts).next_multiple_of(2);
        std::thread::scope(|scope| {
            for (px, out) in pixels.chunks(chunk).zip(yuyv.chunks_mut(chunk * 2)) {
                scope.spawn(move || Self::convert_part(px, out));
            }
        });
    }

    fn convert_part(pixels: &[u32], yuyv: &mut [u8]) {
        for (pair, out) in pixels
            .as_chunks::<2>()
            .0
            .iter()
            .zip(yuyv.as_chunks_mut::<4>().0)
        {
            let split = |p: u32| {
                (
                    (p >> 16 & 255) as i32,
                    (p >> 8 & 255) as i32,
                    (p & 255) as i32,
                )
            };
            let (r0, g0, b0) = split(pair[0]);
            let (r1, g1, b1) = split(pair[1]);
            let y = |r: i32, g: i32, b: i32| (((66 * r + 129 * g + 25 * b + 128) >> 8) + 16) as u8;
            let (r, g, b) = ((r0 + r1) / 2, (g0 + g1) / 2, (b0 + b1) / 2);
            out[0] = y(r0, g0, b0);
            out[1] = (((-38 * r - 74 * g + 112 * b + 128) >> 8) + 128) as u8;
            out[2] = y(r1, g1, b1);
            out[3] = (((112 * r - 94 * g - 18 * b + 128) >> 8) + 128) as u8;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_black_white_and_empty() {
        let mut empty = [];
        Yuyv::convert(&[], &mut empty);

        let mut out = [0u8; 8];
        Yuyv::convert(
            &[0x0000_0000, 0x0000_0000, 0x00ff_ffff, 0x00ff_ffff],
            &mut out,
        );
        assert_eq!(out, [16, 128, 16, 128, 235, 128, 235, 128]);
    }

    #[test]
    fn converts_primary_colors() {
        let mut out = [0u8; 12];
        Yuyv::convert(
            &[
                0x00ff_0000,
                0x00ff_0000,
                0x0000_ff00,
                0x0000_ff00,
                0x0000_00ff,
                0x0000_00ff,
            ],
            &mut out,
        );
        assert_eq!(&out[0..4], &[82, 90, 82, 240]);
        assert_eq!(&out[4..8], &[144, 54, 144, 34]);
        assert_eq!(&out[8..12], &[41, 240, 41, 110]);
    }

    #[test]
    fn multithreaded_large_buffer_matches_single_part() {
        let len = 1920 * 1080 + 4;
        let pixels: Vec<u32> = (0..len as u32)
            .map(|i| (i * 0x01_03_07) & 0x00ff_ffff)
            .collect();
        let mut multi = vec![0u8; len * 2];
        let mut single = vec![0u8; len * 2];
        Yuyv::convert(&pixels, &mut multi);
        Yuyv::convert_part(&pixels, &mut single);
        assert_eq!(multi, single);
    }
}
