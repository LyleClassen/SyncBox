//! Runs MTG's Discogs-EffNet model (`discogs-effnet-bsdynamic-1.onnx`) with
//! `tract` (ADR-0006). This is only the inference: it takes mel patches and
//! returns the 400 Discogs style activations and the 1280-d embeddings. The
//! mel front-end is [`super::mel`] and the Engine [`super::essentia`].
//!
//! The model is fetched by `build.rs` and bundled as a resource (ADR-0007);
//! [`model_dir`] finds it.
//!
//! tract runs on the calling thread: its `multithread-mm` feature is off, so
//! the model uses one core, like the rayon cap in the Analysis Worker
//! ([`super::subprocess::RAYON_THREADS`]).

use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::Deserialize;
use tract_onnx::prelude::*;
use tract_onnx::tract_core::internal::{TractErrorContext, ensure};
use tract_onnx::tract_core::ndarray::{Array2, Ix2};

/// The model, in the model directory.
pub const MODEL_FILE: &str = "discogs-effnet-bsdynamic-1.onnx";
/// Its metadata, which holds the 400 class labels.
pub const METADATA_FILE: &str = "discogs-effnet-bsdynamic-1.json";
/// Mel frames per patch.
pub const PATCH_FRAMES: usize = 128;
/// Mel bands per frame.
pub const MEL_BANDS: usize = 96;
/// Discogs styles, as `Genre---Style`.
pub const CLASS_COUNT: usize = 400;
/// The embedding's size.
pub const EMBEDDING_SIZE: usize = 1280;

/// The folder holding [`MODEL_FILE`] and [`METADATA_FILE`].
///
/// Next to the executable first: Tauri puts resources in `<exe dir>/models` in
/// an installed build, and copies them to `target/<profile>/models` for
/// `tauri dev` and `cargo build`, which is also where Analysis Workers run
/// from. Then `src-tauri/models`, where `build.rs` put them, for tests and
/// examples, whose executables live deeper in `target/`.
pub fn model_dir() -> PathBuf {
    if let Some(dir) = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|p| p.join("models")))
        && dir.join(MODEL_FILE).is_file()
    {
        return dir;
    }
    PathBuf::from(env!("SYNCBOX_DEV_MODEL_DIR"))
}

/// The model's licence, shown in Settings. MTG's models are non-commercial.
pub const LICENCE: &str = "MTG Discogs-EffNet · CC BY-NC-SA 4.0 (non-commercial)";

/// Why the model in `dir` can't be used, or `None` when both its files are
/// there.
pub fn model_missing(dir: &Path) -> Option<String> {
    [MODEL_FILE, METADATA_FILE]
        .into_iter()
        .map(|f| dir.join(f))
        .find(|p| !p.is_file())
        .map(|p| format!("The Discogs-EffNet model is missing: {}", p.display()))
}

/// The model folder, or `None` (saying why) when the model isn't there, so
/// tests that need it can skip.
#[cfg(test)]
pub(crate) fn model_or_skip() -> Option<PathBuf> {
    let dir = model_dir();
    match model_missing(&dir) {
        None => Some(dir),
        Some(reason) => {
            eprintln!(
                "skipping: Discogs-EffNet model not found at {} ({reason})",
                dir.display()
            );
            None
        }
    }
}

/// The ONNX graph's input. The metadata JSON's `schema` gives the TensorFlow
/// names instead (`serving_default_melspectrogram`, `PartitionedCall:0/1`),
/// which the ONNX file doesn't use, so only its `classes` are read.
pub const INPUT_NAME: &str = "melspectrogram";
/// The ONNX graph's outputs: `[n, 400]` sigmoid activations, then `[n, 1280]`
/// embeddings.
pub const OUTPUT_NAMES: [&str; 2] = ["activations", "embeddings"];

#[derive(Deserialize)]
struct Metadata {
    classes: Vec<String>,
}

/// The loaded, optimised model. One plan serves any number of patches.
pub struct EffnetModel {
    plan: Arc<TypedRunnableModel>,
    labels: Vec<String>,
}

/// One run's outputs, a row per patch.
pub struct EffnetOutput {
    /// `[n, 400]` sigmoid activations, in the order of [`EffnetModel::labels`].
    pub activations: Array2<f32>,
    /// `[n, 1280]` embeddings.
    pub embeddings: Array2<f32>,
}

impl EffnetModel {
    /// Loads and optimises the model in `dir` (see [`model_dir`]).
    pub fn load(dir: &Path) -> TractResult<Self> {
        let meta_path = dir.join(METADATA_FILE);
        let meta: Metadata = serde_json::from_slice(
            &std::fs::read(&meta_path)
                .with_context(|| format!("reading {}", meta_path.display()))?,
        )
        .with_context(|| format!("parsing {}", meta_path.display()))?;
        ensure!(
            meta.classes.len() == CLASS_COUNT,
            "{METADATA_FILE} has {} classes, expected {CLASS_COUNT}",
            meta.classes.len()
        );

        let model_path = dir.join(MODEL_FILE);
        let mut model = tract_onnx::onnx()
            .model_for_path(&model_path)
            .with_context(|| format!("loading {}", model_path.display()))?;
        let input = model.input_outlets()?[0];
        ensure!(
            model.node(input.node).name == INPUT_NAME,
            "{MODEL_FILE}'s input is {}, expected {INPUT_NAME}",
            model.node(input.node).name
        );
        // A symbolic batch, so one optimised plan runs any patch count. The
        // graph already calls it `batch_size`; a different name won't unify.
        let n = model.symbols.sym("batch_size");
        model.set_input_fact(
            0,
            f32::fact([n.to_dim(), PATCH_FRAMES.to_dim(), MEL_BANDS.to_dim()]).into(),
        )?;
        model.select_outputs_by_name(OUTPUT_NAMES)?;
        let plan = model.into_optimized()?.into_runnable()?;
        Ok(Self {
            plan,
            labels: meta.classes,
        })
    }

    /// The 400 style labels, as `Genre---Style`.
    pub fn labels(&self) -> &[String] {
        &self.labels
    }

    /// Runs `n` mel patches, `patches` holding `n × 128 × 96` values,
    /// patch-major then frame-major.
    pub fn run(&self, patches: &[f32], n: usize) -> TractResult<EffnetOutput> {
        ensure!(n > 0, "no patches");
        let input = Tensor::from_shape(&[n, PATCH_FRAMES, MEL_BANDS], patches)?;
        let out = self.plan.run(tvec!(input.into()))?;
        let take = |i: usize, width: usize| -> TractResult<Array2<f32>> {
            let a = out[i]
                .to_plain_array_view::<f32>()?
                .into_dimensionality::<Ix2>()?;
            ensure!(
                a.dim() == (n, width),
                "{} has shape {:?}, expected [{n}, {width}]",
                OUTPUT_NAMES[i],
                a.shape()
            );
            Ok(a.to_owned())
        };
        Ok(EffnetOutput {
            activations: take(0, CLASS_COUNT)?,
            embeddings: take(1, EMBEDDING_SIZE)?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runs_two_patches() {
        let Some(dir) = model_or_skip() else { return };
        let model = EffnetModel::load(&dir).unwrap();
        assert_eq!(model.labels().len(), CLASS_COUNT);
        let n = 2;
        let patches: Vec<f32> = (0..n * PATCH_FRAMES * MEL_BANDS)
            .map(|i| (i % 97) as f32 / 97.0)
            .collect();
        let out = model.run(&patches, n).unwrap();
        assert_eq!(out.activations.dim(), (n, CLASS_COUNT));
        assert_eq!(out.embeddings.dim(), (n, EMBEDDING_SIZE));
        assert!(out.activations.iter().all(|a| (0.0..=1.0).contains(a)));
    }
}
