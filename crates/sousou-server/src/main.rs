use sousou_admin::{run_admin_server, AdminState};
use sousou_bot::MultiBotOrchestrator;
use sousou_core::AppConfig;
use sousou_crawler::ThreeChannelCrawler;
use sousou_index::{seed::seed_demo_ecosystem, SearchEngine};
use sousou_storage::connect_or_fallback;
use tokio::sync::watch;
use tokio::time::{sleep, Duration};
use tracing::info;
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let config = AppConfig::from_env();
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| EnvFilter::new("info,sousou=debug")),
        )
        .init();

    info!("Booting SouSou (搜搜) Rust Hybrid Telegram Search Engine...");

    // 1. Storage Layer (PostgreSQL + Redis, or seamless embedded MemoryStorage fallback)
    let storage = connect_or_fallback(&config).await;

    // 2. Hybrid Search Engine (Tantivy Jieba/CJK/Code Index + Local ONNX / API Embedder + Qdrant + Home-Mixer)
    let engine = SearchEngine::initialize(&config, storage).await?;
    match engine.storage.get_setting(sousou_algo::keywords::SETTINGS_KEY).await {
        Ok(Some(value)) => match serde_json::from_value::<sousou_algo::keywords::KeywordSets>(value) {
            Ok(sets) => {
                sousou_algo::keywords::replace(sets);
                info!("Restored prohibited-keyword lists edited in the admin console");
            }
            Err(e) => tracing::warn!("Ignoring unreadable keyword lists: {e}"),
        },
        Ok(None) => {}
        Err(e) => tracing::warn!("Could not load keyword lists: {e}"),
    }
    match engine.load_persisted_weights().await {
        Ok(true) => info!("Restored ranking weights saved from the admin console"),
        Ok(false) => {}
        Err(e) => tracing::warn!("Could not load persisted ranking weights: {e}"),
    }

    // Seed showcase data on an empty store so the White-box Explain UI works out-of-the-box
    // locally. Off by default when a real DATABASE_URL is configured (see SEED_DEMO_DATA).
    if config.seed_demo_data {
        seed_demo_ecosystem(&engine).await?;
    }

    // 3. Three-Channel Anti-Ban Crawler (t.me/s/ Web Mirror + MTProto Public Enrich + <450 Resident Pool)
    let crawler = ThreeChannelCrawler::new(&config, engine.clone()).await;

    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    if config.crawler_enabled {
        crawler.spawn_workers(config.crawler_concurrency, shutdown_rx.clone());
    } else {
        info!("Crawler paused (CRAWLER_ENABLED=false): nothing is fetched, queued tasks wait");
        sousou_core::heartbeat::ok("crawler", "已暂停（CRAWLER_ENABLED=false）".to_string());
    }

    // 4. Periodic TGCred PageRank & Impersonation Scam Detector Cron Job
    {
        let eng = engine.clone();
        let mut rx = shutdown_rx.clone();
        let interval_secs = config.tgcred_recompute_interval_secs.max(60);
        tokio::spawn(async move {
            // First pass shortly after boot (crawlers have had a moment to add edges), then
            // on the interval. Waiting a full interval first meant frequent deploys kept every
            // channel at its 0.20 placeholder forever.
            let mut wait = Duration::from_secs(120);
            loop {
                tokio::select! {
                    _ = rx.changed() => break,
                    _ = sleep(wait) => {
                        match eng.recompute_tgcred_graph().await {
                            Ok(n) => info!("TGCred graph authority recomputed across {n} peers"),
                            Err(e) => {
                                tracing::warn!("TGCred recompute failed: {e}");
                                sousou_core::heartbeat::err("tgcred", e);
                            }
                        }
                        wait = Duration::from_secs(interval_secs);
                    }
                }
            }
        });
    }

    // 5. Multi-Bot Matrix Frontend (`SafeIos` Main Bot + `FullAccess` Unrestricted Video Sub-Bots)
    let bot_orchestrator = MultiBotOrchestrator::new(config.clone(), engine.clone());
    bot_orchestrator.spawn_all(shutdown_rx);

    // 6. Axum Web Admin API & White-Box Explain Console
    let admin_state = AdminState {
        config,
        engine,
        crawler,
    };

    tokio::select! {
        res = run_admin_server(admin_state) => {
            res?;
        }
        _ = tokio::signal::ctrl_c() => {
            info!("Received Ctrl+C; initiating graceful shutdown...");
            let _ = shutdown_tx.send(true);
        }
    }

    Ok(())
}
