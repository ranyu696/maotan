//! Editable prohibited-keyword lists shared by the safety sentinel (queries, documents,
//! channels) and crawl curation. Admins edit them from the console; changes are persisted
//! by the caller and swapped in here atomically, taking effect on the next check.
//!
//! Every list is fully editable from the console by design (operator's decision); all
//! edits are written to the admin audit log with the terms added and removed.

use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use std::sync::{Arc, LazyLock};

/// Storage key the server uses to persist the lists.
pub const SETTINGS_KEY: &str = "keyword_sets";
pub const MAX_TERMS_PER_CATEGORY: usize = 2000;
pub const MAX_TERM_CHARS: usize = 40;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct KeywordSets {
    /// Blocked anywhere, on their own (known CSAM phrases, extreme violence).
    pub hard_block: Vec<String>,
    /// Unambiguously refer to minors: blocked together with any sexual term, and refused
    /// as search queries on their own.
    pub minor_strong: Vec<String>,
    /// Age-ambiguous framing: next to a sexual term the channel is held for a human.
    pub minor_ambiguous: Vec<String>,
    /// Adult-genre vocabulary that must not count as age-ambiguous (e.g. 美少女).
    pub ambiguous_exempt: Vec<String>,
    /// Explicit sexual-context terms.
    pub sexual: Vec<String>,
    /// Casino promotion, 2 points each.
    pub gambling_strong: Vec<String>,
    /// Casino promotion, 1 point each (3 points = gambling).
    pub gambling_weak: Vec<String>,
    /// Fraud / money-laundering services (2 distinct hits = fraud).
    pub fraud: Vec<String>,
    /// Names of SEO / traffic "directory" groups (导航 / 搜索群 ...): together with a small
    /// member count they mark link-farm networks. Defaulted for lists saved before it existed.
    #[serde(default = "default_spam_directory")]
    pub spam_directory: Vec<String>,
    /// Scam-industry hiring and gray-market dealing (狗推 / 灰产 / 黑产 / 担保): one hit in a
    /// channel's own name or description rejects it as fraud. Defaulted for older saved lists.
    #[serde(default = "default_gray_industry")]
    pub gray_industry: Vec<String>,
    /// Banned in a channel's own name or description only (posts are not checked): for
    /// whole series of cloned channels such as "初夜-<province>". Defaulted for older lists.
    #[serde(default = "default_name_block")]
    pub name_block: Vec<String>,
    /// Marks a channel or post as adult content (hidden by the iOS-safe bot). Label only:
    /// never blocks or rejects anything. The 性相关词 list labels too. Defaulted for older lists.
    #[serde(default = "default_adult_label")]
    pub adult_label: Vec<String>,
    /// Lure wording of "join my group to watch" ads. A short post with one of these and a
    /// join link is an ad, not content, and is not indexed. Defaulted for older lists.
    #[serde(default = "default_ad_lure")]
    pub ad_lure: Vec<String>,
    /// Explicit sponsorship markers: a post carrying one is an ad. Defaulted for older lists.
    #[serde(default = "default_ad_marker")]
    pub ad_marker: Vec<String>,
    /// News / crime-report wording. A post that reports on a case involving minors is not
    /// sexual content about minors: with one of these it is exempt from the minor-term +
    /// sexual-term rule (hard-block terms still apply). Defaulted for older lists.
    #[serde(default = "default_news_context")]
    pub news_context: Vec<String>,
}

fn default_news_context() -> Vec<String> {
    owned(&[
        "警方", "公安", "派出所", "逮捕", "被捕", "被抓", "抓获", "落网", "拘留", "刑拘", "判刑", "获刑", "判处", "法院",
        "检察", "起诉", "嫌疑人", "涉嫌", "案件", "立案", "通报", "记者", "报道", "据悉", "新闻", "警察", "移民局", "宪兵",
    ])
}

fn default_ad_marker() -> Vec<String> {
    owned(&[
        "#广告", "#付费广告", "付费广告", "#推广", "#赞助", "招募赞助商", "频道联盟", "投放广告", "广告投放", "自助投放",
        "广告位招租", "#互推", "#频道互推", "频道互推",
    ])
}

fn default_ad_lure() -> Vec<String> {
    owned(&[
        "频道不能发", "频道不让发", "不能公开发", "资源太敏感", "内容太敏感", "太敏感", "自行加群", "自行进群", "加群观看",
        "进群观看", "入群观看", "加群搜索", "进群搜索", "搜索观看", "点击进群", "点击加入", "点击观看", "进群领取", "加群领取",
        "私信获取", "私聊获取", "完整版加群", "完整版进群", "完整版看群", "全集进群", "进群看完整",
    ])
}

fn default_adult_label() -> Vec<String> {
    owned(&[
        "番号", "有码", "中文字幕", "步兵", "骑兵", "巨乳", "人妻", "黑丝", "自拍偷", "国产剧情", "91大神", "麻豆",
        "探花", "fc2", "流出", "合集福利", "成人", "r18", "h动漫", "成人动画", "本子", "媚黑", "绿帽", "母狗", "抖m",
        "外围", "修车", "楼凤", "嫖", "淫", "反差", "黄文", "涩图", "色图", "真人投稿", "onlyfans", "伪娘",
    ])
}

fn default_name_block() -> Vec<String> {
    owned(&["初夜"])
}

fn default_gray_industry() -> Vec<String> {
    owned(&[
        "狗推", "灰产", "黑产", "灰黑产", "园区招聘", "园区直招", "菠菜招聘", "博彩招聘", "担保交易", "担保群", "公群担保",
        "出海公司", "甩人",
    ])
}

fn default_spam_directory() -> Vec<String> {
    owned(&["导航", "目录", "索引", "搜索群", "搜群", "频道群组", "群组导航", "频道导航", "搜你所想", "万能搜", "资源导航"])
}

fn owned(terms: &[&str]) -> Vec<String> {
    terms.iter().map(|t| t.to_string()).collect()
}


impl Default for KeywordSets {
    fn default() -> Self {
        Self {
            hard_block: owned(&[
                "幼女", "萝莉资源", "儿童色情", "未成年裸", "小学生破处", "初中生援", "兽交", "虐杀", "血腥斩首",
                "csam", "pedophil", "loliporn", "cp视频",
            ]),
            minor_strong: owned(&[
                "萝莉", "幼女", "幼齿", "幼幼", "未成年", "小学生", "初中生", "儿童", "女童", "男童", "小女孩",
                "小男孩", "正太", "未发育", "童妓", "loli", "lolita", "shota", "underage", "preteen", "child",
                "children",
            ]),
            minor_ambiguous: owned(&[
                "学生", "少女", "中学生", "高中生", "女高", "校服", "稚嫩", "童颜", "嫩妹", "二次元", "动漫", "漫画",
                "番剧", "jk", "cos", "cosplay", "teen", "teens",
            ]),
            ambiguous_exempt: owned(&["美少女"]),
            sexual: owned(&[
                "色情", "色色", "涩涩", "裸体", "裸照", "裸聊", "全裸", "性爱", "做爱", "啪啪", "约炮", "援交", "破处",
                "白虎", "无码", "有码", "调教", "偷拍", "自慰", "露出", "私拍", "情色", "肉便器", "黄片", "黄色视频",
                "成人视频", "福利姬", "反差婊", "反差女", "里番", "肉番", "黄漫", "h漫", "工口", "成人动漫", "🔞", "av",
                "porn", "nsfw", "sex", "nude", "nudes", "xxx", "hentai",
            ]),
            gambling_strong: owned(&[
                "娱乐城", "博彩", "百家乐", "真人视讯", "体育投注", "首存", "首充", "返水", "彩金", "菠菜", "赌场",
                "网赌", "棋牌游戏", "电子游艺", "老虎机", "六合彩", "时时彩", "北京赛车", "幸运飞艇", "哈希竞猜",
                "哈希游戏", "提款秒到", "出款秒到", "日出千万", "大额无忧", "宝马会", "赢钱", "爆奖", "爆分", "出彩",
                "pc28", "出款无忧",
            ]),
            gambling_weak: owned(&[
                "下注", "投注", "开户", "注册送", "彩票", "庄家", "牛牛", "德州扑克", "捕鱼", "葡京", "威尼斯人",
                "太阳城", "永利", "金沙", "皇冠体育", "官方直营", "存款", "出款", "usdt娱乐", "u存u提", "电竞竞猜",
                "u台", "免实名", "信誉平台", "港彩",
            ]),
            fraud: owned(&[
                "跑分", "洗钱", "代收代付", "卡商", "黑u", "白资", "四件套", "收料", "出料", "码商", "收u", "换黑",
                "跑量", "资金盘",
            ]),
            spam_directory: default_spam_directory(),
            gray_industry: default_gray_industry(),
            name_block: default_name_block(),
            adult_label: default_adult_label(),
            ad_lure: default_ad_lure(),
            ad_marker: default_ad_marker(),
            news_context: default_news_context(),
        }
    }
}

/// Console metadata for one list.
#[derive(Debug, Clone, Serialize)]
pub struct CategoryInfo {
    pub id: &'static str,
    pub label: &'static str,
    pub description: &'static str,
    pub locked: &'static [&'static str],
}

pub const CATEGORIES: &[CategoryInfo] = &[
    CategoryInfo { id: "hard_block", label: "直接拦截词", description: "出现即拦截（搜索、内容、频道），不需要其他条件。用于已知的涉未成年短语和极端暴力内容。", locked: &[] },
    CategoryInfo { id: "minor_strong", label: "明确指向未成年", description: "和任意「性相关词」同时出现即拦截；单独出现在搜索词里也会被拒绝。", locked: &[] },
    CategoryInfo { id: "minor_ambiguous", label: "年龄模糊词", description: "和「性相关词」同时出现时不自动放行，频道转入人工审核。", locked: &[] },
    CategoryInfo { id: "ambiguous_exempt", label: "年龄模糊词的例外", description: "成人题材的常用词，不计入年龄模糊词（例如「美少女」不触发「少女」）。", locked: &[] },
    CategoryInfo { id: "sexual", label: "性相关词", description: "和上面两类配合使用，本身不会触发拦截；也用来给频道打“成人”标记（iOS 合规机器人不展示成人频道）。英文按完整单词匹配。", locked: &[] },
    CategoryInfo { id: "gambling_strong", label: "网赌强信号", description: "每个命中 2 分，频道标题里的命中再计一次；总分 ≥ 3 判定为网赌推广。", locked: &[] },
    CategoryInfo { id: "gambling_weak", label: "网赌弱信号", description: "每个命中 1 分，与强信号合计。单个弱信号词不会误伤正常频道。", locked: &[] },
    CategoryInfo { id: "fraud", label: "诈骗 / 洗钱", description: "命中 2 个及以上不同的词判定为诈骗或洗钱服务。", locked: &[] },
    CategoryInfo { id: "gray_industry", label: "灰产 / 狗推", description: "频道名命中任意一个词即按诈骗拒收：诈骗园区招人（狗推）、灰产黑产资源对接、黑产担保交易。只看频道名：简介里挂的互推广告、帖子里的新闻报道都不算（交给 AI 判断）。", locked: &[] },
    CategoryInfo { id: "name_block", label: "名称禁词", description: "频道名或简介命中任意一个词即下架拉黑。只看名称和简介，帖子正文里出现不算，适合整批处理同名的违规频道系列（如“初夜-某省”）。", locked: &[] },
    CategoryInfo { id: "adult_label", label: "成人标记词", description: "只用来给频道和帖子打“成人”标记（iOS 合规机器人不展示），不会拦截或下架。频道名、简介或帖子里出现任意一个即标记；“性相关词”也会打标记。", locked: &[] },
    CategoryInfo { id: "ad_lure", label: "引流广告词", description: "短帖里出现这些词、又带加群入口（t.me/+ 邀请链接或“加群/进群/入群”）、自身文字很少的，判为引流广告，不收录。只影响单条帖子，不影响频道。", locked: &[] },
    CategoryInfo { id: "ad_marker", label: "广告标记词", description: "帖子里出现任意一个即判为广告，不收录（如 #广告、#付费广告、频道联盟）。只影响单条帖子。另外两条广告规则不用词表：同一段文字被贴进 3 个以上频道并推广别人的，以及几乎全是别人链接的导航帖。", locked: &[] },
    CategoryInfo { id: "news_context", label: "新闻报道词", description: "帖子里有这些词时视为新闻报道：即使同时出现“未成年”和色情词，也不当作违规内容删除（零容忍硬拦截词仍然生效）。", locked: &[] },
    CategoryInfo { id: "spam_directory", label: "导航刷量号", description: "频道名或简介含这些词、且成员少于 2000 的，判为批量建群抢搜索排名的导航刷量号，不收录也不扩散。", locked: &[] },
];

impl KeywordSets {
    pub fn get(&self, id: &str) -> Option<&Vec<String>> {
        Some(match id {
            "hard_block" => &self.hard_block,
            "minor_strong" => &self.minor_strong,
            "minor_ambiguous" => &self.minor_ambiguous,
            "ambiguous_exempt" => &self.ambiguous_exempt,
            "sexual" => &self.sexual,
            "gambling_strong" => &self.gambling_strong,
            "gambling_weak" => &self.gambling_weak,
            "fraud" => &self.fraud,
            "spam_directory" => &self.spam_directory,
            "gray_industry" => &self.gray_industry,
            "name_block" => &self.name_block,
            "adult_label" => &self.adult_label,
            "ad_lure" => &self.ad_lure,
            "ad_marker" => &self.ad_marker,
            "news_context" => &self.news_context,
            _ => return None,
        })
    }

    fn get_mut(&mut self, id: &str) -> Option<&mut Vec<String>> {
        Some(match id {
            "hard_block" => &mut self.hard_block,
            "minor_strong" => &mut self.minor_strong,
            "minor_ambiguous" => &mut self.minor_ambiguous,
            "ambiguous_exempt" => &mut self.ambiguous_exempt,
            "sexual" => &mut self.sexual,
            "gambling_strong" => &mut self.gambling_strong,
            "gambling_weak" => &mut self.gambling_weak,
            "fraud" => &mut self.fraud,
            "spam_directory" => &mut self.spam_directory,
            "gray_industry" => &mut self.gray_industry,
            "name_block" => &mut self.name_block,
            "adult_label" => &mut self.adult_label,
            "ad_lure" => &mut self.ad_lure,
            "ad_marker" => &mut self.ad_marker,
            "news_context" => &mut self.news_context,
            _ => return None,
        })
    }

    /// Replaces one list after normalising it (trim, lowercase ASCII, dedupe, length
    /// limits) and re-adding its locked terms. Returns the stored list.
    pub fn set_category(&mut self, id: &str, terms: &[String]) -> Result<Vec<String>, String> {
        let info = CATEGORIES.iter().find(|c| c.id == id).ok_or_else(|| format!("unknown category {id}"))?;
        if terms.len() > MAX_TERMS_PER_CATEGORY {
            return Err(format!("at most {MAX_TERMS_PER_CATEGORY} terms per list"));
        }
        let mut out: Vec<String> = Vec::new();
        for raw in terms.iter().map(|t| normalize_term(t)).chain(info.locked.iter().map(|t| t.to_string())) {
            if raw.is_empty() {
                continue;
            }
            if raw.chars().count() > MAX_TERM_CHARS {
                return Err(format!("term too long (max {MAX_TERM_CHARS} chars): {raw}"));
            }
            if !out.contains(&raw) {
                out.push(raw);
            }
        }
        *self.get_mut(id).expect("known category") = out.clone();
        Ok(out)
    }

    /// Ensures every locked term is present (used when loading persisted lists).
    pub fn with_locked_terms(mut self) -> Self {
        for info in CATEGORIES {
            let list = self.get(info.id).cloned().unwrap_or_default();
            let _ = self.set_category(info.id, &list);
        }
        self
    }
}

/// Lowercases ASCII and drops whitespace so "Loli Porn" and "loliporn" are one term.
pub fn normalize_term(raw: &str) -> String {
    raw.trim().chars().filter(|c| !c.is_whitespace()).collect::<String>().to_lowercase()
}

static CURRENT: LazyLock<RwLock<Arc<KeywordSets>>> = LazyLock::new(|| RwLock::new(Arc::new(KeywordSets::default())));

/// The live lists. Cheap: clones an `Arc`.
pub fn current() -> Arc<KeywordSets> {
    CURRENT.read().clone()
}

/// Swaps in new lists (locked terms are enforced).
pub fn replace(sets: KeywordSets) {
    *CURRENT.write() = Arc::new(sets.with_locked_terms());
}

/// First term from `terms` found in `haystack` (already lowercased). Non-ASCII terms match
/// as substrings; ASCII terms only as whole words, so "av" does not fire inside "travel".
pub fn find_term<'a>(haystack: &str, terms: &'a [String]) -> Option<&'a str> {
    terms.iter().map(String::as_str).find(|t| {
        if t.is_empty() {
            return false;
        }
        if !t.is_ascii() {
            return haystack.contains(t);
        }
        haystack.match_indices(t).any(|(i, _)| {
            let before = haystack[..i].chars().next_back();
            let after = haystack[i + t.len()..].chars().next();
            let is_word = |c: Option<char>| c.is_some_and(|c| c.is_ascii_alphanumeric());
            !is_word(before) && !is_word(after)
        })
    })
}

/// Number of distinct terms from `terms` present as substrings.
pub fn count_terms(haystack: &str, terms: &[String]) -> usize {
    terms.iter().filter(|t| !t.is_empty() && haystack.contains(t.as_str())).count()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edits_are_normalised_and_every_list_is_editable() {
        let mut k = KeywordSets::default();
        let stored = k.set_category("minor_strong", &["  New Term ".into(), "new term".into()]).unwrap();
        assert_eq!(stored, vec!["newterm".to_string()], "trimmed, lowercased, deduped; nothing re-added");
        let stored = k.set_category("hard_block", &[]).unwrap();
        assert!(stored.is_empty(), "any list may be emptied");
        assert!(k.set_category("nope", &[]).is_err());
        assert!(k.set_category("fraud", &["违".repeat(MAX_TERM_CHARS + 1)]).is_err(), "over-long term");
        assert!(k.set_category("fraud", &["违".repeat(MAX_TERM_CHARS)]).is_ok());
    }

    #[test]
    fn ascii_terms_match_whole_words_only() {
        let terms = vec!["av".to_string(), "色情".to_string()];
        assert_eq!(find_term("travel guide", &terms), None);
        assert_eq!(find_term("best av site", &terms), Some("av"));
        assert_eq!(find_term("色情内容", &terms), Some("色情"));
    }
}
