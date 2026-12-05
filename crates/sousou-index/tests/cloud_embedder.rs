//! The cloud embedder against a mock OpenAI-compatible /embeddings endpoint.

use sousou_core::{AppConfig, Embedder, EmbeddingMode};
use sousou_index::MultiBackendEmbedder;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// Serves `status` with `dim`-sized vectors; records every request body.
async fn mock(status: u16, dim: usize) -> (String, Arc<Mutex<Vec<serde_json::Value>>>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let seen2 = seen.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else { return };
            let mut buf = vec![0u8; 65536];
            let mut n = 0;
            // Read headers + body (Content-Length) of one request.
            loop {
                let r = sock.read(&mut buf[n..]).await.unwrap_or(0);
                if r == 0 { break; }
                n += r;
                let text = String::from_utf8_lossy(&buf[..n]);
                if let Some(h) = text.find("\r\n\r\n") {
                    let len = text[..h].lines().find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap_or(0))).unwrap_or(0);
                    if n >= h + 4 + len { break; }
                }
            }
            let text = String::from_utf8_lossy(&buf[..n]).to_string();
            let body: serde_json::Value = serde_json::from_str(&text[text.find("\r\n\r\n").unwrap() + 4..]).unwrap_or_default();
            let count = body["input"].as_array().map(|a| a.len()).unwrap_or(0);
            seen2.lock().unwrap().push(body);
            let data: Vec<_> = (0..count).map(|i| serde_json::json!({"embedding": vec![0.1f32 + i as f32; dim]})).collect();
            let resp_body = serde_json::json!({ "data": data }).to_string();
            let resp = format!("HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{resp_body}", resp_body.len());
            let _ = sock.write_all(resp.as_bytes()).await;
        }
    });
    (format!("http://{addr}"), seen)
}

fn config(base: &str) -> AppConfig {
    let mut cfg = AppConfig::from_env();
    cfg.embedding_mode = EmbeddingMode::CloudApi;
    cfg.embedding_api_base = base.into();
    cfg.embedding_api_key = "k".into();
    cfg.embedding_api_model = "text-embedding-qwen3-8b".into();
    cfg.embedding_dim = 8;
    cfg.embedding_api_dimensions = Some(8);
    cfg.embedding_query_instruction = "Instruct: find channels\nQuery: ".into();
    cfg
}

#[tokio::test]
async fn queries_get_the_instruction_and_documents_do_not() {
    let (base, seen) = mock(200, 8).await;
    let emb = MultiBackendEmbedder::from_config(&config(&base));
    assert_eq!(emb.embed_query("翻墙").await.unwrap().len(), 8);
    assert_eq!(emb.embed_passages(&["机场 VPN 梯子".to_string()]).await.unwrap().len(), 1);
    let seen = seen.lock().unwrap();
    assert_eq!(seen[0]["input"][0], "Instruct: find channels\nQuery: 翻墙");
    assert_eq!(seen[0]["dimensions"], 8);
    assert_eq!(seen[1]["input"][0], "机场 VPN 梯子", "documents are embedded as-is");
}

/// Fails the first `fail` requests with `status`, then serves `dim`-sized vectors.
async fn flaky(status: u16, fail: usize, dim: usize) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let n = Arc::new(Mutex::new(0usize));
    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else { return };
            let mut buf = vec![0u8; 65536];
            let _ = sock.read(&mut buf).await;
            let count = {
                let mut c = n.lock().unwrap();
                *c += 1;
                *c
            };
            let resp = if count <= fail {
                format!("HTTP/1.1 {status} X\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
            } else {
                let body = serde_json::json!({ "data": [{ "embedding": vec![0.5f32; dim] }] }).to_string();
                format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())
            };
            let _ = sock.write_all(resp.as_bytes()).await;
        }
    });
    format!("http://{addr}")
}

#[tokio::test]
async fn transient_gateway_errors_are_retried() {
    let emb = MultiBackendEmbedder::from_config(&config(&flaky(502, 2, 8).await));
    assert_eq!(emb.embed_query("翻墙").await.unwrap().len(), 8, "two 502s, then success");
    let emb = MultiBackendEmbedder::from_config(&config(&flaky(502, 3, 8).await));
    assert!(emb.embed_query("翻墙").await.is_err(), "gives up after two retries");
}

#[tokio::test]
async fn an_api_error_is_an_error_not_hash_vectors() {
    let (base, _) = mock(500, 8).await;
    let emb = MultiBackendEmbedder::from_config(&config(&base));
    assert!(emb.embed_query("翻墙").await.is_err());
    // Vectors of the wrong size (model / EMBEDDING_DIM mismatch) are rejected too.
    let (base, _) = mock(200, 16).await;
    let emb = MultiBackendEmbedder::from_config(&config(&base));
    assert!(emb.embed_passages(&["x".to_string()]).await.is_err());
}
