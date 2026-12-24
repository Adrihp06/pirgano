//! Optional local reranking. Only explicit, absolute model directories are used.
//! Neither compiling these features nor serving a query fetches model assets.
use pirgano_core::Result;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct StaticEmbedOutput {
    pub query_similarities: Vec<f64>,
    pub chunk_vectors: Vec<Vec<f32>>,
}

fn model_root(path: &str) -> Option<PathBuf> {
    let path = Path::new(path);
    if !path.is_absolute() || !path.is_dir() {
        return None;
    }
    let dir = path.canonicalize().ok()?;
    dir.join("tokenizer.json").is_file().then_some(dir)
}

fn static_dir(path: &str) -> Option<PathBuf> {
    let dir = model_root(path)?;
    (dir.join("model.safetensors").is_file()
        && ["config.json", "config_sentence_transformers.json"]
            .iter()
            .any(|name| dir.join(name).is_file()))
    .then_some(dir)
}

fn neural_files(path: &str) -> Option<(PathBuf, PathBuf, PathBuf)> {
    let dir = model_root(path)?;
    let runtime = PathBuf::from(std::env::var_os("ORT_DYLIB_PATH")?);
    if !runtime.is_absolute() || !runtime.is_file() {
        return None;
    }
    let weights = [
        "onnx/model_quantized.onnx",
        "onnx/model_int8.onnx",
        "model_quantized.onnx",
        "model_int8.onnx",
        "onnx/model.onnx",
        "model.onnx",
    ]
    .into_iter()
    .map(|name| dir.join(name))
    .find(|file| file.is_file())?;
    Some((dir, weights, runtime))
}

/// Report preflight status without loading native code, model weights or leaking paths.
pub fn model_status(cfg: &pirgano_core::config::RetrievalConfig) -> serde_json::Value {
    serde_json::json!({
        "static_embed": {
            "compiled": cfg!(feature = "static-embed"),
            "configured": !cfg.static_embed_model.is_empty(),
            "files_present": static_dir(&cfg.static_embed_model).is_some(),
        },
        "neural": {
            "compiled": cfg!(feature = "neural"),
            "configured": !cfg.neural_rerank_model.is_empty(),
            "files_present": neural_files(&cfg.neural_rerank_model).is_some(),
        }
    })
}

// One warm model per tier. A different profile can replace the entry without
// changing a running query. Never keep a failed load or grow an unbounded map.
#[cfg(any(feature = "static-embed", feature = "neural"))]
mod cache {
    use std::{
        path::{Path, PathBuf},
        sync::{Arc, Mutex, PoisonError},
    };

    pub struct Slot<T>(Mutex<Option<(PathBuf, Arc<T>)>>);
    impl<T> Slot<T> {
        pub const fn new() -> Self {
            Self(Mutex::new(None))
        }
        pub fn get(&self, dir: &Path, load: impl FnOnce() -> Option<T>) -> Option<Arc<T>> {
            let mut slot = self.0.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some((path, model)) = &*slot
                && path == dir
            {
                return Some(Arc::clone(model));
            }
            // Drop old weights before loading a new directory.
            *slot = None;
            let model = Arc::new(load()?);
            *slot = Some((dir.to_owned(), Arc::clone(&model)));
            Some(model)
        }
    }
}

#[cfg(feature = "static-embed")]
pub fn try_static_embed(path: &str, query: &str, passages: &[String]) -> Option<StaticEmbedOutput> {
    use model2vec_rs::model::StaticModel;
    static MODEL: cache::Slot<StaticModel> = cache::Slot::new();
    let dir = static_dir(path)?;
    let model = MODEL.get(&dir, || {
        StaticModel::from_pretrained(&dir, None, None, None).ok()
    })?;
    let mut all = Vec::with_capacity(passages.len() + 1);
    all.push(query.to_owned());
    all.extend_from_slice(passages);
    let mut vectors = model.encode(&all).into_iter();
    let q = vectors.next()?;
    if q.is_empty() || q.iter().any(|x| !x.is_finite()) || q.iter().all(|x| *x == 0.) {
        return None;
    }
    let chunk_vectors: Vec<_> = vectors.collect();
    if chunk_vectors.len() != passages.len()
        || chunk_vectors
            .iter()
            .any(|v| v.len() != q.len() || v.iter().any(|x| !x.is_finite()))
    {
        return None;
    }
    let query_similarities = chunk_vectors.iter().map(|v| vector_cosine(&q, v)).collect();
    Some(StaticEmbedOutput {
        query_similarities,
        chunk_vectors,
    })
}

#[cfg(not(feature = "static-embed"))]
pub fn try_static_embed(_: &str, _: &str, _: &[String]) -> Option<StaticEmbedOutput> {
    None
}

pub fn vector_cosine(a: &[f32], b: &[f32]) -> f64 {
    if a.len() != b.len() {
        return 0.;
    }
    let (mut dot, mut na, mut nb) = (0., 0., 0.);
    for (&x, &y) in a.iter().zip(b) {
        let (x, y) = (f64::from(x), f64::from(y));
        dot += x * y;
        na += x * x;
        nb += y * y;
    }
    let denom = na.sqrt() * nb.sqrt();
    if denom == 0. || !denom.is_finite() {
        0.
    } else {
        (dot / denom).clamp(-1., 1.)
    }
}

#[cfg(feature = "neural")]
pub fn try_neural_cross_encoder(
    path: &str,
    query: &str,
    passages: &[String],
) -> Result<Option<Vec<f64>>> {
    use ort::{session::Session, value::Tensor};
    use pirgano_core::PirganoError;
    use std::sync::{Mutex, PoisonError};
    use tokenizers::{Tokenizer, TruncationParams};

    struct Encoder {
        session: Mutex<Session>,
        tokenizer: Tokenizer,
        use_types: bool,
    }

    // ORT permits one environment per process. A failed session load must
    // not make later requests (including a repaired model) fail forever.
    static RUNTIME: std::sync::OnceLock<(PathBuf, ort::environment::Environment)> =
        std::sync::OnceLock::new();
    static MODEL: cache::Slot<Encoder> = cache::Slot::new();
    let Some((dir, weights, runtime)) = neural_files(path) else {
        return Ok(None);
    };
    let model = MODEL.get(&dir, || {
        let mut tokenizer = Tokenizer::from_file(dir.join("tokenizer.json")).ok()?;
        tokenizer
            .with_truncation(Some(TruncationParams {
                max_length: 512,
                ..Default::default()
            }))
            .ok()?;
        tokenizer.with_padding(None);
        // Slot serializes loads. Never cache an error, and don't silently
        // use an already-loaded library when a different one is configured.
        let runtime = runtime.canonicalize().ok()?;
        if RUNTIME.get().is_none() {
            let env = ort::init_from(&runtime).ok()?.build().ok()?;
            RUNTIME.set((runtime.clone(), env)).ok()?;
        }
        let (loaded, env) = RUNTIME.get()?;
        if loaded != &runtime {
            return None;
        }
        let session = Session::builder(env)
            .ok()?
            .with_intra_threads(1)
            .ok()?
            .with_inter_threads(1)
            .ok()?
            .commit_from_file(weights)
            .ok()?;
        let inputs = session
            .inputs()
            .iter()
            .map(|i| i.name())
            .collect::<Vec<_>>();
        let use_types = inputs.contains(&"token_type_ids");
        if !inputs.contains(&"input_ids")
            || !inputs.contains(&"attention_mask")
            || inputs.len() != 2 + usize::from(use_types)
            || session.outputs().len() != 1
        {
            return None;
        }
        Some(Encoder {
            session: Mutex::new(session),
            tokenizer,
            use_types,
        })
    });
    let Some(model) = model else { return Ok(None) };
    let bad_model =
        || PirganoError::Retrieval("invalid local cross-encoder output or inputs".into());
    let mut session = model.session.lock().unwrap_or_else(PoisonError::into_inner);
    let mut scores = Vec::with_capacity(passages.len());
    for passage in passages {
        let encoding = model
            .tokenizer
            .encode((query, passage.as_str()), true)
            .map_err(|_| bad_model())?;
        let tensor = |data: &[u32]| {
            Tensor::from_array((
                [1usize, data.len()],
                data.iter().copied().map(i64::from).collect::<Vec<_>>(),
            ))
            .map_err(|_| bad_model())
        };
        let mut inputs = ort::inputs![
            "input_ids" => tensor(encoding.get_ids())?,
            "attention_mask" => tensor(encoding.get_attention_mask())?,
        ];
        if model.use_types {
            inputs.push((
                "token_type_ids".into(),
                tensor(encoding.get_type_ids())?.into(),
            ));
        }
        let outputs = session.run(inputs).map_err(|_| bad_model())?;
        if outputs.len() != 1 {
            return Err(bad_model());
        }
        let (_, data) = outputs[0]
            .try_extract_tensor::<f32>()
            .map_err(|_| bad_model())?;
        let [logit] = data else {
            return Err(bad_model());
        };
        if !logit.is_finite() {
            return Err(bad_model());
        }
        scores.push(1.0 / (1.0 + (-f64::from(*logit)).exp()));
    }
    Ok(Some(scores))
}

#[cfg(not(feature = "neural"))]
pub fn try_neural_cross_encoder(_: &str, _: &str, _: &[String]) -> Result<Option<Vec<f64>>> {
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "neural")]
    #[test]
    #[ignore = "requires an explicit local ORT_DYLIB_PATH"]
    fn runs_a_weightless_onnx_graph_with_two_or_three_token_inputs() {
        // Build a tiny ONNX ModelProto (IR 8, opset 13) in memory. Its single
        // logit is float(sum(input_ids * attention_mask)). No pretrained
        // weights, external model tools, or downloads belong in this test.
        // Only length-delimited fields up to 16 KiB are needed.
        fn field(tag: u8, data: &[u8]) -> Vec<u8> {
            assert!(tag < 16 && data.len() < 16384);
            let mut out = vec![tag * 8 + 2];
            if data.len() < 128 {
                out.push(data.len() as u8);
            } else {
                out.extend([(data.len() as u8) | 128, (data.len() >> 7) as u8]);
            }
            out.extend(data);
            out
        }
        fn tensor(name: &[u8], output: bool) -> Vec<u8> {
            let mut shape = field(1, &[8, 1]); // batch = 1
            shape.extend(field(1, if output { &[8, 1] } else { &[18, 1, b'n'] }));
            let mut ty = vec![8, if output { 1 } else { 7 }]; // float or int64
            ty.extend(field(2, &shape));
            let mut info = field(1, name);
            info.extend(field(2, &field(1, &ty)));
            field(if output { 12 } else { 11 }, &info)
        }
        fn graph(with_types: bool) -> Vec<u8> {
            let mut bytes = field(2, b"fixture");
            bytes.extend(tensor(b"input_ids", false));
            bytes.extend(tensor(b"attention_mask", false));
            if with_types {
                bytes.extend(tensor(b"token_type_ids", false));
            }
            bytes.extend(tensor(b"logit", true));
            let mut mul = field(1, b"input_ids");
            mul.extend(field(1, b"attention_mask"));
            mul.extend(field(2, b"masked"));
            mul.extend(field(4, b"Mul"));
            bytes.extend(field(1, &mul));
            let mut sum = field(1, b"masked");
            sum.extend(field(2, b"total"));
            sum.extend(field(4, b"ReduceSum"));
            bytes.extend(field(1, &sum));
            let mut cast = field(1, b"total");
            cast.extend(field(2, b"logit"));
            cast.extend(field(4, b"Cast"));
            cast.extend(field(5, b"\x0a\x02to\x18\x01\xa0\x01\x02")); // to = FLOAT
            bytes.extend(field(1, &cast));
            let mut model = vec![8, 8];
            model.extend(field(7, &bytes));
            model.extend(field(8, &[16, 13]));
            model
        }
        for with_types in [false, true] {
            let tmp = tempfile::tempdir().unwrap();
            let dir = tmp.path();
            std::fs::write(dir.join("tokenizer.json"),br#"{"model":{"type":"WordLevel","vocab":{"[UNK]":0,"alpha":1,"beta":2},"unk_token":"[UNK]"}}"#).unwrap();
            std::fs::write(dir.join("model.onnx"), b"truncated").unwrap();
            assert!(
                try_neural_cross_encoder(dir.to_str().unwrap(), "alpha", &["beta".into()])
                    .unwrap()
                    .is_none()
            );
            std::fs::write(dir.join("model.onnx"), graph(with_types)).unwrap();
            let scores = try_neural_cross_encoder(
                dir.to_str().unwrap(),
                "alpha",
                &["beta".into(), "unknown".into()],
            )
            .unwrap()
            .unwrap_or_else(|| panic!("ONNX Runtime could not start (token types: {with_types})"));
            assert_eq!(scores.len(), 2);
            for (score, logit) in scores.iter().zip([3.0_f64, 1.0]) {
                assert!((score - 1. / (1. + (-logit).exp())).abs() < 1e-6);
            }
        }
    }

    #[test]
    fn disabled_missing_and_malformed_assets_do_not_abort() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_str().unwrap();
        for name in ["", "..", "user/model", "https://example.org/model", path] {
            assert!(try_static_embed(name, "text", &["doc".into()]).is_none());
            assert!(
                try_neural_cross_encoder(name, "text", &["doc".into()])
                    .unwrap()
                    .is_none()
            );
        }
        for f in [
            "config.json",
            "tokenizer.json",
            "model.safetensors",
            "model.onnx",
        ] {
            std::fs::write(dir.path().join(f), b"invalid").unwrap();
        }
        assert!(try_static_embed(path, "text", &["doc".into()]).is_none());
        assert!(
            try_neural_cross_encoder(path, "text", &["doc".into()])
                .unwrap()
                .is_none()
        );
    }
    #[cfg(feature = "static-embed")]
    #[test]
    fn different_local_directories_and_repaired_weights_are_respected() {
        fn fixture(dir: &Path, second: [f32; 2]) {
            std::fs::write(dir.join("config.json"), b"{}").unwrap();
            std::fs::write(dir.join("tokenizer.json"),br#"{"model":{"type":"WordLevel","vocab":{"[UNK]":0,"alpha":1,"beta":2},"unk_token":"[UNK]"}}"#).unwrap();
            let header = br#"{"embeddings":{"dtype":"F32","shape":[3,2],"data_offsets":[0,24]}}"#;
            let mut bytes = Vec::from((header.len() as u64).to_le_bytes());
            bytes.extend(header);
            for v in [0_f32, 0., 1., 0., second[0], second[1]] {
                bytes.extend(v.to_le_bytes());
            }
            std::fs::write(dir.join("model.safetensors"), bytes).unwrap();
        }
        let a = tempfile::tempdir().unwrap();
        let b = tempfile::tempdir().unwrap();
        let score = |dir: &Path| {
            try_static_embed(dir.to_str().unwrap(), "alpha", &["beta".into()])
                .map(|s| s.query_similarities[0])
        };
        fixture(a.path(), [1., 0.]);
        fixture(b.path(), [0., 1.]);
        std::fs::write(a.path().join("model.safetensors"), b"truncated").unwrap();
        assert_eq!(score(a.path()), None);
        fixture(a.path(), [1., 0.]);
        assert_eq!(score(a.path()), Some(1.));
        assert_eq!(score(b.path()), Some(0.));
        assert_eq!(score(a.path()), Some(1.));
    }
}
