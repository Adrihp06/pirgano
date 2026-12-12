//! Optional SOTA neural/static embedding tiers:
//! - `static-embed` feature: `model2vec-rs` (e.g. potion-multilingual-128M), microseconds on CPU.
//! - `neural` feature: ONNX INT8 cross-encoder (`ort`, mmBERT/ModernBERT), ~40-120ms on CPU.
//! Models are lazy-downloaded on first use into cache — NEVER bundled inside the binary!

use pirgano_core::Result;

#[derive(Debug, Clone)]
pub struct StaticEmbedOutput {
    pub query_similarities: Vec<f64>,
    pub chunk_vectors: Vec<Vec<f32>>,
}

#[cfg(feature = "static-embed")]
mod static_impl {
    use super::StaticEmbedOutput;
    use model2vec_rs::model::StaticModel;
    use pirgano_core::{PirganoError, Result};
    use std::sync::OnceLock;
    use tracing::info;

    static MODEL: OnceLock<StaticModel> = OnceLock::new();

    pub fn score_with_model2vec(
        model_id: &str,
        query: &str,
        passages: &[String],
    ) -> Result<StaticEmbedOutput> {
        let model = MODEL.get_or_init(|| {
            info!("loading model2vec static embeddings: {model_id}");
            StaticModel::from_pretrained(model_id, None, None, None)
                .expect("failed to load model2vec model")
        });

        let mut all = Vec::with_capacity(passages.len() + 1);
        all.push(query.to_string());
        all.extend(passages.iter().cloned());

        let vecs = model.encode(&all);
        if vecs.len() != all.len() {
            return Err(PirganoError::Retrieval(
                "model2vec returned mismatched embedding count".into(),
            ));
        }

        let q_vec = &vecs[0];
        let chunk_vectors: Vec<Vec<f32>> = vecs[1..].to_vec();
        let query_similarities = chunk_vectors.iter().map(|v| cosine_sim(q_vec, v)).collect();

        Ok(StaticEmbedOutput {
            query_similarities,
            chunk_vectors,
        })
    }

    pub fn cosine_sim(a: &[f32], b: &[f32]) -> f64 {
        let mut dot = 0.0f64;
        let mut na = 0.0f64;
        let mut nb = 0.0f64;
        for (&x, &y) in a.iter().zip(b.iter()) {
            let xf = x as f64;
            let yf = y as f64;
            dot += xf * yf;
            na += xf * xf;
            nb += yf * yf;
        }
        let denom = na.sqrt() * nb.sqrt();
        if denom == 0.0 { 0.0 } else { dot / denom }
    }
}

#[cfg(feature = "static-embed")]
pub fn try_static_embed(
    model_id: &str,
    query: &str,
    passages: &[String],
) -> Option<StaticEmbedOutput> {
    static_impl::score_with_model2vec(model_id, query, passages).ok()
}

#[cfg(not(feature = "static-embed"))]
pub fn try_static_embed(
    _model_id: &str,
    _query: &str,
    _passages: &[String],
) -> Option<StaticEmbedOutput> {
    None
}

pub fn vector_cosine(a: &[f32], b: &[f32]) -> f64 {
    let mut dot = 0.0f64;
    let mut na = 0.0f64;
    let mut nb = 0.0f64;
    for (&x, &y) in a.iter().zip(b.iter()) {
        let xf = x as f64;
        let yf = y as f64;
        dot += xf * yf;
        na += xf * xf;
        nb += yf * yf;
    }
    let denom = na.sqrt() * nb.sqrt();
    if denom == 0.0 { 0.0 } else { dot / denom }
}

/// Optional ONNX INT8 cross-encoder reranker (compiled only with `--features neural`).
#[cfg(feature = "neural")]
pub fn try_neural_cross_encoder(
    model_id: &str,
    query: &str,
    passages: &[String],
) -> Result<Option<Vec<f64>>> {
    use hf_hub::api::sync::Api;
    use ndarray::Array2;
    use ort::session::Session;
    use ort::value::TensorRef;
    use std::sync::{Mutex, OnceLock};
    use tokenizers::Tokenizer;

    struct NeuralState {
        session: Mutex<Session>,
        tokenizer: Tokenizer,
    }

    static NEURAL: OnceLock<std::result::Result<NeuralState, String>> = OnceLock::new();

    let state = NEURAL.get_or_init(|| {
        let api = Api::new().map_err(|e| e.to_string())?;
        let repo = api.model(model_id.to_string());
        let tok_path = repo
            .get("tokenizer.json")
            .map_err(|e| format!("tokenizer.json: {e}"))?;
        let model_path = repo
            .get("onnx/model_quantized.onnx")
            .or_else(|_| repo.get("onnx/model_int8.onnx"))
            .or_else(|_| repo.get("model_quantized.onnx"))
            .or_else(|_| repo.get("onnx/model.onnx"))
            .map_err(|e| format!("onnx model: {e}"))?;

        let tokenizer = Tokenizer::from_file(tok_path).map_err(|e| e.to_string())?;
        let session = Session::builder()
            .map_err(|e| e.to_string())?
            .with_intra_threads(4)
            .map_err(|e| e.to_string())?
            .commit_from_file(model_path)
            .map_err(|e| e.to_string())?;

        Ok(NeuralState {
            session: Mutex::new(session),
            tokenizer,
        })
    });

    let Ok(st) = state else {
        return Ok(None);
    };

    let mut scores = Vec::with_capacity(passages.len());
    let mut sess = st.session.lock().map_err(|_| {
        pirgano_core::PirganoError::Retrieval("neural reranker mutex poisoned".into())
    })?;

    for passage in passages {
        let encoding = st
            .tokenizer
            .encode((query, passage.as_str()), true)
            .map_err(|e| pirgano_core::PirganoError::Retrieval(e.to_string()))?;
        let ids: Vec<i64> = encoding.get_ids().iter().map(|&id| id as i64).collect();
        let mask: Vec<i64> = encoding
            .get_attention_mask()
            .iter()
            .map(|&m| m as i64)
            .collect();
        let len = ids.len();

        let ids_arr = Array2::from_shape_vec((1, len), ids)
            .map_err(|e| pirgano_core::PirganoError::Retrieval(e.to_string()))?;
        let mask_arr = Array2::from_shape_vec((1, len), mask)
            .map_err(|e| pirgano_core::PirganoError::Retrieval(e.to_string()))?;

        let outputs = sess
            .run(ort::inputs![
                "input_ids" => TensorRef::from_array_view(&ids_arr)
                    .map_err(|e| pirgano_core::PirganoError::Retrieval(e.to_string()))?,
                "attention_mask" => TensorRef::from_array_view(&mask_arr)
                    .map_err(|e| pirgano_core::PirganoError::Retrieval(e.to_string()))?,
            ])
            .map_err(|e| pirgano_core::PirganoError::Retrieval(e.to_string()))?;

        let (_, data) = outputs[0]
            .try_extract_tensor::<f32>()
            .map_err(|e| pirgano_core::PirganoError::Retrieval(e.to_string()))?;
        let logit = data.first().copied().unwrap_or(0.0) as f64;
        let prob = 1.0 / (1.0 + (-logit).exp());
        scores.push(prob);
    }

    Ok(Some(scores))
}

#[cfg(not(feature = "neural"))]
pub fn try_neural_cross_encoder(
    _model_id: &str,
    _query: &str,
    _passages: &[String],
) -> Result<Option<Vec<f64>>> {
    Ok(None)
}
