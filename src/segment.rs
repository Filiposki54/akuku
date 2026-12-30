//! Tells a person from the background: MediaPipe Selfie Segmentation (Apache 2.0, built into the
//! program), run through tract on one thread.

use std::sync::Arc;

use tract_tflite::internal::*;
use tract_tflite::tflite::root_as_model;

const MODEL: &[u8] = include_bytes!("../assets/models/selfie_segmenter.tflite");
/// The model sees the whole picture squeezed into a square of this many pixels, as MediaPipe does.
pub const SIDE: usize = 256;
/// The features before the last layer are half the size of the mask, 16 numbers per cell.
const DEPTH: usize = 16;

pub struct Segmenter {
    plan: Arc<TypedRunnableModel>,
    /// The last layer: a 2 x 2 transposed convolution with stride 2, so each mask pixel is one dot
    /// product with the kernel of its corner.
    kernel: [[f32; DEPTH]; 4],
    bias: f32,
}

impl Segmenter {
    /// tract has no `Convolution2DTransposeBias`, MediaPipe's own operation that ends the model.
    /// The file stays as Google published it; the copy in memory is cut before that operation and
    /// `run` does it, and the sigmoid after it, by hand.
    pub fn load() -> TractResult<Self> {
        let file = MODEL;
        let mut bytes = file.to_vec();
        let (kernel, bias, edits) = Self::tail(file)?;
        for (at, value) in edits {
            bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
        }
        let model = tract_tflite::tflite().model_for_read(&mut &bytes[..])?;
        let plan = model.into_optimized()?.into_runnable()?;
        Ok(Segmenter { plan, kernel, bias })
    }

    /// Reads the last layer's weights and says which integers to change to cut it off.
    #[allow(clippy::type_complexity)]
    fn tail(file: &[u8]) -> TractResult<([[f32; DEPTH]; 4], f32, [(usize, u32); 2])> {
        let model = root_as_model(file)?;
        let graph = model.subgraphs().context("no graph")?.get(0);
        let ops = graph.operators().context("no operators")?;
        let count = ops.len();
        let last = ops.get(count - 2);
        let code = model
            .operator_codes()
            .context("no codes")?
            .get(last.opcode_index() as usize);
        ensure!(
            code.custom_code() == Some("Convolution2DTransposeBias"),
            "the model does not end as expected"
        );
        let inputs = last.inputs().context("no inputs")?;
        // Weights are stored as f16 and pass through a DEQUANTIZE first.
        let weights = |tensor: i32| -> TractResult<Vec<f32>> {
            let from = ops
                .iter()
                .find(|op| op.outputs().is_some_and(|o| o.get(0) == tensor))
                .and_then(|op| op.inputs())
                .context("no weights")?
                .get(0);
            let buffer = graph
                .tensors()
                .context("no tensors")?
                .get(from as usize)
                .buffer();
            let data = model
                .buffers()
                .context("no buffers")?
                .get(buffer as usize)
                .data()
                .context("empty weights")?;
            Ok(data
                .bytes()
                .as_chunks::<2>()
                .0
                .iter()
                .map(|b| f16::from_le_bytes(*b).to_f32())
                .collect())
        };
        let flat = weights(inputs.get(1))?;
        ensure!(flat.len() == 4 * DEPTH, "unexpected kernel");
        let kernel = std::array::from_fn(|k| std::array::from_fn(|c| flat[k * DEPTH + c]));
        let bias = weights(inputs.get(2))?[0];
        let at = |part: &[u8]| part.as_ptr() as usize - file.as_ptr() as usize;
        let outputs = graph.outputs().context("no outputs")?;
        Ok((
            kernel,
            bias,
            [
                (at(ops.bytes()) - 4, count as u32 - 2),
                (at(outputs.bytes()), inputs.get(0) as u32),
            ],
        ))
    }

    /// `rgb` is SIDE x SIDE x 3 in 0..1; `mask` gets the probability of a person for each of its pixels.
    pub fn run(&self, rgb: &[f32], mask: &mut [f32]) -> TractResult<()> {
        let input = Tensor::from_shape(&[1, SIDE, SIDE, 3], rgb)?;
        let out = self.plan.run(tvec!(input.into()))?;
        let view = out[0].to_plain_array_view::<f32>()?;
        let features = view.as_slice().context("features are not contiguous")?;
        for (cell, f) in features.as_chunks::<DEPTH>().0.iter().enumerate() {
            let (x, y) = (cell % (SIDE / 2) * 2, cell / (SIDE / 2) * 2);
            for (corner, kernel) in self.kernel.iter().enumerate() {
                let sum: f32 = f.iter().zip(kernel).map(|(a, b)| a * b).sum::<f32>() + self.bias;
                mask[(y + corner / 2) * SIDE + x + corner % 2] = 1.0 / (1.0 + (-sum).exp());
            }
        }
        Ok(())
    }
}
