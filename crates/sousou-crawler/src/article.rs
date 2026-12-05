use chrono::Utc;
use scraper::{Html, Selector};
use sha2::{Digest, Sha256};
use sousou_core::{DocKind, IndexedDocument, MediaMeta, Result, SousouError};
use std::time::Duration;

/// Fetches and parses `telegra.ph` and Instant View articles into clean searchable documents.
pub struct ArticleExtractor {
    http: reqwest::Client,
}

impl Default for ArticleExtractor {
    fn default() -> Self {
        Self::new()
    }
}

impl ArticleExtractor {
    pub fn new() -> Self {
        let http = reqwest::Client::builder()
            .user_agent("Mozilla/5.0 (compatible; SouSouBot/1.0; +https://t.me)")
            .timeout(Duration::from_secs(12))
            .build()
            .unwrap_or_default();
        Self { http }
    }

    pub async fn fetch_article(&self, url: &str, source_peer_id: i64, source_peer_title: &str) -> Result<IndexedDocument> {
        let html_str = self
            .http
            .get(url)
            .send()
            .await
            .map_err(|e| SousouError::Crawler(format!("article http failed ({url}): {e}")))?
            .text()
            .await
            .map_err(|e| SousouError::Crawler(format!("article body read failed: {e}")))?;

        Ok(Self::parse_article_html(
            url,
            &html_str,
            source_peer_id,
            source_peer_title,
        ))
    }

    pub fn parse_article_html(
        url: &str,
        html_str: &str,
        source_peer_id: i64,
        source_peer_title: &str,
    ) -> IndexedDocument {
        let dom = Html::parse_document(html_str);
        let h1_sel = Selector::parse("header h1, h1, title").unwrap();
        let author_sel = Selector::parse("header address a, header address, meta[name='author']").unwrap();
        let body_sel = Selector::parse("article.tl_article_content, article, main, body").unwrap();

        let title = dom
            .select(&h1_sel)
            .next()
            .map(|el| el.text().collect::<Vec<_>>().join(" ").trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| url.to_string());

        let author = dom
            .select(&author_sel)
            .next()
            .map(|el| el.text().collect::<Vec<_>>().join(" ").trim().to_string())
            .filter(|s| !s.is_empty());

        let raw_body = dom
            .select(&body_sel)
            .next()
            .map(|el| el.text().collect::<Vec<_>>().join(" "))
            .unwrap_or_default();
        let clean_body: String = raw_body
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .take(6000)
            .collect();

        let mut hasher = Sha256::new();
        hasher.update(url.as_bytes());
        let id_hex = hex::encode(&hasher.finalize()[..8]);

        IndexedDocument {
            doc_id: format!("article:{id_hex}"),
            doc_kind: DocKind::Article,
            peer_id: source_peer_id,
            peer_username: None,
            peer_title: if source_peer_title.is_empty() {
                "Telegraph 精选专栏".to_string()
            } else {
                source_peer_title.to_string()
            },
            message_id: None,
            url: url.to_string(),
            title,
            body: clean_body,
            media_codes: Vec::new(),
            media_meta: MediaMeta {
                author,
                ..Default::default()
            },
            media_fingerprint: 0,
            is_nsfw: false,
            has_vector: true,
            views: 0,
            forwards: 0,
            replies: 0,
            impressions: 0,
            clicks: 0,
            simhash: 0,
            published_at: Utc::now(),
            indexed_at: Utc::now(),
        }
    }
}
