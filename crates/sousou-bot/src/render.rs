use sha2::{Digest, Sha256};
use sousou_core::*;
use teloxide::types::{InlineKeyboardButton, InlineKeyboardMarkup};
use url::Url;

/// Deterministic short token for a query, so pagination `callback_data` and `/start`
/// deep-link payloads stay within Telegram's 64-byte limits. The token -> query mapping
/// lives in storage (Redis in production), so buttons keep working across restarts.
pub fn query_token(query: &str) -> String {
    let mut h = Sha256::new();
    h.update(query.trim().as_bytes());
    hex::encode(&h.finalize()[..5]) // 10 hex chars
}

pub fn escape_html(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// Where a result page is shown. Groups get a compact page: fewer controls, same results.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageContext {
    Private,
    Group,
}

/// Leading decoration that crawled post titles are full of ("| ● ◆ 🔥🔥 ...").
fn is_decoration(c: char) -> bool {
    let cp = c as u32;
    c.is_whitespace()
        || "|｜●◆◇•·・-—–_#>»*~=+:：,，.。!！/\\".contains(c)
        || (0x2190..=0x2BFF).contains(&cp) // arrows, shapes, dingbats
        || (0x1F000..=0x1FAFF).contains(&cp) // emoji
        || cp == 0xFE0F
        || cp == 0x200D
}

/// Turns a raw (often first-line-of-post) title into something readable: drops leading
/// decoration and #hashtags, collapses whitespace, and truncates on a character boundary.
pub fn clean_title(raw: &str, fallback: &str, max_chars: usize) -> String {
    let words: Vec<&str> = raw.split_whitespace().filter(|w| !w.starts_with('#')).collect();
    let joined = words.join(" ");
    let trimmed = joined.trim_start_matches(is_decoration).trim_end_matches(|c: char| c.is_whitespace() || "|｜●◆•·-—".contains(c));
    let base = if trimmed.chars().filter(|c| c.is_alphanumeric()).count() < 2 { fallback.trim() } else { trimmed };
    truncate(base, max_chars)
}

fn truncate(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// 1234 -> "1234", 65_432 -> "6.5万", 210_000_000 -> "2.1亿".
pub fn format_count(n: i64) -> String {
    if n >= 100_000_000 {
        format!("{:.1}亿", n as f64 / 100_000_000.0).replace(".0亿", "亿")
    } else if n >= 10_000 {
        format!("{:.1}万", n as f64 / 10_000.0).replace(".0万", "万")
    } else {
        n.to_string()
    }
}

fn relative_age(ts: chrono::DateTime<chrono::Utc>) -> Option<String> {
    let mins = (chrono::Utc::now() - ts).num_minutes();
    if mins < 0 {
        return None;
    }
    Some(match mins {
        0..=59 => "刚刚".into(),
        60..=1439 => format!("{}小时前", mins / 60),
        1440..=43_199 => format!("{}天前", mins / 1440),
        43_200..=525_599 => format!("{}个月前", mins / 43_200),
        _ => format!("{}年前", mins / 525_600),
    })
}

fn kind_label(kind: DocKind) -> (&'static str, &'static str) {
    match kind {
        DocKind::Channel => ("📢", "频道"),
        DocKind::Group => ("👥", "群组"),
        DocKind::Video => ("🎬", "视频"),
        DocKind::File => ("📁", "文件"),
        DocKind::Audio => ("🎵", "音频"),
        DocKind::Photo => ("🖼", "图片"),
        DocKind::Article => ("📰", "文章"),
        DocKind::Post => ("📄", "帖子"),
    }
}

/// The grey second line under each result: what it is, where it is from, how big.
fn meta_line(hit: &RankedHit) -> String {
    let d = &hit.document;
    let (icon, label) = kind_label(d.doc_kind);
    let mut parts: Vec<String> = Vec::new();
    match d.doc_kind {
        DocKind::Channel | DocKind::Group => {
            parts.push(label.to_string());
            if hit.peer_member_count > 0 {
                parts.push(format!("{}人", format_count(hit.peer_member_count as i64)));
            }
            if let Some(u) = &d.peer_username {
                parts.push(format!("@{u}"));
            }
        }
        DocKind::Video => {
            if let Some(dur) = d.media_meta.human_duration() {
                // "01:59:00" -> "1:59:00", "00:38" -> "0:38"
                let dur = if dur.len() > 4 && dur.starts_with('0') { dur[1..].to_string() } else { dur };
                parts.push(dur);
            }
            if let Some(sz) = d.media_meta.human_size() {
                parts.push(sz);
            }
            if d.media_meta.is_hd_or_4k() {
                parts.push("1080P+".into());
            }
            if d.media_meta.has_chinese_sub {
                parts.push("中字".into());
            }
            parts.push(truncate(&d.peer_title, 12));
        }
        _ => {
            parts.push(truncate(&d.peer_title, 12));
            if d.views > 0 {
                parts.push(format!("{}次浏览", format_count(d.views as i64)));
            }
            if let Some(age) = relative_age(d.published_at) {
                parts.push(age);
            }
        }
    }
    if hit.folded_similar_count > 0 {
        parts.push(format!("{} 个同源已合并", hit.folded_similar_count));
    }
    let mut line = format!("{icon} {}", escape_html(&parts.join(" · ")));
    if hit.impersonation_warning {
        line.push_str(" · ⚠️ <b>疑似高仿</b>");
    }
    if hit.is_short_preview_clip {
        line.push_str(" · 预览片");
    }
    line
}

/// Renders one search result page (Telegram HTML) and its inline keyboard.
pub fn render_search_page(
    resp: &SearchResponse,
    req: &SearchRequest,
    qid: &str,
    companion_video_bot: Option<&str>,
    ctx: PageContext,
) -> (String, InlineKeyboardMarkup) {
    let mut html = String::with_capacity(2048);
    let query = escape_html(&truncate(resp.query.trim(), 30));
    let pages = resp.total_candidates.div_ceil(resp.page_size.max(1)).max(1);

    if resp.hits.is_empty() {
        html.push_str(&format!("🔎 <b>{query}</b>\n\n没有找到相关结果。\n"));
        html.push_str("• 换个更短的关键词，或检查番号写法（如 SSNI-888）\n");
        if ctx == PageContext::Private {
            html.push_str("• 知道相关频道？发 <code>/submit @频道名</code> 帮我们收录");
        }
    } else {
        html.push_str(&format!("🔎 <b>{query}</b> · 共 {} 个结果", resp.total_candidates));
        if resp.page > 1 {
            html.push_str(&format!(" · 第 {}/{pages} 页", resp.page));
        }
        html.push('\n');

        if let Some(ad) = &resp.top_ad {
            html.push_str(&format!(
                "\n📌 <i>广告</i> <a href=\"{}\">{}</a>\n",
                escape_html(&ad.target_url),
                escape_html(&truncate(&ad.title, 40))
            ));
        }
        html.push('\n');

        let offset = (resp.page - 1) * resp.page_size;
        for (idx, hit) in resp.hits.iter().enumerate() {
            let d = &hit.document;
            let title = clean_title(&d.title, &d.peer_title, 34);
            html.push_str(&format!(
                "{}. <a href=\"{}\">{}</a>\n    {}\n",
                offset + idx + 1,
                escape_html(&d.url),
                escape_html(&title),
                meta_line(hit)
            ));
        }
    }

    if req.bot_profile == BotProfileMode::SafeIos && resp.safe_ios_filtered_count > 0 {
        html.push_str(&format!("\n🔒 已隐藏 {} 条成人结果", resp.safe_ios_filtered_count));
        if let Some(sub_bot) = companion_video_bot {
            html.push_str(&format!("，完整结果请到 @{}", escape_html(sub_bot)));
        }
        html.push('\n');
    }

    // ---- keyboard ----
    let cat_code = req.category_filter.map(|c| c.as_str()).unwrap_or("all");
    let vsub_code = req.video_filter.code();
    let sort_code = req.sort_mode.code();
    let mark = |on: bool, label: &str| if on { format!("✓ {label}") } else { label.to_string() };
    let mut rows: Vec<Vec<InlineKeyboardButton>> = Vec::new();

    let cats = [("all", "全部"), ("video", "视频"), ("channel", "频道"), ("group", "群组")];
    // No results at all: tabs are noise. Inside a filtered tab, keep them to switch back.
    if !(resp.hits.is_empty() && cat_code == "all") {
        rows.push(
        cats.iter()
            .map(|(code, label)| {
                InlineKeyboardButton::callback(mark(*code == cat_code, label), format!("s|{qid}|{code}|all|{sort_code}|1"))
            })
            .collect(),
        );
    }

    let has_video = cat_code == "video" || resp.hits.iter().any(|h| h.document.doc_kind == DocKind::Video);
    if ctx == PageContext::Private && has_video {
        let vfilters = [("long", "长片 >15分钟"), ("hd", "高清"), ("sub", "中字")];
        rows.push(
            vfilters
                .iter()
                .map(|(vc, label)| {
                    let on = cat_code == "video" && *vc == vsub_code;
                    // tapping an active filter clears it
                    let next = if on { "all" } else { vc };
                    InlineKeyboardButton::callback(mark(on, label), format!("s|{qid}|video|{next}|{sort_code}|1"))
                })
                .collect(),
        );
    }

    if ctx == PageContext::Private && !resp.hits.is_empty() {
        let sorts = [(SortMode::Relevance, "rel", "综合"), (SortMode::Newest, "new", "最新"), (SortMode::Popular, "hot", "最热")];
        rows.push(
            sorts
                .iter()
                .map(|(mode, code, label)| {
                    InlineKeyboardButton::callback(mark(req.sort_mode == *mode, label), format!("s|{qid}|{cat_code}|{vsub_code}|{code}|1"))
                })
                .collect(),
        );
    }

    if pages > 1 {
        let mut nav = Vec::new();
        if resp.page > 1 {
            nav.push(InlineKeyboardButton::callback(
                "‹ 上一页",
                format!("s|{qid}|{cat_code}|{vsub_code}|{sort_code}|{}", resp.page - 1),
            ));
        }
        nav.push(InlineKeyboardButton::callback(format!("{}/{pages}", resp.page), "n"));
        if resp.has_next_page {
            nav.push(InlineKeyboardButton::callback(
                "下一页 ›",
                format!("s|{qid}|{cat_code}|{vsub_code}|{sort_code}|{}", resp.page + 1),
            ));
        }
        rows.push(nav);
    }

    // The top result is a channel or group: offer its detail card.
    if ctx == PageContext::Private {
        if let Some(first) = resp.hits.first() {
            if matches!(first.document.doc_kind, DocKind::Channel | DocKind::Group) && first.document.peer_id != 0 {
                rows.push(vec![InlineKeyboardButton::callback(
                    format!("「{}」详情与相关频道", truncate(&first.document.peer_title, 14)),
                    format!("p|{}|{qid}", first.document.peer_id),
                )]);
            }
        }
    }

    if let Some(btn_ad) = &resp.button_sponsor {
        if let Ok(parsed_url) = Url::parse(&btn_ad.target_url) {
            let label = truncate(&btn_ad.title, 30);
            let label = if label.chars().next().is_some_and(is_decoration) { label } else { format!("📌 {label}") };
            rows.push(vec![InlineKeyboardButton::url(label, parsed_url)]);
        }
    }

    (html, InlineKeyboardMarkup::new(rows))
}

pub fn render_peer_preview_card(card: &PeerPreviewCard, back_qid: &str) -> (String, InlineKeyboardMarkup) {
    let p = &card.peer;
    let kind = if p.peer_type == "channel" { "📢 频道" } else { "👥 群组" };
    let mut html = format!("<b>{}</b>\n{}", escape_html(&truncate(&p.title, 40)), kind);
    if p.member_count > 0 {
        html.push_str(&format!(" · {}人", format_count(p.member_count as i64)));
    }
    if let Some(u) = &p.username {
        html.push_str(&format!(" · @{}", escape_html(u)));
    }
    if p.impersonation_risk {
        html.push_str(" · ⚠️ <b>疑似高仿</b>");
    }
    html.push('\n');
    if !p.about.trim().is_empty() {
        html.push_str(&format!("<blockquote expandable>{}</blockquote>\n", escape_html(&truncate(p.about.trim(), 600))));
    }

    if !card.top_documents.is_empty() {
        html.push_str("\n<b>近期内容</b>\n");
        for (i, d) in card.top_documents.iter().enumerate() {
            let title = clean_title(&d.title, &p.title, 30);
            html.push_str(&format!("{}. <a href=\"{}\">{}</a>", i + 1, escape_html(&d.url), escape_html(&title)));
            if d.views > 0 {
                html.push_str(&format!(" · {}次浏览", format_count(d.views as i64)));
            }
            html.push('\n');
        }
    }

    let related: Vec<&TgPeer> = card.similar_peers.iter().filter(|sp| sp.username.is_some()).collect();
    if !related.is_empty() {
        html.push_str("\n<b>相关频道</b>\n");
        for sp in related {
            let u = sp.username.as_deref().unwrap_or_default();
            html.push_str(&format!(
                "• <a href=\"https://t.me/{}\">{}</a>\n",
                escape_html(u),
                escape_html(&truncate(&sp.title, 24))
            ));
        }
    }

    let mut row = Vec::new();
    if let Some(u) = &p.username {
        if let Ok(url) = Url::parse(&format!("https://t.me/{u}")) {
            row.push(InlineKeyboardButton::url("打开频道", url));
        }
    }
    row.push(InlineKeyboardButton::callback("‹ 返回结果", format!("s|{back_qid}|all|all|rel|1")));
    (html, InlineKeyboardMarkup::new(vec![row]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles_are_cleaned_and_truncated() {
        assert_eq!(clean_title("| 次元互推◆群主自定义车队 | ● 中文字幕", "频道", 40), "次元互推◆群主自定义车队 | ● 中文字幕");
        assert_eq!(clean_title("🔥🔥 肥小菟狙王被暴打  #吃瓜   #抖音", "频道", 40), "肥小菟狙王被暴打");
        assert_eq!(clean_title("#吃瓜 #抖音", "吃瓜娱乐", 40), "吃瓜娱乐", "nothing left: fall back to the channel");
        assert_eq!(clean_title("【烟花国产】精选", "x", 40), "【烟花国产】精选", "brackets are content, not decoration");
        assert_eq!(clean_title("一二三四五六七八九十", "x", 6), "一二三四五…");
    }

    #[test]
    fn counts_read_naturally() {
        assert_eq!(format_count(980), "980");
        assert_eq!(format_count(65_432), "6.5万");
        assert_eq!(format_count(130_000), "13万");
        assert_eq!(format_count(210_000_000), "2.1亿");
    }
}
