use crate::video_vertical::{expand_synonyms, extract_media_codes, infer_nsfw_content, SafetySentinel};
use sousou_core::{Embedder, HydratedQuery, Result, SearchRequest, StorageRepository};
use std::collections::HashMap;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

/// How long a search waits for its query vector. A slow or unreachable embedding API then
/// costs one search its semantic half (it runs lexical-only) instead of stalling it.
const QUERY_VECTOR_TIMEOUT: Duration = Duration::from_millis(1500);
/// Popular searches repeat; their vectors are kept (cleared wholesale when full).
const QUERY_VECTOR_CACHE_MAX: usize = 20_000;
static QUERY_VECTORS: LazyLock<parking_lot::Mutex<HashMap<String, Arc<Vec<f32>>>>> =
    LazyLock::new(|| parking_lot::Mutex::new(HashMap::new()));

/// The query's vector: from cache, or from the embedder within `QUERY_VECTOR_TIMEOUT`.
/// A call that runs past the limit keeps going in the background and fills the cache, so
/// the next search for the same words gets its semantic half.
pub async fn cached_query_vector(emb: Arc<dyn Embedder>, text: &str) -> Option<Vec<f32>> {
    if let Some(v) = QUERY_VECTORS.lock().get(text) {
        return Some(v.as_ref().clone());
    }
    let key = text.to_string();
    let task = tokio::spawn(async move {
        let v = emb.embed_query(&key).await.ok()?;
        let mut cache = QUERY_VECTORS.lock();
        if cache.len() >= QUERY_VECTOR_CACHE_MAX {
            cache.clear();
        }
        cache.insert(key, Arc::new(v.clone()));
        Some(v)
    });
    tokio::time::timeout(QUERY_VECTOR_TIMEOUT, task).await.ok()?.ok()?
}

/// High-frequency Traditional -> Simplified Chinese character normalization table
/// covering common Telegram search terms (社群/视频/资源/金融/科技/番号词汇).
pub fn normalize_cjk(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        let mapped = match ch {
            '頻' => '频', '道' => '道', '群' => '群', '組' => '组', '視' => '视', '資' => '资',
            '源' => '源', '電' => '电', '影' => '影', '動' => '动', '漫' => '漫', '無' => '无',
            '碼' => '码', '國' => '国', '產' => '产', '亞' => '亚', '洲' => '洲', '歐' => '欧',
            '美' => '美', '倫' => '伦', '理' => '理', '劇' => '剧', '情' => '情', '線' => '线',
            '觀' => '观', '看' => '看', '長' => '长', '處' => '处', '絲' => '丝', '襪' => '袜',
            '雙' => '双', '飛' => '飞', '網' => '网', '紅' => '红', '洩' => '泄', '門' => '门',
            '幣' => '币', '鏈' => '链', '區' => '区', '塊' => '块', '錢' => '钱', '實' => '实',
            '戰' => '战', '開' => '开', '發' => '发', '軟' => '软', '體' => '体', '學' => '学',
            '習' => '习', '課' => '课', '程' => '程', '書' => '书', '籍' => '籍', '圖' => '图',
            '語' => '语', '數' => '数', '據' => '据', '庫' => '库', '號' => '号', '會' => '会',
            '員' => '员', '專' => '专', '屬' => '属', '極' => '极', '速' => '速', '搜' => '搜',
            '索' => '索', '機' => '机', '器' => '器', '論' => '论', '壇' => '坛', '導' => '导',
            '航' => '航', '薦' => '荐', '熱' => '热', '點' => '点', '選' => '选', '輯' => '辑',
            c => c.to_ascii_lowercase(),
        };
        out.push(mapped);
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub struct QueryHydrator {
    storage: Arc<dyn StorageRepository>,
    embedder: Option<Arc<dyn Embedder>>,
}

impl QueryHydrator {
    pub fn new(storage: Arc<dyn StorageRepository>, embedder: Option<Arc<dyn Embedder>>) -> Self {
        Self { storage, embedder }
    }

    pub async fn hydrate(&self, req: &SearchRequest) -> Result<HydratedQuery> {
        SafetySentinel::check_query(&req.raw_query)?;

        let mut working = req.raw_query.trim().to_string();
        let mut forced_peer_username = None;

        // Parse optional `chat:@username` or `from:username` operator
        let mut kept_parts = Vec::new();
        for tok in working.split_whitespace() {
            if let Some(rest) = tok.strip_prefix("chat:").or_else(|| tok.strip_prefix("from:")) {
                let clean = rest.trim_start_matches('@').to_ascii_lowercase();
                if !clean.is_empty() {
                    forced_peer_username = Some(clean);
                    continue;
                }
            }
            kept_parts.push(tok);
        }
        working = kept_parts.join(" ");

        let extracted_codes = extract_media_codes(&working);
        let normalized_text = normalize_cjk(&working);
        let expanded_terms = expand_synonyms(&normalized_text);
        let inferred_nsfw_intent = infer_nsfw_content(&normalized_text, &extracted_codes);

        let user_category_affinity = if let Some(uid) = req.tg_user_id {
            self.storage.get_user_category_affinity(uid).await.unwrap_or_default()
        } else {
            Default::default()
        };
        // Taste for adult content: read it, and let an adult search count toward it.
        let adult_affinity = match req.tg_user_id {
            Some(uid) => {
                if inferred_nsfw_intent {
                    let _ = self.storage.record_adult_signal(uid, true, 1).await;
                }
                self.storage.get_adult_affinity(uid).await.ok()
            }
            None => None,
        };

        let query_vector = match &self.embedder {
            Some(emb) if !normalized_text.is_empty() => cached_query_vector(emb.clone(), &normalized_text).await,
            _ => None,
        };

        Ok(HydratedQuery {
            raw_query: req.raw_query.clone(),
            normalized_text,
            expanded_terms,
            extracted_codes,
            query_vector,
            inferred_nsfw_intent,
            user_category_affinity,
            forced_peer_username,
            adult_affinity,
        })
    }
}

#[cfg(test)]
mod query_vector_tests {
    use super::cached_query_vector;
    use std::sync::Arc;
    use async_trait::async_trait;
    use sousou_core::{Embedder, Result};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    struct Slow {
        delay: Duration,
        calls: AtomicUsize,
    }

    #[async_trait]
    impl Embedder for Slow {
        fn dimension(&self) -> usize {
            4
        }
        async fn embed_query(&self, _text: &str) -> Result<Vec<f32>> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            tokio::time::sleep(self.delay).await;
            Ok(vec![0.5; 4])
        }
        async fn embed_passages(&self, texts: &[String]) -> Result<Vec<Vec<f32>>> {
            Ok(texts.iter().map(|_| vec![0.5; 4]).collect())
        }
    }

    #[tokio::test]
    async fn repeated_queries_hit_the_cache_and_a_stalled_api_does_not_stall_search() {
        let fast = Arc::new(Slow { delay: Duration::from_millis(1), calls: AtomicUsize::new(0) });
        assert!(cached_query_vector(fast.clone(), "缓存测试 一").await.is_some());
        assert!(cached_query_vector(fast.clone(), "缓存测试 一").await.is_some());
        assert_eq!(fast.calls.load(Ordering::SeqCst), 1, "second search served from cache");

        let stalled = Arc::new(Slow { delay: Duration::from_secs(30), calls: AtomicUsize::new(0) });
        let started = std::time::Instant::now();
        assert!(cached_query_vector(stalled, "超时测试 二").await.is_none(), "falls back to lexical-only");
        assert!(started.elapsed() < Duration::from_secs(3));

        // A slow-but-finishing call fills the cache for the next search.
        let slowish = Arc::new(Slow { delay: Duration::from_millis(1800), calls: AtomicUsize::new(0) });
        assert!(cached_query_vector(slowish.clone(), "迟到测试 三").await.is_none(), "too slow this time");
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert!(cached_query_vector(slowish.clone(), "迟到测试 三").await.is_some(), "cached when it arrived");
        assert_eq!(slowish.calls.load(Ordering::SeqCst), 1);
    }
}
