//! Turns a face into a 128-number embedding (MobileFaceNet), so the name tag can tell the owner's
//! face from others. The model is built into the program and runs through tract; it is loaded only
//! while a face is remembered or being learned.

use std::sync::Arc;

use tract_tflite::prelude::*;

const EMBEDDER: &[u8] = include_bytes!("../assets/models/mobile_facenet.tflite");

/// The embedder's input is a 112 x 112 aligned face.
const CROP: usize = 112;
pub const DIM: usize = 128;

/// Where eyes, nose and mouth land in the 112 x 112 crop the embedder was trained on (the
/// ArcFace template, with the two mouth corners averaged into one point).
const TEMPLATE: [(f32, f32); 4] = [
    (38.2946, 51.6963),
    (73.5318, 51.5014),
    (56.0252, 71.7366),
    (56.1396, 92.2848),
];

/// An RGB24 picture, rows packed.
pub struct Rgb {
    pub w: usize,
    pub h: usize,
    pub data: Vec<u8>,
}

impl Rgb {
    fn at(&self, x: usize, y: usize, c: usize) -> f32 {
        f32::from(self.data[(y * self.w + x) * 3 + c])
    }

    /// Bilinear sample; outside the picture is black.
    fn sample(&self, x: f32, y: f32, c: usize) -> f32 {
        if x < 0.0 || y < 0.0 || x > (self.w - 1) as f32 || y > (self.h - 1) as f32 {
            return 0.0;
        }
        let (x0, y0) = (x.floor() as usize, y.floor() as usize);
        let (x1, y1) = ((x0 + 1).min(self.w - 1), (y0 + 1).min(self.h - 1));
        let (fx, fy) = (x - x0 as f32, y - y0 as f32);
        let top = self.at(x0, y0, c) * (1.0 - fx) + self.at(x1, y0, c) * fx;
        let bottom = self.at(x0, y1, c) * (1.0 - fx) + self.at(x1, y1, c) * fx;
        top * (1.0 - fy) + bottom * fy
    }
}

/// A face's eyes (the one on the left of the picture first), nose tip and mouth, in picture
/// pixels, as the face finder (`framing.rs`) gives them.
pub type Points = [(f32, f32); 4];

type Plan = Arc<TypedRunnableModel>;

pub type Embedding = [f32; DIM];

pub struct Embedder {
    plan: Plan,
}

impl Embedder {
    pub fn load() -> TractResult<Self> {
        let plan = tract_tflite::tflite()
            .model_for_read(&mut &EMBEDDER[..])?
            .into_optimized()?
            .into_runnable()?;
        Ok(Embedder { plan })
    }

    /// The face cut out of the picture and turned so its eyes, nose and mouth sit where the
    /// template has them: a least-squares similarity (scale, turn, shift), as complex numbers.
    fn align(pic: &Rgb, points: &Points) -> tract_ndarray::Array4<f32> {
        let n = points.len() as f32;
        let mean = |pts: &mut dyn Iterator<Item = (f32, f32)>| {
            let (sx, sy) = pts.fold((0.0, 0.0), |(a, b), (x, y)| (a + x, b + y));
            (sx / n, sy / n)
        };
        let zc = mean(&mut points.iter().copied());
        let wc = mean(&mut TEMPLATE.iter().copied());
        // a = sum((w - wc) * conj(z - zc)) / sum(|z - zc|^2)
        let (mut re, mut im, mut norm) = (0.0, 0.0, 0.0);
        for (z, w) in points.iter().zip(TEMPLATE) {
            let (zx, zy) = (z.0 - zc.0, z.1 - zc.1);
            let (wx, wy) = (w.0 - wc.0, w.1 - wc.1);
            re += wx * zx + wy * zy;
            im += wy * zx - wx * zy;
            norm += zx * zx + zy * zy;
        }
        let (ar, ai) = (re / norm.max(1e-6), im / norm.max(1e-6));
        let mag = (ar * ar + ai * ai).max(1e-12);
        tract_ndarray::Array4::from_shape_fn((1, 3, CROP, CROP), |(_, c, y, x)| {
            // z = (w - wc) / a + zc
            let (dx, dy) = (x as f32 - wc.0, y as f32 - wc.1);
            let sx = (dx * ar + dy * ai) / mag + zc.0;
            let sy = (dy * ar - dx * ai) / mag + zc.1;
            pic.sample(sx, sy, c) / 255.0
        })
    }

    /// Embeds two faces per run, because the model takes a pair. Each result has length 1.
    pub fn embed(&self, pic: &Rgb, faces: &[Points]) -> TractResult<Vec<Embedding>> {
        let mut all = Vec::with_capacity(faces.len());
        for pair in faces.chunks(2) {
            let first = Self::align(pic, &pair[0]);
            let second = pair
                .get(1)
                .map_or_else(|| first.clone(), |f| Self::align(pic, f));
            let out = self.plan.run(tvec!(
                Tensor::from(first).into(),
                Tensor::from(second).into()
            ))?;
            let view = out[0].to_plain_array_view::<f32>()?;
            let flat = view.as_slice().unwrap_or_default();
            for row in flat.chunks(DIM).take(pair.len()) {
                let mut e = [0.0; DIM];
                e.copy_from_slice(row);
                all.push(Self::normalized(e));
            }
        }
        Ok(all)
    }

    pub fn normalized(mut e: Embedding) -> Embedding {
        let len = e.iter().map(|v| v * v).sum::<f32>().sqrt().max(1e-12);
        e.iter_mut().for_each(|v| *v /= len);
        e
    }

    pub fn similarity(a: &Embedding, b: &Embedding) -> f32 {
        a.iter().zip(b).map(|(x, y)| x * y).sum()
    }
}
