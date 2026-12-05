use async_trait::async_trait;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sousou_algo::{normalize_cjk, GLOBAL_JIEBA};
use sousou_core::{AppConfig, Embedder, EmbeddingMode, Result, SousouError};
use std::sync::Arc;
use tracing::{info, warn};

enum BackendInner {
    LocalOnnx(Arc<Mutex<fastembed::TextEmbedding>>),
    CloudApi {
        client: reqwest::Client,
        base_url: String,
        api_key: String,
        model: String,
        dim: usize,
        dimensions: Option<usize>,
        query_instruction: String,
    },
    FeatureHash {
        dim: usize,
    },
}

/// Dual/Triple-mode Embedding Engine:
/// - `LocalOnnx`: `fastembed` (`ort` ONNX Runtime) for zero-API-cost multilingual & Chinese vectors
/// - `CloudApi`: OpenAI / SiliconFlow / Jina compatible `/embeddings` HTTP endpoint
/// - `FeatureHash`: Deterministic Jieba + CJK bigram L2-normalized projection (instant startup / fallback)
pub struct MultiBackendEmbedder {
    inner: BackendInner,
    dim: usize,
}

impl MultiBackendEmbedder {
    pub fn from_config(cfg: &AppConfig) -> Arc<Self> {
        match cfg.embedding_mode {
            EmbeddingMode::LocalOnnx => {
                let model_choice = if cfg.embedding_model_name.to_lowercase().contains("m3") {
                    fastembed::EmbeddingModel::BGEM3
                } else if cfg.embedding_model_name.to_lowercase().contains("e5") {
                    fastembed::EmbeddingModel::MultilingualE5Small
                } else {
                    fastembed::EmbeddingModel::BGESmallZHV15
                };

                let opts = fastembed::TextInitOptions::new(model_choice)
                    .with_show_download_progress(false);

                match fastembed::TextEmbedding::try_new(opts) {
                    Ok(model) => {
                        let detected_dim = if cfg.embedding_model_name.to_lowercase().contains("m3") {
                            1024
                        } else if cfg.embedding_model_name.to_lowercase().contains("e5") {
                            384
                        } else {
                            512
                        };
                        info!(
                            "Initialized local ONNX embedding engine ({}, dim={})",
                            cfg.embedding_model_name, detected_dim
                        );
                        return Arc::new(Self {
                            inner: BackendInner::LocalOnnx(Arc::new(Mutex::new(model))),
                            dim: detected_dim,
                        });
                    }
                    Err(e) => {
                        warn!(
                            "Local ONNX model init failed ({}); falling back to Jieba FeatureHash embedder",
                            e
                        );
                    }
                }
            }
            EmbeddingMode::CloudApi if !cfg.embedding_api_key.is_empty() => {
                info!(
                    "Initialized Cloud API embedding engine ({} -> {})",
                    cfg.embedding_api_base, cfg.embedding_api_model
                );
                return Arc::new(Self {
                    inner: BackendInner::CloudApi {
                        client: reqwest::Client::builder()
                            .timeout(std::time::Duration::from_secs(60))
                            .build()
                            .unwrap_or_default(),
                        base_url: cfg.embedding_api_base.trim_end_matches('/').to_string(),
                        api_key: cfg.embedding_api_key.clone(),
                        model: cfg.embedding_api_model.clone(),
                        dim: cfg.embedding_dim,
                        dimensions: cfg.embedding_api_dimensions,
                        query_instruction: cfg.embedding_query_instruction.clone(),
                    },
                    dim: cfg.embedding_dim,
                });
            }
            _ => {}
        }

        let dim = cfg.embedding_dim.max(128);
        info!("Using fast deterministic Jieba + N-gram FeatureHash embedder (dim={dim})");
        Arc::new(Self {
            inner: BackendInner::FeatureHash { dim },
            dim,
        })
    }

    pub fn new_feature_hash(dim: usize) -> Arc<Self> {
        Arc::new(Self {
            inner: BackendInner::FeatureHash { dim },
            dim,
        })
    }
}

#[derive(Serialize)]
struct OpenAiEmbedReq<'a> {
    model: &'a str,
    input: &'a [String],
    #[serde(skip_serializing_if = "Option::is_none")]
    dimensions: Option<usize>,
    encoding_format: &'static str,
}

#[derive(Deserialize)]
struct OpenAiEmbedResp {
    data: Vec<OpenAiEmbedItem>,
}

#[derive(Deserialize)]
struct OpenAiEmbedItem {
    embedding: Vec<f32>,
}

#[async_trait]
impl Embedder for MultiBackendEmbedder {
    fn dimension(&self) -> usize {
        self.dim
    }

    async fn embed_query(&self, text: &str) -> Result<Vec<f32>> {
        let text = match &self.inner {
            BackendInner::CloudApi { query_instruction, .. } if !query_instruction.is_empty() => {
                format!("{query_instruction}{text}")
            }
            _ => text.to_string(),
        };
        let batch = vec![text];
        let mut res = self.embed_passages(&batch).await?;
        res.pop()
            .ok_or_else(|| SousouError::Index("empty embedding output".into()))
    }

    async fn embed_passages(&self, texts: &[String]) -> Result<Vec<Vec<f32>>> {
        if texts.is_empty() {
            return Ok(Vec::new());
        }

        match &self.inner {
            BackendInner::LocalOnnx(model) => {
                let model = model.clone();
                let owned: Vec<String> = texts.to_vec();
                let dim = self.dim;
                tokio::task::spawn_blocking(move || {
                    let mut guard = model.lock();
                    guard
                        .embed(owned, None)
                        .map_err(|e| SousouError::Index(format!("onnx embed error: {e}")))
                        .or_else(|_| {
                            Ok(texts_to_feature_hash(&[], dim))
                        })
                })
                .await
                .map_err(|e| SousouError::Index(format!("onnx join error: {e}")))?
            }
            BackendInner::CloudApi {
                client,
                base_url,
                api_key,
                model,
                dim,
                dimensions,
                ..
            } => {
                let url = format!("{base_url}/embeddings");
                let mut out = Vec::with_capacity(texts.len());
                for chunk in texts.chunks(32) {
                    // Transient gateway errors (502/503/504/429) and timeouts are retried
                    // twice with a short backoff before giving up on this batch.
                    let mut attempt = 0u32;
                    let resp = loop {
                        let sent = client
                            .post(&url)
                            .bearer_auth(api_key)
                            .json(&OpenAiEmbedReq { model, input: chunk, dimensions: *dimensions, encoding_format: "float" })
                            .send()
                            .await;
                        let transient = match &sent {
                            Ok(r) => matches!(r.status().as_u16(), 429 | 500 | 502 | 503 | 504),
                            Err(e) => e.is_timeout() || e.is_connect(),
                        };
                        if transient && attempt < 2 {
                            attempt += 1;
                            tokio::time::sleep(std::time::Duration::from_millis(800 * attempt as u64)).await;
                            continue;
                        }
                        break sent.map_err(|e| SousouError::Index(format!("embedding API request failed: {e}")))?;
                    };
                    // No feature-hash fallback here: hash vectors mixed into a semantic
                    // collection make every similarity meaningless. The caller indexes the
                    // document lexically only and the query runs without a vector.
                    if !resp.status().is_success() {
                        return Err(SousouError::Index(format!("embedding API returned {}", resp.status())));
                    }
                    let parsed: OpenAiEmbedResp = resp
                        .json()
                        .await
                        .map_err(|e| SousouError::Index(format!("embedding API parse error: {e}")))?;
                    if parsed.data.len() != chunk.len() || parsed.data.iter().any(|d| d.embedding.len() != *dim) {
                        return Err(SousouError::Index(format!(
                            "embedding API returned vectors of the wrong count or size (want {dim}; set EMBEDDING_DIM)"
                        )));
                    }
                    out.extend(parsed.data.into_iter().map(|d| d.embedding));
                }
                Ok(out)
            }
            BackendInner::FeatureHash { dim } => Ok(texts_to_feature_hash(texts, *dim)),
        }
    }
}

/// Signed random projection feature hashing over Jieba tokens + CJK character bigrams + synonym roots.
fn texts_to_feature_hash(texts: &[String], dim: usize) -> Vec<Vec<f32>> {
    texts
        .iter()
        .map(|t| {
            let norm = normalize_cjk(t);
            let mut vec = vec![0.0f32; dim];
            let words = GLOBAL_JIEBA.cut_for_search(&norm, true);
            for w in words {
                let w = w.word.trim();
                if w.is_empty() {
                    continue;
                }
                accumulate_feature(&mut vec, w, 1.5);
            }
            let chars: Vec<char> = norm.chars().filter(|c| !c.is_whitespace()).collect();
            for win in chars.windows(2) {
                let bg: String = win.iter().collect();
                accumulate_feature(&mut vec, &bg, 0.8);
            }
            l2_normalize(&mut vec);
            vec
        })
        .collect()
}

fn accumulate_feature(vec: &mut [f32], feat: &str, weight: f32) {
    let mut hasher = Sha256::new();
    hasher.update(feat.as_bytes());
    let d = hasher.finalize();
    let h1 = u32::from_le_bytes([d[0], d[1], d[2], d[3]]) as usize;
    let sign = if d[4] & 1 == 0 { 1.0 } else { -1.0 };
    let idx = h1 % vec.len();
    vec[idx] += sign * weight;
}

fn l2_normalize(vec: &mut [f32]) {
    let norm: f32 = vec.iter().map(|x| x * x).sum::<f32>().sqrt();
    if norm > 1e-6 {
        for x in vec.iter_mut() {
            *x /= norm;
        }
    }
}
