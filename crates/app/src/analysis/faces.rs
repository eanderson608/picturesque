//! Faces, closed eyes and face sharpness (`docs/features/ai.rst`).
//!
//! YuNet finds faces; for each, the MediaPipe face mesh places landmarks,
//! from which the eye aspect ratio tells open from closed eyes. Face
//! sharpness uses the technical sharpness measure on the face alone, so a
//! photo with a sharp background but a soft face is caught.

use std::sync::Arc;

use picturesque_core::face_id::{IDENTITY_SIZE, identity_input, signature};
use picturesque_core::faces::{
    DETECTOR_SIZE, Detection, DetectorLevel, MESH_MIN_PRESENCE, MESH_SIZE, decode_detections,
    detector_input, eye_openness, head_yaw, is_face, mesh_input,
};
use picturesque_core::pixels::RgbImage;
use picturesque_core::quality::technical_scores;
use picturesque_core::ranking::FaceSignal;
use picturesque_core::sharpness::{
    face_edge_width, face_score, face_too_grainy, frame_edge_width, frame_score,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use ts_rs::TS;

use super::{AnalysisInput, Analyzer};
use crate::models::{
    FACE_DETECTOR_FILE, FACE_ID_FILE, FACE_MESH_FILE, FACES, LoadedModel, ModelService,
};
use crate::ports::catalog::AnalyzerId;
use crate::ports::inference::{InferenceEngine, Tensor};
use crate::ports::settings::SettingsStore;

/// Eyes are closed when their mean aspect ratio is below this. On the
/// fixtures open eyes measured 0.21–0.36, closed ones 0.09–0.14.
pub const CLOSED_EYES: f32 = 0.17;
/// Faces smaller than this (pixels of the 1024-pixel analysis image) are
/// too small to judge eyes.
const MIN_EYE_FACE: f32 = 40.0;
/// At most this many faces per photo are examined, largest first.
const MAX_FACES: usize = 8;

/// One face, as stored and as `get_photo` returns it.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct FaceView {
    /// Left, top, width and height, as fractions of the photo.
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    /// Detector confidence, 0–1.
    pub score: f32,
    /// `true`/`false` when the eyes could be judged, else `null`.
    pub eyes_closed: Option<bool>,
    /// Mean eye aspect ratio (about 0.3 open, under 0.17 closed).
    pub eye_openness: Option<f32>,
    /// Head turn in degrees: 0 facing the camera, positive toward the right
    /// of the image; `null` when the face mesh could not judge it.
    pub yaw: Option<f32>,
    /// Sharpness of the face, 0–1, like the photo's technical sharpness.
    pub sharpness: f32,
}

/// The faces of an analysis result (empty when none were found).
pub fn faces(result: &Value) -> Option<Vec<FaceView>> {
    serde_json::from_value(result.get("faces")?.clone()).ok()
}

/// What ranking needs to know about a photo's faces: how many of the
/// important ones (the largest face, and every face at least half its size)
/// could be judged and have closed eyes, and how sharp the largest face is.
/// `None` without faces.
pub fn signal(faces: &[FaceView]) -> Option<FaceSignal> {
    let area = |f: &FaceView| f.width * f.height;
    let largest = faces.iter().max_by(|a, b| area(a).total_cmp(&area(b)))?;
    let important: Vec<&FaceView> = faces
        .iter()
        .filter(|f| area(f) >= area(largest) / 2.0)
        .collect();
    let count = |closed: Option<bool>| -> u32 {
        let judged = important.iter().filter(|f| f.eyes_closed.is_some());
        judged
            .filter(|f| closed.is_none() || f.eyes_closed == closed)
            .count()
            .try_into()
            .unwrap_or(u32::MAX)
    };
    Some(FaceSignal {
        judged: count(None),
        blinking: count(Some(true)),
        sharpness: largest.sharpness,
    })
}

/// The signature of each face of an analysis result, in the order of
/// [`faces`]; `None` where no signature could be made (face too small or
/// not alignable).
pub fn signatures(result: &Value) -> Vec<Option<Vec<f32>>> {
    result
        .get("signatures")
        .and_then(|s| serde_json::from_value(s.clone()).ok())
        .unwrap_or_default()
}

/// Finds faces and judges their eyes and focus.
pub struct FaceAnalyzer {
    detector: LoadedModel,
    mesh: LoadedModel,
    identity: LoadedModel,
}

impl FaceAnalyzer {
    pub const ID: AnalyzerId = AnalyzerId {
        name: "faces",
        version: 6,
    };

    pub fn new(
        models: Arc<ModelService>,
        engine: Arc<dyn InferenceEngine>,
        settings: Arc<dyn SettingsStore>,
    ) -> Self {
        Self {
            detector: LoadedModel::new(
                Arc::clone(&models),
                Arc::clone(&engine),
                Arc::clone(&settings),
                FACES,
                FACE_DETECTOR_FILE,
            ),
            mesh: LoadedModel::new(
                Arc::clone(&models),
                Arc::clone(&engine),
                Arc::clone(&settings),
                FACES,
                FACE_MESH_FILE,
            ),
            identity: LoadedModel::new(models, engine, settings, FACES, FACE_ID_FILE),
        }
    }

    fn detect(&self, image: &RgbImage) -> Result<Vec<Detection>, String> {
        let (input, scale) = detector_input(image);
        let size = DETECTOR_SIZE as usize;
        let outputs = self
            .detector
            .get()?
            .run(vec![Tensor::f32("input", &[1, 3, size, size], input)])
            .map_err(|e| e.to_string())?;
        let output = |name: String| {
            outputs
                .iter()
                .find(|t| t.name == name)
                .and_then(Tensor::as_f32)
                .ok_or_else(|| format!("the face detector has no output `{name}`"))
        };
        let mut levels = Vec::new();
        for stride in [8, 16, 32] {
            levels.push(DetectorLevel {
                stride,
                cls: output(format!("cls_{stride}"))?,
                obj: output(format!("obj_{stride}"))?,
                bbox: output(format!("bbox_{stride}"))?,
            });
        }
        Ok(decode_detections(&levels, scale))
    }

    /// The face mesh's presence logit, and its eye aspect ratio, head yaw
    /// and signature when it confirms the face ([`MESH_MIN_PRESENCE`]).
    fn mesh(&self, image: &RgbImage, face: &Detection) -> Result<(f32, Option<MeshRead>), String> {
        let n = MESH_SIZE as usize;
        let outputs = self
            .mesh
            .get()?
            .run(vec![Tensor::f32(
                "input_12",
                &[1, n, n, 3],
                mesh_input(image, face),
            )])
            .map_err(|e| e.to_string())?;
        let landmarks = outputs.first().and_then(Tensor::as_f32);
        // The second output is the face presence as a logit.
        let presence = outputs
            .get(1)
            .and_then(Tensor::as_f32)
            .and_then(|p| p.first())
            .copied()
            .ok_or("the face mesh has no presence output")?;
        let Some(landmarks) = landmarks.filter(|_| presence >= MESH_MIN_PRESENCE) else {
            return Ok((presence, None));
        };
        let read = MeshRead {
            eye_openness: eye_openness(landmarks).map(|(right, left)| (right + left) / 2.0),
            yaw: head_yaw(landmarks),
            signature: self.signature(image, face, landmarks),
        };
        Ok((presence, Some(read)))
    }

    /// Who the face looks like, as a unit-length vector; `None` when the
    /// face cannot be aligned. A failing model only costs the signature, not
    /// the rest of the analysis.
    fn signature(&self, image: &RgbImage, face: &Detection, landmarks: &[f32]) -> Option<Vec<f32>> {
        let input = identity_input(image, face, landmarks)?;
        let n = IDENTITY_SIZE as usize;
        let outputs = self
            .identity
            .get()
            .ok()?
            .run(vec![Tensor::f32("data", &[1, 3, n, n], input)])
            .ok()?;
        signature(outputs.first().and_then(Tensor::as_f32)?)
    }
}

/// What the face mesh says about one face.
struct MeshRead {
    eye_openness: Option<f32>,
    yaw: Option<f32>,
    signature: Option<Vec<f32>>,
}

impl std::fmt::Debug for FaceAnalyzer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FaceAnalyzer").finish_non_exhaustive()
    }
}

impl Analyzer for FaceAnalyzer {
    fn id(&self) -> AnalyzerId {
        Self::ID
    }

    fn ready(&self) -> bool {
        self.detector.available()
    }

    fn unavailable(&self) -> Option<String> {
        self.detector.unavailable()
    }

    fn purpose(&self) -> &'static str {
        "faces and closed eyes"
    }

    fn analyze(&self, input: &AnalysisInput<'_>) -> Result<Value, String> {
        let image = input.image;
        let (w, h) = (image.width() as f32, image.height() as f32);
        let mut detections = self.detect(image)?;
        detections.sort_by(|a, b| (b.width * b.height).total_cmp(&(a.width * a.height)));
        detections.truncate(MAX_FACES);
        let mut faces = Vec::new();
        let mut signatures = Vec::new();
        for face in detections {
            let (presence, read) = if face.width.min(face.height) >= MIN_EYE_FACE {
                let (presence, read) = self.mesh(image, &face)?;
                (Some(presence), read)
            } else {
                (None, None)
            };
            // Animal faces fool the detector, not the face mesh.
            if !is_face(face.score, presence) {
                continue;
            }
            let eye_openness = read.as_ref().and_then(|r| r.eye_openness);
            // The box clipped to the image.
            let (x, y) = (face.x.clamp(0.0, w), face.y.clamp(0.0, h));
            let width = (face.x + face.width).clamp(0.0, w) - x;
            let height = (face.y + face.height).clamp(0.0, h) - y;
            let crop = image.crop(x as u32, y as u32, width as u32, height as u32);
            signatures.push(read.as_ref().and_then(|r| r.signature.clone()));
            faces.push(FaceView {
                x: x / w,
                y: y / h,
                width: width / w,
                height: height / h,
                score: face.score,
                eyes_closed: eye_openness.map(|e| e < CLOSED_EYES),
                eye_openness,
                yaw: read.as_ref().and_then(|r| r.yaw),
                sharpness: if crop.width() >= 8 && crop.height() >= 8 {
                    technical_scores(&crop).sharpness
                } else {
                    0.0
                },
            });
        }
        Ok(serde_json::json!({ "faces": faces, "signatures": signatures }))
    }

    fn needs_full_resolution(&self) -> bool {
        true
    }

    /// Measures each face's sharpness again on the full-resolution photo.
    fn refine(&self, full: &RgbImage, result: &mut Value) {
        let Some(found) = result.get_mut("faces").and_then(Value::as_array_mut) else {
            return;
        };
        if found.is_empty() {
            return;
        }
        let frame = frame_score(frame_edge_width(full));
        for face in found {
            face["sharpness"] = full_face_sharpness(full, face).unwrap_or(frame).into();
        }
    }
}

/// The worse of the whole face box and its middle (eyes to mouth): a box
/// corner can hold crisp background behind a blurred face. `None` for faces
/// under 250 pixels, too small to judge, and for faces too grainy to.
fn full_face_sharpness(image: &RgbImage, face: &Value) -> Option<f32> {
    let get = |key: &str| face[key].as_f64();
    let (iw, ih) = (f64::from(image.width()), f64::from(image.height()));
    let (x, y) = (get("x")? * iw, get("y")? * ih);
    let (w, h) = (get("width")? * iw, get("height")? * ih);
    if w.min(h) < 250.0 || face_too_grainy(&image.crop(x as u32, y as u32, w as u32, h as u32)) {
        return None;
    }
    let score = |x: f64, y: f64, w: f64, h: f64| {
        let crop = image.crop(x as u32, y as u32, w as u32, h as u32);
        face_score(face_edge_width(&crop))
    };
    Some(score(x, y, w, h).min(score(x + 0.15 * w, y + 0.2 * h, 0.7 * w, 0.7 * h)))
}

#[cfg(test)]
mod tests;
