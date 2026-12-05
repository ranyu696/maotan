//! Content quality: is this channel / group worth showing, independent of how big it is?
//!
//! Size alone misleads both ways: a 1.8k-subscriber channel whose posts get 3.7k views each
//! is read far beyond its subscribers, while a 50k "channel" whose posts get 300 views is
//! bought followers. The score blends four signals from crawled data, no manual labels:
//!
//! * engagement: views per subscriber (channels) or online share (groups),
//! * reach: the larger of subscribers and typical views,
//! * activity: how recently it posted,
//! * substance: how many of its posts carry real text or media rather than noise,
//! * clicks: how often our users click its results when shown (learned from use).
//!
//! Signals without evidence (hidden views, no readable posts) are left out rather than
//! guessed.
//!
//! Clearly invalid chats (dead for half a year, bought followers) are capped low whatever
//! their size.

use crate::tgcred::audience_prior;
use chrono::{DateTime, Utc};
use sousou_core::{ContentStats, TgPeer};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QualityTier {
    High,
    Normal,
    Low,
    Invalid,
}

impl QualityTier {
    pub fn of(score: f64) -> Self {
        match score {
            s if s >= 0.65 => Self::High,
            s if s >= 0.4 => Self::Normal,
            s if s >= 0.2 => Self::Low,
            _ => Self::Invalid,
        }
    }
}

/// Ceiling for chats that are clearly not worth showing.
const INVALID_CAP: f64 = 0.15;

/// A description that is a list of search bait, not a description: twenty-five-plus short
/// words strung together ("自慰，抖音，快手，黑丝，…，vpn，翻墙，接码，苹果id …") so the chat
/// matches every search. Emoji, @handles and links are not counted as words, and neither
/// are #hashtags: news and exposure channels label their topics that way
/// ("#缅甸 #柬埔寨 #迪拜 …") and that is an honest index of what they post.
pub fn is_keyword_stuffed(about: &str) -> bool {
    let words: Vec<&str> = about
        .split(|c: char| c.is_whitespace() || "，,、|/／；;·•【】（）()[]「」".contains(c))
        .filter(|w| !w.is_empty() && !w.starts_with('@') && !w.starts_with('#') && !w.starts_with('＃'))
        .filter(|w| !w.contains("://") && !w.contains("t.me"))
        .filter(|w| w.chars().any(|c| c.is_alphanumeric()))
        .collect();
    if words.len() < 25 {
        return false;
    }
    let short = words.iter().filter(|w| w.chars().count() <= 5).count();
    let sentences = about.chars().filter(|c| "。！？!?".contains(*c)).count();
    short * 100 >= words.len() * 85 && sentences <= 2
}

pub fn content_quality(peer: &TgPeer, stats: Option<&ContentStats>, now: DateTime<Utc>) -> f64 {
    let members = peer.member_count.max(0) as f64;
    let is_group = peer.peer_type != "channel";
    // Settled views first: posts that were a day old when crawled. The card's average comes
    // from the newest page, which for a busy channel is all posts a few hours old.
    let views = match stats {
        Some(s) if s.mature_posts >= 3 && s.mature_avg_views > 0.0 => s.mature_avg_views,
        _ if peer.avg_views > 0.0 => peer.avg_views,
        _ => stats.map(|s| s.avg_post_views).unwrap_or(0.0),
    };

    // Each signal is used only when there is evidence for it; the score is the weighted
    // mean of the known ones. A channel that hides its views (content protection) or whose
    // posts we could not read is judged on what we do know, not dragged to "average".
    let mut known: Vec<(f64, f64)> = Vec::with_capacity(4);

    let engagement = if is_group {
        // Online share: 1% is middling for a group, 5% lively, 10%+ very active.
        (peer.online_count > 0 && members > 0.0).then(|| ((peer.online_count as f64 / members).log10() + 2.5) / 1.5)
    } else {
        // Views per subscriber: 1% looks bought, 10% ordinary, 100%+ read beyond its subscribers.
        (views > 0.0).then(|| ((views / members.max(1.0)).log10() + 2.0) / 2.0)
    };
    if let Some(e) = engagement {
        known.push((0.3, e.clamp(0.0, 1.0)));
    }

    known.push((0.35, audience_prior(members.max(views).min(i32::MAX as f64) as i32)));

    let last = stats.and_then(|s| s.last_post).or(peer.last_message_at);
    let idle_days = last.map(|t| (now - t).num_days());
    if let Some(d) = idle_days {
        let activity = match d {
            d if d <= 7 => 1.0,
            d if d <= 30 => 0.8,
            d if d <= 90 => 0.5,
            d if d <= 180 => 0.25,
            _ => 0.05,
        };
        known.push((0.15, activity));
    }

    if let Some(s) = stats.filter(|s| s.posts >= 3) {
        known.push((0.2, s.substantive as f64 / s.posts as f64));
    }

    // Our own users' verdict: how often its results get clicked when shown. Learns as the
    // bot is used; counts once there are enough impressions to mean something.
    if let Some(s) = stats.filter(|s| s.impressions >= 30) {
        let ctr = (s.clicks as f64 + 1.0) / (s.impressions as f64 + 30.0);
        known.push((0.25, ((ctr.log10() + 2.0) / 1.3).clamp(0.0, 1.0))); // 1% → 0, 5% → 0.54, 20% → 1
    }

    let total: f64 = known.iter().map(|(w, _)| w).sum();
    let score = known.iter().map(|(w, v)| w * v).sum::<f64>() / total;

    // Hard "invalid" only on strong evidence. Little text alone is not: picture and voice
    // channels post short captions, and pure chatter is already dropped at indexing.
    let dead = idle_days.is_some_and(|d| d > 180);
    let bought = !is_group && members >= 5000.0 && views > 0.0 && views / members < 0.005;
    // Nothing to read but a description stuffed with search bait.
    let bait_only = stats.is_none_or(|s| s.posts == 0) && is_keyword_stuffed(&peer.about);
    if dead || bought || bait_only { score.min(INVALID_CAP) } else { score }.clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;

    fn chat(kind: &str, members: i32, avg_views: f64, online: i32) -> TgPeer {
        TgPeer {
            id: 1,
            username: None,
            invite_hash: None,
            peer_type: kind.into(),
            title: "t".into(),
            about: String::new(),
            member_count: members,
            online_count: online,
            avg_views,
            active_posters_ratio: 0.0,
            tgcred_score: 0.2,
            quality_score: 0.5,
            impersonation_risk: false,
            is_nsfw: false,
            simhash: 0,
            status: "active".into(),
            resident_account_id: None,
            last_crawled_msg_id: 0,
            last_message_at: None,
            updated_at: Utc::now(),
        }
    }

    fn stats(posts: usize, substantive: usize, idle_days: i64, views: f64) -> ContentStats {
        ContentStats { posts, substantive, last_post: Some(Utc::now() - Duration::days(idle_days)), avg_post_views: views, ..Default::default() }
    }

    #[test]
    fn a_small_channel_read_far_beyond_its_subscribers_is_high_quality() {
        // @ruofubaobaoaisese: 1.78k subscribers, ~3.7k views a post, original long posts.
        let q = content_quality(&chat("channel", 1780, 3696.0, 0), Some(&stats(145, 125, 7, 3696.0)), Utc::now());
        assert_eq!(QualityTier::of(q), QualityTier::High, "{q}");
        // ...and it beats a far bigger channel whose followers are bought.
        let bought = content_quality(&chat("channel", 54_000, 200.0, 0), Some(&stats(80, 70, 2, 200.0)), Utc::now());
        assert_eq!(QualityTier::of(bought), QualityTier::Invalid, "{bought}");
        assert!(q > bought);
    }

    #[test]
    fn dead_and_noise_chats_are_invalid_and_hidden_views_are_neutral() {
        let dead = content_quality(&chat("channel", 90_000, 0.0, 0), Some(&stats(40, 40, 400, 0.0)), Utc::now());
        assert_eq!(QualityTier::of(dead), QualityTier::Invalid, "{dead}");
        // Mostly short posts lowers the score but is not "invalid" by itself (voice / photo
        // channels post short captions).
        let terse = content_quality(&chat("channel", 8000, 0.0, 0), Some(&stats(30, 3, 1, 0.0)), Utc::now());
        let wordy = content_quality(&chat("channel", 8000, 0.0, 0), Some(&stats(30, 28, 1, 0.0)), Utc::now());
        assert!(terse < wordy && QualityTier::of(terse) != QualityTier::Invalid, "{terse} vs {wordy}");
        // A large active channel with views hidden by content protection is not punished.
        let protected = content_quality(&chat("channel", 110_000, 0.0, 0), Some(&stats(300, 280, 1, 0.0)), Utc::now());
        assert!(QualityTier::of(protected) == QualityTier::High || QualityTier::of(protected) == QualityTier::Normal, "{protected}");
    }

    #[test]
    fn settled_views_win_over_a_busy_channels_fresh_page() {
        // The newest page of a channel posting every 15 minutes shows ~50 views a post...
        let fresh = content_quality(&chat("channel", 72_000, 50.0, 0), Some(&stats(285, 250, 0, 50.0)), Utc::now());
        assert_eq!(QualityTier::of(fresh), QualityTier::Invalid, "{fresh}");
        // ...but posts that had a day to settle tell the real story.
        let mut s = stats(285, 250, 0, 50.0);
        s.mature_posts = 120;
        s.mature_avg_views = 9000.0;
        let settled = content_quality(&chat("channel", 72_000, 50.0, 0), Some(&s), Utc::now());
        assert!(QualityTier::of(settled) != QualityTier::Invalid, "{settled}");
    }

    #[test]
    fn what_users_click_lifts_a_channel_and_what_they_skip_lowers_it() {
        let base = || stats(100, 90, 2, 1000.0);
        let mut loved = base();
        (loved.impressions, loved.clicks) = (400, 80); // 20% of the time
        let mut skipped = base();
        (skipped.impressions, skipped.clicks) = (400, 1);
        let mut unseen = base();
        unseen.impressions = 10; // too few to say
        let c = chat("channel", 20_000, 1000.0, 0);
        let (l, s, u) = (content_quality(&c, Some(&loved), Utc::now()), content_quality(&c, Some(&skipped), Utc::now()), content_quality(&c, Some(&unseen), Utc::now()));
        assert!(l > u && u > s, "loved {l} > unseen {u} > skipped {s}");
    }

    #[test]
    fn descriptions_stuffed_with_search_bait_are_spotted() {
        // Production case @jipin181 (no posts, 69 bait words).
        let bait = "自慰，啊颜黑，密语，抖音，快手，精神小妹，微密圈，黑丝，止寸，耳骚，bj热舞，一对一直播，男同，女同，三角洲，巨乳，颜射，坦克，sm，踩鸡，喝尿，萤火虫，支付宝，微信，小红书，广告，推广，打粉，vpn，翻墙，免费，接码，引流，看片，小火箭，节点，苹果id，海外id，欧易，tiktok，推特";
        assert!(is_keyword_stuffed(bait));
        // @opppe18181123, the same bait list in brackets.
        assert!(is_keyword_stuffed("（短裙，丝袜，高跟鞋，美腿，韩国热舞，偷拍，自慰，男同，女同，户外，车震，勾引，调教，萝莉） 【支付宝/微信/小红书/广告/推广/破解/黑神话悟空/抖音/快手/打粉/vpn/翻墙/免费/接码/号商】"));
        let mut c = chat("channel", 5924, 0.0, 0);
        c.about = bait.into();
        assert_eq!(QualityTier::of(content_quality(&c, None, Utc::now())), QualityTier::Invalid);
        // Ordinary descriptions, a few hashtags, a contact line with emoji: not bait.
        assert!(!is_keyword_stuffed("本频道主更内容： #吃瓜 #明星 #网红 #黑料 #泄密 #爆料 本频道内容均为网传和投稿，各位瓜友真假自辩，请理性吃瓜！ 商务合作： @abc"));
        // Full production descriptions of real channels with hundreds of posts.
        assert!(!is_keyword_stuffed("ChinaWhale 鲸鱼 🇨🇳 🐳 🔥   ☎️ 促销 call/ama DM  @wuyaozu1 ‼️   🟢 📈  BSC、TRX、ETH、SOL、DEGEN、OKB、ARB、BASE、链上交易 加密货币市场的项目、可能上涨、可能下跌 🎲 不是财务建议。自己做研究，注意风险"));
        assert!(!is_keyword_stuffed("关键词搜索：  #曝光   #悬赏   #骗子   #黑平台 ✍🏻 曝光/商务：  @Gudu357 ✍🏻 双向/投稿： @DLBGBBot ✅ 东南亚版本：点亮曝光吧 🔍 ✅ 本频道 一手新闻 曝光 BC #斯里兰卡   #柬埔寨   #菲律宾   #缅甸   #缅北   #迪拜   #泰国"));
        assert!(!is_keyword_stuffed("#东南亚   #泰国   #缅甸   #金三角   #迪拜   #柬埔寨   #马来西亚    #菲律宾 本频道只负责发布，真假自行甄别 投稿爆料： @dnydsj68 广告合作： @dnydsj68 最新新闻动态 ，曝光骗子，黑平台，黑公司，黑商家，悬赏，寻人，等等，曝光免费请联系发布员！！             #东南亚   #泰国   #缅甸   #柬埔寨   #缅北   #迪拜   #菲律宾"));
    }

    #[test]
    fn groups_are_judged_by_how_many_members_are_online() {
        let lively = content_quality(&chat("group", 3000, 0.0, 240), None, Utc::now());
        let ghost = content_quality(&chat("group", 30_000, 0.0, 6), None, Utc::now());
        assert!(lively > ghost, "{lively} vs {ghost}");
    }
}
