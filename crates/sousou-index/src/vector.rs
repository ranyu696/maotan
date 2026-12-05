use async_trait::async_trait;
use dashmap::DashMap;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sousou_core::*;
use tracing::{info, warn};
use uuid::Uuid;

/// Qdrant Vector Search Engine client (with seamless embedded in-memory cosine index fallback
/// when Qdrant Docker service is offline during local testing).
pub struct HybridVectorStore {
    http: reqwest::Client,
    qdrant_http_base: Option<String>,
    collection: String,
    dim: usize,
    fallback_mem: DashMap<String, (Vec<f32>, IndexedDocument)>,
}

#[derive(Deserialize)]
struct QdrantSearchResponse {
    result: Vec<QdrantScoredPoint>,
}

#[derive(Deserialize)]
struct QdrantScoredPoint {
    score: f64,
    payload: Option<serde_json::Value>,
}

#[derive(Serialize)]
struct QdrantUpsertBody<'a> {
    points: Vec<QdrantPoint<'a>>,
}

#[derive(Serialize)]
struct QdrantPoint<'a> {
    id: String,
    vector: &'a [f32],
    payload: serde_json::Value,
}

impl HybridVectorStore {
    pub async fn connect_or_fallback(
        qdrant_url: Option<&str>,
        collection: &str,
        dim: usize,
    ) -> Self {
        let http = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(3))
            .build()
            .unwrap_or_default();

        let mut active_base = None;
        if let Some(raw_url) = qdrant_url {
            // Normalize gRPC :6334 URL to Qdrant REST :6333 automatically if needed
            let rest_url = raw_url.replace(":6334", ":6333").trim_end_matches('/').to_string();
            let col_endpoint = format!("{rest_url}/collections/{collection}");
            let create_body = json!({
                "vectors": {
                    "size": dim,
                    "distance": "Cosine"
                }
            });

            match http.get(&col_endpoint).send().await {
                Ok(resp) if resp.status().is_success() => {
                    info!("Connected to Qdrant vector collection '{collection}' at {rest_url}");
                    active_base = Some(rest_url);
                }
                Ok(_) => {
                    if let Ok(put_resp) = http.put(&col_endpoint).json(&create_body).send().await {
                        if put_resp.status().is_success() {
                            info!("Created Qdrant vector collection '{collection}' (dim={dim})");
                            active_base = Some(rest_url);
                        }
                    }
                }
                Err(e) => {
                    warn!("Qdrant unreachable at {rest_url} ({e}); using embedded cosine vector store");
                }
            }
        }

        Self {
            http,
            qdrant_http_base: active_base,
            collection: collection.to_string(),
            dim,
            fallback_mem: DashMap::new(),
        }
    }

    pub async fn upsert_vector(&self, doc: &IndexedDocument, vector: &[f32]) -> Result<()> {
        if vector.len() != self.dim {
            return Ok(());
        }

        if let Some(base) = &self.qdrant_http_base {
            let point_id = Uuid::new_v5(&Uuid::NAMESPACE_URL, doc.doc_id.as_bytes()).to_string();
            let payload = json!({
                "doc_kind": doc.doc_kind.as_str(),
                "doc": doc,
            });
            let body = QdrantUpsertBody {
                points: vec![QdrantPoint {
                    id: point_id,
                    vector,
                    payload,
                }],
            };
            let url = format!("{base}/collections/{}/points?wait=true", self.collection);
            if let Ok(resp) = self.http.put(&url).json(&body).send().await {
                if resp.status().is_success() {
                    return Ok(());
                }
            }
        }

        self.fallback_mem
            .insert(doc.doc_id.clone(), (vector.to_vec(), doc.clone()));
        Ok(())
    }

    /// Deletes vectors for the given documents from Qdrant (and the embedded fallback).
    pub async fn remove_documents(&self, doc_ids: &[String]) -> Result<()> {
        for id in doc_ids {
            self.fallback_mem.remove(id);
        }
        let Some(base) = &self.qdrant_http_base else {
            return Ok(());
        };
        if doc_ids.is_empty() {
            return Ok(());
        }
        let point_ids: Vec<String> = doc_ids
            .iter()
            .map(|id| Uuid::new_v5(&Uuid::NAMESPACE_URL, id.as_bytes()).to_string())
            .collect();
        let url = format!("{base}/collections/{}/points/delete?wait=true", self.collection);
        let resp = self
            .http
            .post(&url)
            .json(&json!({ "points": point_ids }))
            .send()
            .await
            .map_err(|e| SousouError::Index(format!("qdrant delete failed: {e}")))?;
        if !resp.status().is_success() {
            return Err(SousouError::Index(format!("qdrant delete returned {}", resp.status())));
        }
        Ok(())
    }
}

#[async_trait]
impl CandidateSource for HybridVectorStore {
    fn source_name(&self) -> &'static str {
        "qdrant_twhin_semantic"
    }

    async fn retrieve(
        &self,
        query: &HydratedQuery,
        request: &SearchRequest,
        limit: usize,
    ) -> Result<Vec<RecalledCandidate>> {
        let Some(qvec) = &query.query_vector else {
            return Ok(Vec::new());
        };
        if qvec.len() != self.dim {
            return Ok(Vec::new());
        }

        if let Some(base) = &self.qdrant_http_base {
            let mut search_req = json!({
                "vector": qvec,
                "limit": limit,
                "with_payload": true
            });
            if let Some(cat) = request.category_filter {
                search_req["filter"] = json!({
                    "must": [{ "key": "doc_kind", "match": { "value": cat.as_str() } }]
                });
            }
            let url = format!("{base}/collections/{}/points/search", self.collection);
            if let Ok(resp) = self.http.post(&url).json(&search_req).send().await {
                if let Ok(parsed) = resp.json::<QdrantSearchResponse>().await {
                    let mut hits = Vec::with_capacity(parsed.result.len());
                    for (idx, pt) in parsed.result.into_iter().enumerate() {
                        if let Some(payload) = pt.payload {
                            if let Some(doc_val) = payload.get("doc") {
                                if let Ok(doc) = serde_json::from_value::<IndexedDocument>(doc_val.clone()) {
                                    hits.push(RecalledCandidate {
                                        document: doc,
                                        lexical_rank: None,
                                        lexical_score: 0.0,
                                        vector_rank: Some(idx + 1),
                                        vector_score: pt.score.max(0.0),
                                    });
                                }
                            }
                        }
                    }
                    if !hits.is_empty() {
                        return Ok(hits);
                    }
                }
            }
        }

        // Embedded in-memory cosine similarity search
        let mut scored: Vec<(f64, IndexedDocument)> = self
            .fallback_mem
            .iter()
            .filter(|entry| {
                request
                    .category_filter
                    .map(|cat| entry.value().1.doc_kind == cat)
                    .unwrap_or(true)
            })
            .map(|entry| {
                let (vec, doc) = entry.value();
                let cos = cosine_similarity(qvec, vec);
                (cos, doc.clone())
            })
            .filter(|(cos, _)| *cos > 0.25)
            .collect();

        scored.sort_by(|a, b| b.0.total_cmp(&a.0));
        scored.truncate(limit);

        Ok(scored
            .into_iter()
            .enumerate()
            .map(|(idx, (score, document))| RecalledCandidate {
                document,
                lexical_rank: None,
                lexical_score: 0.0,
                vector_rank: Some(idx + 1),
                vector_score: score,
            })
            .collect())
    }
}

fn cosine_similarity(a: &[f32], b: &[f32]) -> f64 {
    let dot: f32 = a.iter().zip(b.iter()).map(|(x, y)| x * y).sum();
    dot as f64
}
