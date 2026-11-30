pub struct Yuyv;

impl Yuyv {
    pub fn convert(pixels: &[u32], yuyv: &mut [u8]) {
        let parts = if pixels.len() > 1920 * 1080 { 4 } else { 1 };
        let chunk = pixels.len().div_ceil(parts).next_multiple_of(2);
        std::thread::scope(|scope| {
            for (px, out) in pixels.chunks(chunk).zip(yuyv.chunks_mut(chunk * 2)) {
                scope.spawn(move || Self::convert_part(px, out));
            }
        });
    }

    fn convert_part(pixels: &[u32], yuyv: &mut [u8]) {
        for (pair, out) in pixels.as_chunks::<2>().0.iter().zip(yuyv.as_chunks_mut::<4>().0) {
            let split = |p: u32| ((p >> 16 & 255) as i32, (p >> 8 & 255) as i32, (p & 255) as i32);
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
