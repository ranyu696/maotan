use regex::Regex;
use sousou_core::CrawlTask;
use std::collections::HashSet;
use std::sync::LazyLock;

static INVITE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:https?://)?(?:t\.me|telegram\.me)/(?:\+|joinchat/)([a-zA-Z0-9_\-]{10,64})")
        .expect("invite regex")
});

static PUBLIC_TME_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:https?://)?(?:t\.me|telegram\.me)/(?:s/)?([a-zA-Z][a-zA-Z0-9_]{3,31})\b")
        .expect("public tme regex")
});

static MENTION_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?:^|[\s\(\[：:])@([a-zA-Z][a-zA-Z0-9_]{4,31})\b").expect("mention regex")
});

static TELEGRAPH_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)https?://telegra\.ph/[^\s<>'\x22\)\]]+").expect("telegraph regex")
});

static TGSTAT_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)tgstat\.(?:com|ru)/(?:[a-z]{2}/)?(?:channel|chat)/@([a-zA-Z][a-zA-Z0-9_]{3,31})").expect("tgstat regex")
});

/// Path segments of t.me links that are not chats.
const NOT_CHATS: &[&str] = &["s", "c", "joinchat", "addstickers", "addemoji", "share", "iv", "proxy", "socks", "setlanguage", "login", "boost", "addlist"];

/// Every public username in pasted text: TGStat channel/chat pages, t.me links and
/// @mentions, deduplicated in order of appearance, lowercased. Used to seed the crawler
/// from directory listings (TGStat rankings copied from a browser, curated lists ...).
pub fn extract_seed_usernames(text: &str) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    let mut push = |name: &str| {
        let n = name.to_ascii_lowercase();
        let valid = (5..=32).contains(&n.len()) && !NOT_CHATS.contains(&n.as_str()) && !n.ends_with('_');
        if valid && seen.insert(n.clone()) {
            out.push(n);
        }
    };
    for cap in TGSTAT_RE.captures_iter(text) {
        push(&cap[1]);
    }
    for cap in PUBLIC_TME_RE.captures_iter(text) {
        push(&cap[1]);
    }
    let spaced = format!(" {text}");
    for cap in MENTION_RE.captures_iter(&spaced) {
        push(&cap[1]);
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum SnowballTarget {
    PublicUsername(String),
    PrivateInviteHash(String),
    TelegraphUrl(String),
}

impl SnowballTarget {
    pub fn parse_single(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        if let Some(cap) = TELEGRAPH_RE.find(trimmed) {
            return Some(Self::TelegraphUrl(cap.as_str().to_string()));
        }
        if let Some(cap) = INVITE_RE.captures(trimmed) {
            return Some(Self::PrivateInviteHash(cap[1].to_string()));
        }
        if let Some(cap) = PUBLIC_TME_RE.captures(trimmed) {
            let uname = cap[1].to_ascii_lowercase();
            if !is_reserved_tme_path(&uname) {
                return Some(Self::PublicUsername(uname));
            }
        }
        let clean = trimmed.trim_start_matches('@').to_ascii_lowercase();
        if clean.len() >= 4
            && clean.len() <= 32
            && clean
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_')
            && clean.chars().next().map(|c| c.is_ascii_alphabetic()).unwrap_or(false)
        {
            return Some(Self::PublicUsername(clean));
        }
        None
    }

    pub fn canonical_string(&self) -> String {
        match self {
            Self::PublicUsername(u) => format!("@{u}"),
            Self::PrivateInviteHash(h) => format!("https://t.me/+{h}"),
            Self::TelegraphUrl(url) => url.clone(),
        }
    }

    pub fn to_crawl_task(&self, source: &str, priority: i32, submitted_by: Option<i64>) -> CrawlTask {
        CrawlTask {
            target: self.canonical_string(),
            source: source.to_string(),
            priority,
            submitted_by,
        }
    }
}

/// Scans message text / channel bios / HTML for snowball discovery targets.
pub fn extract_snowball_targets(text: &str) -> Vec<SnowballTarget> {
    let mut found = HashSet::new();

    for m in TELEGRAPH_RE.find_iter(text) {
        found.insert(SnowballTarget::TelegraphUrl(m.as_str().to_string()));
    }
    for cap in INVITE_RE.captures_iter(text) {
        found.insert(SnowballTarget::PrivateInviteHash(cap[1].to_string()));
    }
    for cap in PUBLIC_TME_RE.captures_iter(text) {
        let uname = cap[1].to_ascii_lowercase();
        if !is_reserved_tme_path(&uname) {
            found.insert(SnowballTarget::PublicUsername(uname));
        }
    }
    for cap in MENTION_RE.captures_iter(text) {
        let uname = cap[1].to_ascii_lowercase();
        if !is_reserved_tme_path(&uname) {
            found.insert(SnowballTarget::PublicUsername(uname));
        }
    }

    found.into_iter().collect()
}

fn is_reserved_tme_path(s: &str) -> bool {
    matches!(
        s,
        "joinchat" | "share" | "addstickers" | "addemoji" | "proxy" | "socks" | "iv" | "c" | "s" | "login"
    )
}

#[cfg(test)]
mod seed_tests {
    use super::*;

    #[test]
    fn seed_usernames_come_from_tgstat_links_tme_links_and_mentions() {
        let pasted = "1 麻豆传媒 https://cn.tgstat.com/channel/@MaDou_TV 订阅 110k\n\
                      2 吃瓜 tgstat.com/zh/chat/@chigua_group\n\
                      3 https://t.me/s/news_cn 和 t.me/joinchat/AAAAA 以及 t.me/addstickers/xyz\n\
                      联系 @admin_x ，重复 https://t.me/madou_tv";
        assert_eq!(extract_seed_usernames(pasted), vec!["madou_tv", "chigua_group", "news_cn", "admin_x"]);
    }
}
