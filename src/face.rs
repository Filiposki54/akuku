//! Finds faces in a picture (BlazeFace short range) and, for the owner experiment, turns a face
//! into a 128-number embedding (MobileFaceNet). Both models are built into the program and run
//! through tract. Nothing is loaded until the name tag is switched on.

use std::sync::Arc;

use tract_tflite::prelude::*;

const DETECTOR: &[u8] = include_bytes!("../assets/models/blaze_face_short_range.tflite");
const EMBEDDER: &[u8] = include_bytes!("../assets/models/mobile_facenet.tflite");

/// The detector's input is a 128 x 128 square.
const SIDE: usize = 128;
const MIN_SCORE: f32 = 0.5;
const NMS_IOU: f32 = 0.3;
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

    /// Mean of the source pixels under one output pixel, for shrinking without aliasing.
    fn area(&self, x0: f32, y0: f32, step: f32, c: usize) -> f32 {
        let n = step.ceil().max(1.0) as usize;
        let mut sum = 0.0;
        for j in 0..n {
            for i in 0..n {
                let (x, y) = (
                    x0 + i as f32 * step / n as f32,
                    y0 + j as f32 * step / n as f32,
                );
                sum += self.at(
                    (x as usize).min(self.w - 1),
                    (y as usize).min(self.h - 1),
                    c,
                );
            }
        }
        sum / (n * n) as f32
    }
}

/// One face, in picture pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Face {
    pub score: f32,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    /// The eye on the left of the picture, the eye on the right, the nose tip and the mouth.
    pub points: [(f32, f32); 4],
}

impl Face {
    pub fn area(&self) -> f32 {
        self.w * self.h
    }

    pub fn iou(&self, other: &Face) -> f32 {
        let ix = (self.x + self.w).min(other.x + other.w) - self.x.max(other.x);
        let iy = (self.y + self.h).min(other.y + other.h) - self.y.max(other.y);
        if ix <= 0.0 || iy <= 0.0 {
            return 0.0;
        }
        let inter = ix * iy;
        inter / (self.area() + other.area() - inter)
    }
}

type Plan = Arc<TypedRunnableModel>;

pub struct Detector {
    plan: Plan,
    anchors: Vec<(f32, f32)>,
}

impl Detector {
    pub fn load() -> TractResult<Self> {
        let plan = tract_tflite::tflite()
            .model_for_read(&mut &DETECTOR[..])?
            .into_optimized()?
            .into_runnable()?;
        Ok(Detector {
            plan,
            anchors: Self::anchors(),
        })
    }

    /// The SSD anchors of the short-range model: two per cell on the 16 x 16 grid, six per
    /// cell on the 8 x 8 grid, 896 in all.
    fn anchors() -> Vec<(f32, f32)> {
        let mut anchors = Vec::with_capacity(896);
        for (grid, per_cell) in [(16usize, 2usize), (8, 6)] {
            for y in 0..grid {
                for x in 0..grid {
                    let centre = (
                        (x as f32 + 0.5) / grid as f32,
                        (y as f32 + 0.5) / grid as f32,
                    );
                    anchors.extend(std::iter::repeat_n(centre, per_cell));
                }
            }
        }
        anchors
    }

    /// Finds the faces, most confident first.
    pub fn detect(&self, pic: &Rgb) -> TractResult<Vec<Face>> {
        // Letterbox: the whole picture, shrunk to fit the square and centred in it.
        let scale = pic.w.max(pic.h) as f32 / SIDE as f32;
        let (ox, oy) = (
            (SIDE as f32 - pic.w as f32 / scale) / 2.0,
            (SIDE as f32 - pic.h as f32 / scale) / 2.0,
        );
        let input = tract_ndarray::Array4::from_shape_fn((1, SIDE, SIDE, 3), |(_, y, x, c)| {
            let (sx, sy) = ((x as f32 - ox) * scale, (y as f32 - oy) * scale);
            if sx < 0.0 || sy < 0.0 || sx >= pic.w as f32 || sy >= pic.h as f32 {
                return -1.0;
            }
            pic.area(sx, sy, scale, c) / 127.5 - 1.0
        });
        let out = self.plan.run(tvec!(Tensor::from(input).into()))?;
        let (mut boxes, mut scores) = (None, None);
        for t in &out {
            let view = t.to_plain_array_view::<f32>()?;
            match view.shape().last() {
                Some(16) => boxes = Some(view.as_slice().unwrap_or_default().to_vec()),
                Some(1) => scores = Some(view.as_slice().unwrap_or_default().to_vec()),
                _ => {}
            }
        }
        let (Some(boxes), Some(scores)) = (boxes, scores) else {
            return Err(TractError::msg("unexpected detector outputs"));
        };
        let mut found = Vec::new();
        for (i, &(ax, ay)) in self.anchors.iter().enumerate() {
            let score = 1.0 / (1.0 + (-scores[i].clamp(-100.0, 100.0)).exp());
            if score < MIN_SCORE {
                continue;
            }
            let r = &boxes[i * 16..][..16];
            let s = SIDE as f32;
            // From the square, in units of its side, back to picture pixels.
            let back = |u: f32, v: f32| ((u * s - ox) * scale, (v * s - oy) * scale);
            let (cx, cy) = (r[0] / s + ax, r[1] / s + ay);
            let (w, h) = (r[2] / s, r[3] / s);
            let (x, y) = back(cx - w / 2.0, cy - h / 2.0);
            let point = |k: usize| back(r[4 + 2 * k] / s + ax, r[5 + 2 * k] / s + ay);
            found.push(Face {
                score,
                x,
                y,
                w: w * s * scale,
                h: h * s * scale,
                points: [point(0), point(1), point(2), point(3)],
            });
        }
        Ok(Self::suppress(found))
    }

    /// Weighted non-maximum suppression, as MediaPipe does it: overlapping boxes are averaged
    /// by score instead of thrown away, which keeps the box steadier between frames.
    fn suppress(mut faces: Vec<Face>) -> Vec<Face> {
        // A box with no area overlaps nothing, not even itself, and would never be removed.
        faces.retain(|f| f.w > 0.0 && f.h > 0.0);
        faces.sort_by(|a, b| b.score.total_cmp(&a.score));
        let mut kept = Vec::new();
        while !faces.is_empty() {
            let best = faces.remove(0);
            let (mut same, rest): (Vec<Face>, Vec<Face>) =
                faces.into_iter().partition(|f| f.iou(&best) > NMS_IOU);
            same.push(best);
            faces = rest;
            let total: f32 = same.iter().map(|f| f.score).sum();
            let avg = |get: &dyn Fn(&Face) -> f32| {
                same.iter().map(|f| get(f) * f.score).sum::<f32>() / total
            };
            let mut merged = best;
            merged.x = avg(&|f| f.x);
            merged.y = avg(&|f| f.y);
            merged.w = avg(&|f| f.w);
            merged.h = avg(&|f| f.h);
            for k in 0..4 {
                merged.points[k] = (avg(&|f| f.points[k].0), avg(&|f| f.points[k].1));
            }
            kept.push(merged);
        }
        kept
    }
}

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
    fn align(pic: &Rgb, face: &Face) -> tract_ndarray::Array4<f32> {
        let n = face.points.len() as f32;
        let mean = |pts: &mut dyn Iterator<Item = (f32, f32)>| {
            let (sx, sy) = pts.fold((0.0, 0.0), |(a, b), (x, y)| (a + x, b + y));
            (sx / n, sy / n)
        };
        let zc = mean(&mut face.points.iter().copied());
        let wc = mean(&mut TEMPLATE.iter().copied());
        // a = sum((w - wc) * conj(z - zc)) / sum(|z - zc|^2)
        let (mut re, mut im, mut norm) = (0.0, 0.0, 0.0);
        for (z, w) in face.points.iter().zip(TEMPLATE) {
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
    pub fn embed(&self, pic: &Rgb, faces: &[Face]) -> TractResult<Vec<Embedding>> {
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
