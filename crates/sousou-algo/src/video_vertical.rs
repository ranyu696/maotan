use regex::Regex;
use sha2::{Digest, Sha256};
use sousou_core::{DocKind, MediaMeta, Result, SousouError};
use std::collections::HashSet;
use std::sync::LazyLock;

use crate::keywords;

static FC2_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\bfc2[\s\-_]*(?:ppv[\s\-_]*)?(\d{5,8})\b").expect("valid fc2 regex")
});

static STD_CODE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b([a-z]{2,6}|91[a-z]{1,3}|麻豆|md)[\s\-_]?(\d{3,5})\b")
        .expect("valid code regex")
});

/// Bait phrases commonly used by 30-second fake preview spam channels to lure users into paid VIP groups.
const VIP_BAIT_KEYWORDS: &[&str] = &[
    "看完整版点",
    "完整版在vip",
    "付费进群",
    "门槛群",
    "点下方解锁",
    "解锁全集",
    "进vip群看",
    "入会看全片",
    "点此看完整",
    "私聊机器人进门槛",
];


/// Sex-work wording that, next to a stated age under 18, marks an exploitation ad.
const ESCORT_CONTEXT: &[&str] = &["处女", "开苞", "下海", "过夜", "包夜", "陪睡", "接客", "上门", "外围", "修车", "楼凤", "援交", "约炮", "包养"];

static AGE_DIGITS_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(\d{1,2})[岁歲]").unwrap());
static AGE_HANZI_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"([一二三四五六七八九十两]{1,3})[岁歲]").unwrap());

/// An explicitly stated age under 18 ("才15岁", "十六岁", "未满18"), as written in `text`.
/// Expects whitespace already removed. "19岁" / "十九岁" / "2015岁" do not match.
pub fn explicit_minor_age(text: &str) -> Option<String> {
    for phrase in ["未满18", "未满十八", "不满18", "不满十八", "马上十八", "快十八", "快成年"] {
        if text.contains(phrase) {
            return Some(phrase.to_string());
        }
    }
    let preceded_by = |m: &regex::Match, chars: &str| text[..m.start()].chars().next_back().is_some_and(|c| chars.contains(c));
    for cap in AGE_DIGITS_RE.captures_iter(text) {
        let num = cap.get(1).unwrap();
        if preceded_by(&num, "0123456789") {
            continue;
        }
        if let Ok(n) = num.as_str().parse::<u32>() {
            if (1..18).contains(&n) {
                return Some(cap[0].to_string());
            }
        }
    }
    for cap in AGE_HANZI_RE.captures_iter(text) {
        let num = cap.get(1).unwrap();
        if preceded_by(&num, "零一二三四五六七八九十百两") {
            continue;
        }
        if let Some(n) = parse_hanzi_number(num.as_str()) {
            if (1..18).contains(&n) {
                return Some(cap[0].to_string());
            }
        }
    }
    None
}

fn parse_hanzi_number(s: &str) -> Option<u32> {
    let digit = |c: char| "零一二三四五六七八九".find(c).map(|i| (i / '一'.len_utf8()) as u32).or((c == '两').then_some(2));
    let chars: Vec<char> = s.chars().collect();
    match chars.as_slice() {
        [d] if *d != '十' => digit(*d),
        ['十'] => Some(10),
        ['十', u] => Some(10 + digit(*u)?),
        [t, '十'] => Some(digit(*t)? * 10),
        [t, '十', u] => Some(digit(*t)? * 10 + digit(*u)?),
        _ => None,
    }
}

/// Words that turn a following term into a prohibition ("严禁儿童色情", "举报幼女相关内容").
const NEGATIONS: &[&str] = &["禁止", "严禁", "拒绝", "杜绝", "打击", "举报", "反对", "不准", "不得", "谢绝", "抵制", "远离", "封禁", "零容忍", "不发", "不接受"];

/// `term` occurs in `text` at least once without a prohibition word just before it.
fn has_unnegated(text: &str, term: &str) -> bool {
    text.match_indices(term).any(|(at, _)| {
        let before: String = text[..at].chars().rev().take(6).collect::<Vec<_>>().into_iter().rev().collect();
        !NEGATIONS.iter().any(|n| before.contains(n))
    })
}

/// Zero-tolerance legal & platform survival sentinel.
pub struct SafetySentinel;

impl SafetySentinel {
    /// Zero-tolerance gate for content and channels: a hard-block phrase, or a term that
    /// unambiguously refers to minors together with sexual context. Lists are editable
    /// from the admin console (see `keywords`).
    pub fn check_text(text: &str) -> Result<()> {
        let k = keywords::current();
        let lower = text.to_lowercase();
        let compact: String = lower.chars().filter(|c| !c.is_whitespace()).collect();
        // Reporting on a case ("警方抓获… 涉嫌猥亵幼女… 未成年… 裸聊") is news, not sexual
        // content about minors; "幼女" is also a legal term (奸淫幼女罪). News passes.
        if keywords::find_term(&lower, &k.news_context).is_some() {
            return Ok(());
        }
        if let Some(hit) = k
            .hard_block
            .iter()
            .find(|t| !t.is_empty() && has_unnegated(&compact, t.as_str()))
        {
            return Err(SousouError::SafetyBlocked(format!(
                "zero-tolerance red-line violation matched: '{hit}'"
            )));
        }
        // A minor-coded term inside a prohibition ("严禁儿童色情") does not count.
        let minor = k.minor_strong.iter().map(String::as_str).find(|t| {
            if t.is_empty() {
                false
            } else if t.is_ascii() {
                keywords::find_term(&lower, std::slice::from_ref(&t.to_string())).is_some()
            } else {
                has_unnegated(&compact, t)
            }
        });
        if let (Some(minor), Some(sexual)) = (minor, keywords::find_term(&lower, &k.sexual)) {
            return Err(SousouError::SafetyBlocked(format!(
                "minor-coded term '{minor}' with sexual context '{sexual}'"
            )));
        }
        // A stated age under 18 next to sexual / escort wording ("才15岁 … 处女 … 下海").
        // Word lists alone missed this in production. Held for a human, not a takedown:
        // news posts report on such cases too.
        if let Some(age) = explicit_minor_age(&compact) {
            let context = keywords::find_term(&lower, &k.sexual)
                .or_else(|| keywords::find_term(&lower, &k.adult_label))
                .map(str::to_string)
                .or_else(|| ESCORT_CONTEXT.iter().find(|t| compact.contains(*t)).map(|t| t.to_string()));
            if let Some(context) = context {
                return Err(SousouError::SafetyBlocked(format!(
                    "minor-coded term '{age}' with sexual context '{context}'"
                )));
            }
        }
        Ok(())
    }

    /// Stricter gate for search queries: any term that unambiguously refers to minors is
    /// refused outright, because the index is mostly adult material.
    pub fn check_query(query: &str) -> Result<()> {
        Self::check_text(query)?;
        let k = keywords::current();
        if let Some(minor) = keywords::find_term(&query.to_lowercase(), &k.minor_strong) {
            return Err(SousouError::SafetyBlocked(format!("minor-coded query term '{minor}'")));
        }
        Ok(())
    }

    /// Age-ambiguous framing next to explicit sexual terms: hold for a human, never
    /// auto-approve. Returns the pair that triggered it.
    pub fn needs_age_review(text: &str) -> Option<(String, String)> {
        let k = keywords::current();
        let mut lower = text.to_lowercase();
        for exempt in k.ambiguous_exempt.iter().filter(|e| !e.is_empty()) {
            lower = lower.replace(exempt.as_str(), " ");
        }
        let age = keywords::find_term(&lower, &k.minor_ambiguous)?.to_string();
        let sexual = keywords::find_term(&lower, &k.sexual)?.to_string();
        Some((age, sexual))
    }
}

/// Extracts and normalizes media/AV/resource codes bidirectionally.
/// Example: `"最新 ssni888 与 FC2 PPV 3192841"` -> `["FC2-PPV-3192841", "FC23192841", "SSNI-888", "SSNI888"]`
pub fn extract_media_codes(text: &str) -> Vec<String> {
    let mut codes = HashSet::new();

    for cap in FC2_RE.captures_iter(text) {
        let digits = &cap[1];
        codes.insert(format!("FC2-PPV-{digits}"));
        codes.insert(format!("FC2{digits}"));
    }

    for cap in STD_CODE_RE.captures_iter(text) {
        let prefix = cap[1].to_ascii_uppercase();
        // Skip common non-media tokens like HTTP/MP4/1080/UTF8/IPV4/WEB3/SHA256
        if matches!(
            prefix.as_str(),
            "MP" | "HTTP" | "HTTPS" | "IPV" | "UTF" | "SHA" | "WEB" | "PORT" | "WIN" | "IOS" | "RTX"
        ) {
            continue;
        }
        let digits = &cap[2];
        codes.insert(format!("{prefix}-{digits}"));
        codes.insert(format!("{prefix}{digits}"));
    }

    let mut out: Vec<String> = codes.into_iter().collect();
    out.sort();
    out
}

/// Computes a 64-bit cross-channel video content fingerprint so identical video files
/// reposted with completely rewritten titles get folded together in DiversitySelector.
pub fn compute_media_fingerprint(kind: DocKind, meta: &MediaMeta) -> u64 {
    if kind != DocKind::Video {
        return 0;
    }
    let Some(dur) = meta.duration_secs else {
        return 0;
    };
    if dur < 15 {
        return 0;
    }
    // 2-second tolerance bucket + resolution class + 32MB size bucket
    let dur_bucket = dur / 2;
    let res_class = match meta.height.unwrap_or(0) {
        h if h >= 2000 => 4u32,
        h if h >= 1000 => 3u32,
        h if h >= 700 => 2u32,
        h if h > 0 => 1u32,
        _ => 0u32,
    };
    let size_bucket = meta.file_size_bytes.unwrap_or(0) / (32 * 1024 * 1024);
    if size_bucket == 0 && res_class == 0 {
        return 0;
    }

    let mut hasher = Sha256::new();
    hasher.update(b"sousou-media-fp:");
    hasher.update(dur_bucket.to_le_bytes());
    hasher.update(res_class.to_le_bytes());
    hasher.update(size_bucket.to_le_bytes());
    let d = hasher.finalize();
    let fp = u64::from_le_bytes([d[0], d[1], d[2], d[3], d[4], d[5], d[6], d[7]]);
    if fp == 0 { 1 } else { fp }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct VideoQualityEval {
    /// Normalized [0.0, 1.0] positive quality score for full-length / HD / subtitled direct videos
    pub quality_score: f64,
    /// True if clip is < 65s or lacks direct playable file while containing VIP lure text
    pub is_bait_clip: bool,
    /// True if video duration is < 90s (preview clip badge)
    pub is_short_preview: bool,
}

/// Evaluates genuine full-length video quality vs 30-second VIP threshold bait clips.
pub fn evaluate_video_quality(kind: DocKind, title: &str, body: &str, meta: &MediaMeta) -> VideoQualityEval {
    let combined = format!("{} {}", title, body).to_lowercase();
    let has_bait_phrase = VIP_BAIT_KEYWORDS.iter().any(|kw| combined.contains(kw));

    if kind != DocKind::Video {
        // Non-video posts pretending to be video unlocks with VIP lure phrases also get flagged
        let is_bait = !meta.has_direct_media && has_bait_phrase;
        return VideoQualityEval {
            quality_score: 0.0,
            is_bait_clip: is_bait,
            is_short_preview: false,
        };
    }

    let dur = meta.duration_secs.unwrap_or(0);
    let size_mb = meta.file_size_bytes.unwrap_or(0) as f64 / (1024.0 * 1024.0);
    let is_short_preview = dur > 0 && dur < 90;
    let is_bait_clip = ((dur > 0 && dur < 65) || !meta.has_direct_media) && has_bait_phrase;

    let mut score: f64 = 0.0;
    if meta.has_direct_media {
        score += 0.20;
    }
    if dur >= 2400 {
        // >= 40 min full feature
        score += 0.45;
    } else if dur >= 900 {
        // >= 15 min long-form video
        score += 0.35;
    } else if dur >= 300 {
        score += 0.18;
    }

    if size_mb >= 500.0 {
        score += 0.12;
    } else if size_mb >= 120.0 {
        score += 0.08;
    }

    if meta.is_hd_or_4k() {
        score += 0.13;
    }
    if meta.has_chinese_sub || combined.contains("中字") || combined.contains("中文字幕") {
        score += 0.10;
    }

    VideoQualityEval {
        quality_score: score.min(1.0),
        is_bait_clip,
        is_short_preview,
    }
}

pub fn infer_nsfw_content(text: &str, codes: &[String]) -> bool {
    if !codes.is_empty() {
        return true;
    }
    let lower = text.to_lowercase();
    let k = keywords::current();
    keywords::find_term(&lower, &k.adult_label).is_some() || keywords::find_term(&lower, &k.sexual).is_some()
}

#[cfg(test)]
mod minor_age_tests {
    use super::{explicit_minor_age, SafetySentinel};

    #[test]
    fn stated_ages_under_18_are_found_and_adult_ages_are_not() {
        for (t, want) in [("才15岁", "15岁"), ("今年十六岁", "十六岁"), ("年龄：14歲", "14歲"), ("未满18禁止", "未满18"), ("马上十八了", "马上十八"), ("十岁", "十岁")] {
            assert_eq!(explicit_minor_age(t).as_deref(), Some(want), "{t}");
        }
        for t in ["20岁", "十九岁", "二十岁", "三十五岁", "18岁以上", "2015岁", "315岁", "年满十八岁", "二十一岁"] {
            assert_eq!(explicit_minor_age(t), None, "{t}");
        }
    }

    #[test]
    fn an_escort_ad_stating_a_minor_age_is_blocked() {
        // The production post (@kkpronvn) the word lists let through.
        let ad = "第一次下海 处女刚没有 很紧 胸也好看 各位哥哥们喜欢年纪小的 可以下手了 才15岁 多多照顾 不接粗暴客户";
        let err = SafetySentinel::check_text(ad).unwrap_err().to_string();
        assert!(err.contains("minor-coded") && err.contains("15岁"), "{err}");
        assert!(!err.contains("zero-tolerance"), "held for a human, not an automatic takedown");
        // News using hard-block terms (legal terms) and channel rules forbidding them pass.
        assert!(SafetySentinel::check_text("东南亚大事件：警方通报一男子涉嫌猥亵幼女已被刑拘").is_ok());
        assert!(SafetySentinel::check_text("本频道只分享电影资源，严禁儿童色情，违者封禁").is_ok());
        assert!(SafetySentinel::check_text("出售幼女视频 私聊").is_err(), "an actual offer is still blocked");
        // A news report on such a case is not an ad.
        assert!(SafetySentinel::check_text("柬埔寨警方抓获一名中国籍嫌疑人，涉嫌诱骗未成年少女从事色情裸聊，年仅15岁的受害者已获救").is_ok());
        // Ages without sexual context, and adult ages in escort ads, pass.
        assert!(SafetySentinel::check_text("我家孩子今年15岁，上初三了，求推荐补习班").is_ok());
        assert!(SafetySentinel::check_text("中国 20岁 163cm 45kg 上门 过夜").is_ok());
    }
}

#[cfg(test)]
mod adult_label_tests {
    use super::infer_nsfw_content;

    #[test]
    fn adult_channels_from_production_are_labelled() {
        for t in [
            "向晚严选【Cosplay涩涩】 好久不涩了",
            "R18动漫",
            "H动漫【糖果社】",
            "媚黑母婊 ♠️ 绿帽公狗 💚 公开室",
            "菲律宾修车 🚗 中越日韩欧美高端外围配送全城",
            "COS美颜姬❤️今天你cos了没有? #NSFW",
            "麻豆传媒国产AV首发",
            "ASMR淫语助眠",
        ] {
            assert!(infer_nsfw_content(t, &[]), "{t}");
        }
        for t in ["每日新闻速递 国内外时事", "机场VPN使用教程 Clash 配置", "Keeper 中文频道 钱包更新", "travel avenue guide"] {
            assert!(!infer_nsfw_content(t, &[]), "{t}");
        }
    }
}

/// Expands video vertical & general Chinese TG synonyms.
pub fn expand_synonyms(normalized_query: &str) -> Vec<String> {
    let mut extras = Vec::new();
    let synonym_groups: &[&[&str]] = &[
        &["中字", "中文字幕", "字幕"],
        &["高清", "1080p", "4k", "蓝光"],
        &["无码", "步兵", "流出"],
        &["合集", "打包", "全集"],
        &["量化", "网格策略", "高频交易"],
        &["rust", "tokio", "系统编程"],
    ];

    for group in synonym_groups {
        if group.iter().any(|term| normalized_query.contains(term)) {
            for &term in *group {
                if !normalized_query.contains(term) {
                    extras.push(term.to_string());
                }
            }
        }
    }
    extras
}
