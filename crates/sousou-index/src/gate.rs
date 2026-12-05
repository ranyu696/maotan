use sousou_algo::{keywords, SafetySentinel};
use sousou_core::{DocKind, IndexedDocument, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GateDecision {
    /// Drop low-value chatter / noise ("111", "签到", empty stickers) before touching disk.
    DropLowValueNoise,
    /// Index in Tantivy BM25 lexical engine only (saves ~90% vector compute & RAM).
    LexicalOnly,
    /// High-value asset (Channel/Group card, Video, File, Article, or viral post) -> Lexical + Dense Vector!
    FullHybridVector,
}

/// Enforces zero-tolerance safety red-lines and selective vectorization economics.
pub struct ValueGate;

impl ValueGate {
    pub fn inspect(doc: &IndexedDocument) -> Result<GateDecision> {
        // 1. Hard safety red-line check (CSAM / severe abuse zero-tolerance)
        SafetySentinel::check_text(&doc.title)?;
        SafetySentinel::check_text(&doc.body)?;

        let combined_chars = doc.title.trim().chars().count() + doc.body.trim().chars().count();

        // 2. Always keep and vectorize Channel & Group directory cards
        if matches!(doc.doc_kind, DocKind::Channel | DocKind::Group) {
            return Ok(GateDecision::FullHybridVector);
        }

        // 3. Filter pure group chatter / noise posts when there is no media or code
        if doc.doc_kind == DocKind::Post
            && doc.media_codes.is_empty()
            && !doc.media_meta.has_direct_media
            && combined_chars < 8
        {
            return Ok(GateDecision::DropLowValueNoise);
        }

        // 4. Ads, not content: "join my group to watch" bait, posts marked as ads, and link
        //    lists pointing at other chats.
        if !matches!(doc.doc_kind, DocKind::Channel | DocKind::Group) {
            let text = format!("{} {}", doc.title, doc.body);
            if is_lure_ad(&text) || is_promotion(&text, doc.peer_username.as_deref()) {
                return Ok(GateDecision::DropLowValueNoise);
            }
        }

        let trivial_phrases = ["签到", "早安", "晚安", "111", "666", "顶一下", "沙发"];
        if doc.doc_kind == DocKind::Post && combined_chars <= 12 {
            let trimmed = doc.body.trim();
            if trivial_phrases.iter().any(|p| trimmed == *p) {
                return Ok(GateDecision::DropLowValueNoise);
            }
        }

        // 5. Selective Vectorization: Videos, Files, Articles, coded media, or high-view long posts
        let high_value = matches!(
            doc.doc_kind,
            DocKind::Video | DocKind::File | DocKind::Article
        ) || !doc.media_codes.is_empty()
            || (combined_chars >= 90 && doc.views >= 300);

        if high_value {
            Ok(GateDecision::FullHybridVector)
        } else {
            Ok(GateDecision::LexicalOnly)
        }
    }
}
/// A short post whose point is getting people into another chat: lure wording (editable
/// 引流广告词 list) plus a join link or 加群/进群/入群, and little text of its own.
pub fn is_lure_ad(text: &str) -> bool {
    let lower = text.to_lowercase();
    let has_join = lower.contains("t.me/+") || lower.contains("t.me/joinchat") || ["加群", "进群", "入群"].iter().any(|w| lower.contains(w));
    if !has_join || keywords::find_term(&lower, &keywords::current().ad_lure).is_none() {
        return false;
    }
    let own_text: usize = lower
        .split_whitespace()
        .filter(|w| !w.contains("t.me/") && !w.starts_with("http") && !w.starts_with('@'))
        .map(|w| w.chars().filter(|c| c.is_alphanumeric()).count())
        .sum();
    own_text < 160
}

/// Explicitly marked as an ad (editable 广告标记词), or a list of links to *other* chats
/// with almost no text of its own. Links to the channel's own posts (an episode index)
/// do not count.
pub fn is_promotion(text: &str, own_username: Option<&str>) -> bool {
    let lower = text.to_lowercase();
    if keywords::find_term(&lower, &keywords::current().ad_marker).is_some() {
        return true;
    }
    let targets = external_targets(&lower, own_username);
    targets >= 3 && own_text_chars(&lower) <= 15 * targets
}

/// Links and @handles in `text` (lowercased) that point at a chat other than `own_username`.
pub fn external_targets(lower: &str, own_username: Option<&str>) -> usize {
    let own = own_username.map(|u| u.trim_start_matches('@').to_lowercase()).filter(|u| !u.is_empty());
    let is_own = |name: &str| own.as_deref().is_some_and(|o| name.trim_end_matches(|c: char| !c.is_alphanumeric() && c != '_') == o);
    lower
        .split(|c: char| c.is_whitespace() || matches!(c, '，' | '。' | '：' | '、' | '|' | '（' | '）' | '【' | '】'))
        .filter(|w| {
            if let Some(i) = w.find("t.me/") {
                let rest = &w[i + 5..];
                let name = rest.split('/').next().unwrap_or("");
                return rest.starts_with('+') || rest.starts_with("joinchat") || !is_own(name);
            }
            if let Some(handle) = w.strip_prefix('@') {
                return handle.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '_').count() >= 4 && !is_own(handle);
            }
            w.starts_with("http")
        })
        .count()
}

/// Whether `text` names the channel itself (its own post, not someone else's copy).
pub fn mentions_self(text: &str, own_username: Option<&str>) -> bool {
    let Some(u) = own_username.map(|u| u.trim_start_matches('@').to_lowercase()).filter(|u| !u.is_empty()) else {
        return false;
    };
    let lower = text.to_lowercase();
    lower.contains(&format!("@{u}")) || lower.contains(&format!("t.me/{u}"))
}

fn own_text_chars(lower: &str) -> usize {
    lower
        .split_whitespace()
        .filter(|w| !w.contains("t.me/") && !w.starts_with("http") && !w.starts_with('@'))
        .map(|w| w.chars().filter(|c| c.is_alphanumeric()).count())
        .sum()
}

#[cfg(test)]
mod promotion_tests {
    use super::*;

    #[test]
    fn marked_ads_and_link_lists_are_promotions_but_episode_indexes_are_not() {
        assert!(is_promotion("我已经加入SOSO频道联盟,您可以自助向我的频道投放广告 👇", Some("chigua")));
        assert!(is_promotion("#付费广告 东南亚顶级平台 不限ip", None));
        // A navigation post: mostly links to other chats.
        assert!(is_promotion(
            "导航： 👇 👇 https://t.me/xyokx 🌿 @btlot 夏夜淫梦 🍃 https://t.me/+29mwhYscJL1lM2Y9 超级现场 🚷 意外车祸监控 t.me/kxiha",
            Some("guaiqi")
        ));
        // An episode index linking to the channel's own posts is content.
        assert!(!is_promotion("第1集 t.me/mydrama/11 第2集 t.me/mydrama/12 第3集 t.me/mydrama/13 第4集 t.me/mydrama/14", Some("mydrama")));
        // A real post with a couple of links.
        assert!(!is_promotion("今天聊聊 Rust 的异步运行时，源码见 https://github.com/tokio-rs/tokio ，讨论群 @rust_cn", Some("rustnews")));
    }
}

#[cfg(test)]
mod lure_tests {
    use super::is_lure_ad;

    #[test]
    fn join_to_watch_bait_is_an_ad_but_content_with_a_link_is_not() {
        // The production post reported by the operator (t.me/gaoxiaol/1705).
        assert!(is_lure_ad("🔥🔥🔥 04年同学聚会变成多人淫趴，资源太敏感，频道不能发，自行加群搜索观看吧 👇👇👇 https://t.me/+p1Jq4GnK42hiYjg1"));
        assert!(is_lure_ad("完整版加群观看 👉 t.me/joinchat/AAAA"));
        // A real post that happens to mention a group.
        assert!(!is_lure_ad("今天更新了第 12 集，画质 1080P，欢迎加群讨论剧情 @drama_chat"));
        // Lure wording but no way to join anything.
        assert!(!is_lure_ad("这个话题太敏感，频道不能发，大家理解一下"));
        // A long article that ends with a group link keeps its content.
        let long = format!("{} 完整版进群观看 t.me/+abc", "这是一篇很长的影评正文，".repeat(20));
        assert!(!is_lure_ad(&long));
    }
}
