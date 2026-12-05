use crate::render::{clean_title, escape_html, query_token, render_peer_preview_card, render_search_page, PageContext};
use chrono::Utc;
use sousou_algo::SafetySentinel;
use sousou_core::*;
use sousou_crawler::SnowballTarget;
use sousou_index::SearchEngine;
use std::sync::Arc;
use teloxide::{
    adaptors::{throttle::Limits, Throttle},
    payloads::{
        AnswerCallbackQuerySetters, AnswerInlineQuerySetters, EditMessageTextSetters,
        SendMessageSetters, SetChatMenuButtonSetters, SetMyCommandsSetters,
        SetMyDescriptionSetters, SetMyShortDescriptionSetters,
    },
    prelude::*,
    sugar::request::RequestLinkPreviewExt,
    types::{
        BotCommand, BotCommandScope, ChatMemberUpdated, ChosenInlineResult, InlineKeyboardButton,
        InlineKeyboardMarkup, InlineQueryResult, InlineQueryResultArticle, InlineQueryResultsButton,
        InlineQueryResultsButtonKind, InputMessageContent, InputMessageContentText, MenuButton,
        MessageId, ParseMode, ReplyParameters, WebAppInfo,
    },
};

/// Every bot goes through teloxide's throttle adaptor, which queues sends to stay inside
/// Telegram's documented limits (about 1 msg/s per chat, 20 msg/min per group, ~30 msg/s
/// overall) instead of running into 429s.
pub type TgBot = Throttle<Bot>;

const GROUP_CARD_REFRESH: Duration = Duration::from_secs(6 * 3600);
use url::Url;
use tokio::sync::watch;
use tokio::time::{sleep, Duration};
use tracing::{info, warn};

#[derive(Clone)]
pub struct BotRuntimeContext {
    pub endpoint: BotEndpointConfig,
    pub engine: Arc<SearchEngine>,
    pub group_prefixes: Vec<String>,
    pub public_base_url: Option<String>,
    pub withdraw_min_cents: i64,
    /// Last time each public group's card was refreshed from live chat activity.
    pub group_card_seen: Arc<dashmap::DashMap<i64, std::time::Instant>>,
}

/// Runs multiple Bot instances concurrently (`SafeIos` main bot + `FullAccess` video sub-bots)
/// backed by the same unified Rust `SearchEngine` and commercial wallet ledger.
pub struct MultiBotOrchestrator {
    config: AppConfig,
    engine: Arc<SearchEngine>,
}

impl MultiBotOrchestrator {
    pub fn new(config: AppConfig, engine: Arc<SearchEngine>) -> Self {
        Self { config, engine }
    }

    pub fn spawn_all(&self, mut shutdown: watch::Receiver<bool>) {
        if self.config.bot_endpoints.is_empty() {
            info!("No TELOXIDE_TOKEN / BOT_MATRIX_CONFIG configured; Telegram Bot frontend idle (HTTP/Admin/Search active)");
            return;
        }

        for ep in &self.config.bot_endpoints {
            let bot: TgBot = Bot::new(ep.token.clone()).throttle(Limits::default());
            let ctx = BotRuntimeContext {
                endpoint: ep.clone(),
                engine: self.engine.clone(),
                group_prefixes: self.config.group_search_prefixes.clone(),
                public_base_url: self.config.public_base_url.clone(),
                withdraw_min_cents: self.config.withdraw_min_cents,
                group_card_seen: Arc::new(dashmap::DashMap::new()),
            };
            let mut rx = shutdown.clone();
            let uname = ep.username.clone();
            let mode = ep.profile_mode;
            let base_url_for_menu = self.config.public_base_url.clone();

            tokio::spawn(async move {
                info!("Launching Telegram Bot @{} (mode={:?})", uname, mode);

                configure_bot_profile(&bot).await;

                if let Some(base) = base_url_for_menu {
                    if base.starts_with("https://") {
                        let feed_url_str = format!("{}/feed", base.trim_end_matches('/'));
                        if let Ok(parsed_url) = Url::parse(&feed_url_str) {
                            let menu_btn = MenuButton::WebApp {
                                text: "🐾 刷热推".to_string(),
                                web_app: WebAppInfo { url: parsed_url },
                            };
                            match bot.set_chat_menu_button().menu_button(menu_btn).await {
                                Ok(_) => info!("Bound Telegram Mini App MenuButton -> {feed_url_str} on @{uname}"),
                                Err(e) => warn!("Failed to bind Mini App MenuButton on @{uname}: {e}"),
                            }
                        }
                    }
                }
                let handler = dptree::entry()
                    .branch(Update::filter_message().endpoint(handle_message))
                    .branch(Update::filter_callback_query().endpoint(handle_callback))
                    .branch(Update::filter_inline_query().endpoint(handle_inline_query))
                    .branch(Update::filter_chosen_inline_result().endpoint(handle_chosen_inline_result))
                    .branch(Update::filter_my_chat_member().endpoint(handle_my_chat_member));

                let mut dispatcher = Dispatcher::builder(bot, handler)
                    .dependencies(dptree::deps![ctx])
                    .build();

                let token = dispatcher.shutdown_token();
                tokio::spawn(async move {
                    let _ = rx.changed().await;
                    let _ = token.shutdown();
                });

                dispatcher.dispatch().await;
            });
        }
        // Keep shutdown receiver used even when loop ends
        let _ = &mut shutdown;
    }
}

async fn handle_message(
    bot: TgBot,
    msg: Message,
    ctx: BotRuntimeContext,
) -> std::result::Result<(), teloxide::RequestError> {
    let Some(raw_text) = msg.text() else {
        return Ok(());
    };
    let trimmed = raw_text.trim();
    if trimmed.is_empty() {
        return Ok(());
    }

    let uid = msg.from.as_ref().map(|u| u.id.0 as i64);
    let is_group = msg.chat.is_group() || msg.chat.is_supergroup();

    // Opportunistically index a public group's card while the bot is active in it, at most
    // once per GROUP_CARD_REFRESH per group (privacy-off bots see every message) and only
    // if the group allows it. The member count comes from the API, not a placeholder.
    if is_group {
        if let Some(uname) = msg.chat.username() {
            let due = ctx
                .group_card_seen
                .get(&msg.chat.id.0)
                .map(|t| t.elapsed() >= GROUP_CARD_REFRESH)
                .unwrap_or(true);
            if due {
                ctx.group_card_seen.insert(msg.chat.id.0, std::time::Instant::now());
                let allowed = ctx
                    .engine
                    .storage
                    .get_group_settings(msg.chat.id.0)
                    .await
                    .ok()
                    .flatten()
                    .map(|g| g.allow_public_index)
                    .unwrap_or(true);
                if allowed {
                    let members = bot.get_chat_member_count(msg.chat.id).await.unwrap_or(0);
                    let peer = TgPeer {
                        id: msg.chat.id.0,
                        username: Some(uname.to_string()),
                        invite_hash: None,
                        peer_type: "group".to_string(),
                        title: msg.chat.title().unwrap_or(uname).to_string(),
                        about: String::new(),
                        member_count: members.min(i32::MAX as u32) as i32,
                        online_count: 0,
                        avg_views: 0.0,
                        active_posters_ratio: 0.1,
                        tgcred_score: 0.25,
                        impersonation_risk: false,
                        is_nsfw: false,
                        simhash: 0,
                        status: "active".to_string(),
                        quality_score: 0.5,
                        resident_account_id: None,
                        last_crawled_msg_id: msg.id.0,
                        last_message_at: Some(Utc::now()),
                        updated_at: Utc::now(),
                    };
                    let _ = ctx.engine.ingest_peer(peer).await;
                }
            }
        }
    }

    // Command Routing
    if trimmed.starts_with("/start") || trimmed.starts_with("/help") {
        // Deep-link payload: t.me/<bot>?start=<payload> arrives as "/start <payload>".
        let payload = trimmed.split_whitespace().nth(1).unwrap_or("");
        if let Some(token) = payload.strip_prefix("q_") {
            match ctx.engine.storage.get_query_token(token).await.ok().flatten() {
                Some(query) if !is_group => {
                    send_search(&bot, &ctx, msg.chat.id, &query, uid, None).await?;
                    return Ok(());
                }
                _ => {}
            }
        }
        if payload == "ad_center" && !is_group {
            bot.send_message(msg.chat.id, AD_CENTER_TEXT).parse_mode(ParseMode::Html).await?;
            return Ok(());
        }
        if is_group {
            // "/start@bot add" after the user picked this group from a startgroup link;
            // onboarding itself happens in the my_chat_member handler.
            return Ok(());
        }
        let welcome = concat!(
            "🐱 <b>欢迎使用【猫探 MaoTan】全网搜片 &amp; 热推引擎</b>\n\n",
            "直接发送任意<b>关键词 / 番号(如 SSNI-888) / 频道名 / 技术术语</b>即可毫秒级搜索：\n",
            "• 🎬 <b>视频专享增强</b>：自动置顶直出完整正片，重锤30秒VIP引流假片，支持 <code>长片&gt;15m / 高清 / 中字</code> 筛选\n",
            "• 🐾 <b>X 风格刷热推</b>：点击下方按钮或左下角菜单 <b>[🐾 刷热推]</b> 即可像刷 X 一样沉浸式刷遍 TG 长片与热榜\n",
            "• 🔎 在任意聊天输入 <code>@机器人用户名 关键词</code> 也能直接搜\n",
            "• 📥 <code>/submit @频道或链接</code>：自助提交群组/频道极速收录\n",
            "• 💰 <code>/wallet</code>：群主拉Bot进群赚分成（支持 1:1 免损兑换推广金）\n",
            "• 🏦 <code>/withdraw 金额 地址</code>：群主收益提现\n",
            "• 📢 <code>/newad 词|文案|链接|出价</code>：使用推广金自助开启关键词置顶竞价\n",
            "• 📢 官方防失联导航频道：@maotan_cn | 专享备用号：@maotan_vip_bot"
        );
        let mut rows = Vec::new();
        if let Some(base) = &ctx.public_base_url {
            if base.starts_with("https://") {
                if let Ok(feed_url) = Url::parse(&format!("{}/feed", base.trim_end_matches('/'))) {
                    rows.push(vec![InlineKeyboardButton::web_app(
                        "🐾 全屏打开 X 风格刷片热推流",
                        WebAppInfo { url: feed_url },
                    )]);
                }
            }
        }
        // startgroup deep link: Telegram asks the user to pick a group and adds the bot.
        if let Ok(add_url) = Url::parse(&format!("https://t.me/{}?startgroup=add", ctx.endpoint.username)) {
            rows.push(vec![InlineKeyboardButton::url("➕ 拉我进群（群主赚搜索分成）", add_url)]);
        }
        rows.push(vec![InlineKeyboardButton::switch_inline_query_current_chat("🔎 试试内联搜索", "")]);
        bot.send_message(msg.chat.id, welcome)
            .parse_mode(ParseMode::Html)
            .reply_markup(InlineKeyboardMarkup::new(rows))
            .await?;
        return Ok(());
    }

    if let Some(arg) = trimmed.strip_prefix("/newad") {
        let Some(user_id) = uid else {
            return Ok(());
        };
        let parts: Vec<&str> = arg.trim().split('|').map(str::trim).collect();
        if parts.len() < 4 {
            bot.send_message(
                msg.chat.id,
                "📢 <b>自助竞价投放用法</b>：\n<code>/newad 关键词1,关键词2 | 广告标题文案 | https://t.me/你的频道 | CPM出价美分(最低100)</code>\n\n💡 先发 <code>/wallet</code> 确认推广金余额充足（群主收益可1:1免损兑换）！",
            )
            .parse_mode(ParseMode::Html)
            .await?;
            return Ok(());
        }
        let keywords: Vec<String> = parts[0]
            .split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        let title = parts[1].to_string();
        let target_url = parts[2].to_string();
        let bid_cpm: i32 = parts[3].parse().unwrap_or(100).max(100);

        if SafetySentinel::check_text(&title).is_err() || !target_url.starts_with("https://") {
            bot.send_message(msg.chat.id, "⛔ 广告标题触碰红线或链接非 https:// 格式，无法创建。")
                .await?;
            return Ok(());
        }
        let wallet = ctx.engine.storage.get_wallet(user_id).await.unwrap_or_default();
        if wallet.ad_balance_cents < bid_cpm as i64 {
            bot.send_message(
                msg.chat.id,
                format!(
                    "⚠️ 推广金余额不足（当前 <code>${:.2}</code>，至少需满足千次起投出价 <code>${:.2}</code>）。请发 <code>/wallet</code> 查看充值或兑换。",
                    wallet.ad_balance_cents as f64 / 100.0,
                    bid_cpm as f64 / 100.0
                ),
            )
            .parse_mode(ParseMode::Html)
            .await?;
            return Ok(());
        }
        let ad = AdCampaign {
            id: 0,
            owner_tg_uid: user_id,
            advertiser: format!("UID:{user_id}"),
            placement: "top_keyword".into(),
            keywords,
            match_mode: "broad".into(),
            title,
            target_url,
            is_nsfw: false,
            bid_cpm_cents: bid_cpm,
            daily_budget_cents: wallet.ad_balance_cents.min(100_000) as i32,
            spent_today_cents: 0,
            impressions: 0,
            clicks: 0,
            // Self-serve creatives go through manual review before they can serve.
            audit_status: "pending".into(),
            is_active: true,
            ..Default::default()
        };
        if let Ok(cid) = ctx.engine.storage.create_ad_campaign(ad).await {
            bot.send_message(
                msg.chat.id,
                format!("📝 关键词竞价计划 <code>#{cid}</code> 已提交，物料审核通过后自动开始投放（按 CPM 实时从推广金扣费）。"),
            )
            .parse_mode(ParseMode::Html)
            .await?;
        }
        return Ok(());
    }

    if let Some(arg) = trimmed.strip_prefix("/report") {
        let body = arg.trim();
        if body.is_empty() {
            bot.send_message(msg.chat.id, "🚨 用法：<code>/report @违规频道名 举报原因</code>")
                .parse_mode(ParseMode::Html)
                .await?;
        } else {
            let (target, reason) = match body.split_once(char::is_whitespace) {
                Some((t, r)) => (t.trim(), r.trim()),
                None => (body, ""),
            };
            let reply = match ctx.engine.storage.create_report(uid, target, reason).await {
                Ok(id) => format!("✅ 感谢反馈，举报 <code>#{id}</code> 已进入风控审核队列。"),
                Err(e) => {
                    tracing::warn!("failed to store report: {e}");
                    "⚠️ 举报暂时提交失败，请稍后重试。".to_string()
                }
            };
            bot.send_message(msg.chat.id, reply).parse_mode(ParseMode::Html).await?;
        }
        return Ok(());
    }

    if let Some(arg) = trimmed.strip_prefix("/withdraw") {
        let Some(user_id) = uid else {
            return Ok(());
        };
        if is_group {
            bot.send_message(msg.chat.id, "🔒 为保护收款地址，请私聊机器人发送 /withdraw。").await?;
            return Ok(());
        }
        let parts: Vec<&str> = arg.split_whitespace().collect();
        let min_usdt = ctx.withdraw_min_cents as f64 / 100.0;
        let usage = format!(
            "🏦 <b>群主收益提现</b>\n<code>/withdraw 金额USDT 收款地址</code>\n例：<code>/withdraw 25 TXyz...</code>\n\n• 支持 USDT-TRC20（T 开头地址）与 TON\n• 最低 <code>${min_usdt:.2}</code>，提交后冻结对应收益，人工审核后打款\n• 不想等？发 /wallet 可 1:1 免手续费转为推广金"
        );
        let (Some(amount_str), Some(address)) = (parts.first(), parts.get(1)) else {
            bot.send_message(msg.chat.id, usage).parse_mode(ParseMode::Html).await?;
            return Ok(());
        };
        let amount_cents = amount_str
            .trim_start_matches('$')
            .parse::<f64>()
            .ok()
            .filter(|v| v.is_finite() && *v > 0.0)
            .map(|v| (v * 100.0).round() as i64);
        let Some(amount_cents) = amount_cents else {
            bot.send_message(msg.chat.id, usage).parse_mode(ParseMode::Html).await?;
            return Ok(());
        };
        if amount_cents < ctx.withdraw_min_cents {
            bot.send_message(msg.chat.id, format!("⚠️ 单笔最低提现 <code>${min_usdt:.2}</code>。"))
                .parse_mode(ParseMode::Html)
                .await?;
            return Ok(());
        }
        let Some(chain) = withdrawal_chain_for_address(address) else {
            bot.send_message(msg.chat.id, "⚠️ 收款地址格式无法识别：请填写 USDT-TRC20（T 开头 34 位）或 TON 地址。")
                .await?;
            return Ok(());
        };
        let reply = match ctx
            .engine
            .storage
            .create_withdrawal(user_id, amount_cents, chain, address)
            .await
        {
            Ok(req) => format!(
                "✅ 提现申请 <code>#{}</code> 已提交：<code>${:.2}</code> → {} <code>{}</code>\n已冻结对应收益，审核打款后会在后台标记完成。",
                req.id,
                req.amount_cents as f64 / 100.0,
                req.chain,
                html_escape(&req.address),
            ),
            Err(SousouError::InsufficientBalance { available, .. }) => format!(
                "⚠️ 可提现收益不足，当前可提 <code>${:.2}</code>。",
                available as f64 / 100.0
            ),
            Err(e) => {
                tracing::warn!("withdrawal request failed: {e}");
                "⚠️ 提现申请提交失败，请稍后重试。".to_string()
            }
        };
        bot.send_message(msg.chat.id, reply).parse_mode(ParseMode::Html).await?;
        return Ok(());
    }

    if let Some(arg) = trimmed.strip_prefix("/submit") {
        let target_str = arg.trim();
        if target_str.is_empty() {
            bot.send_message(
                msg.chat.id,
                "📥 用法：<code>/submit @channel_username</code> 或 <code>/submit https://t.me/+InviteHash</code>",
            )
            .parse_mode(ParseMode::Html)
            .await?;
            return Ok(());
        }
        if SafetySentinel::check_text(target_str).is_err() {
            bot.send_message(msg.chat.id, "⛔ 触发安全红线规则，拒绝收录。")
                .await?;
            return Ok(());
        }
        if let Some(parsed) = SnowballTarget::parse_single(target_str) {
            let task = parsed.to_crawl_task("user_submit", 85, uid);
            let added = ctx
                .engine
                .storage
                .enqueue_crawl_task(task)
                .await
                .unwrap_or(false);
            let reply = if added {
                format!(
                    "✅ 已加入高优采集队列：<code>{}</code>，验证通过后将自动纳入混合索引！",
                    escape_html(&parsed.canonical_string())
                )
            } else {
                "ℹ️ 该频道/链接已在收录队列或索引库中。".to_string()
            };
            bot.send_message(msg.chat.id, reply)
                .parse_mode(ParseMode::Html)
                .await?;
        } else {
            bot.send_message(msg.chat.id, "⚠️ 未识别到有效的 Telegram 用户名、邀请链接或 Telegraph 文章地址。")
                .await?;
        }
        return Ok(());
    }

    if trimmed.starts_with("/wallet") {
        let Some(user_id) = uid else {
            return Ok(());
        };
        let wallet = ctx.engine.storage.get_wallet(user_id).await.unwrap_or_default();
        let text = format!(
            "💰 <b>商业化推广与群主收益中心</b> (UID: <code>{}</code>)\n\n\
             📢 <b>广告推广金余额</b>：<code>${:.2} USDT</code>\n\
             🏆 <b>群主装机分成余额</b>：<code>${:.2} USDT</code> (累计赚取 ${:.2})\n\n\
             🚀 <b>拉新增长飞轮</b>：将本 Bot 拉入您的群聊并发送 <code>/group_settings</code> 绑定群主，群成员每次搜索均可为您累计有效 UV 收益！收益可提现，或<b>一键 1:1 免手续费转为广告金</b>购买关键词置顶推广自家频道！",
            user_id,
            wallet.ad_balance_cents as f64 / 100.0,
            wallet.earning_balance_cents as f64 / 100.0,
            wallet.total_earned_cents as f64 / 100.0,
        );
        let kb = InlineKeyboardMarkup::new(vec![vec![InlineKeyboardButton::callback(
            "🔄 一键将群收益 1:1 转为广告推广金",
            "w|swap_all",
        )]]);
        bot.send_message(msg.chat.id, text)
            .parse_mode(ParseMode::Html)
            .reply_markup(kb)
            .await?;
        return Ok(());
    }

    if trimmed.starts_with("/group_settings") && is_group {
        let Some(user_id) = uid else {
            return Ok(());
        };
        if !is_chat_admin(&bot, msg.chat.id, user_id).await {
            bot.send_message(msg.chat.id, "🔒 只有群主或管理员可以修改本群设置。")
                .reply_parameters(ReplyParameters::new(msg.id))
                .await?;
            return Ok(());
        }
        let current = ensure_group_settings(&bot, &ctx, &msg.chat, Some(user_id)).await;
        let text = format!(
            "⚙️ <b>群搜索助手设置</b>\n• 搜索分成归属（群主）UID：<code>{}</code>\n• 触发方式：<code>{}</code>\n• 防刷屏自动销毁：<code>{} 秒</code>\n• 允许收录本群名片：<code>{}</code>",
            current.owner_tg_uid,
            if current.trigger_mode == "all" { "所有消息" } else { "前缀（搜 / s）" },
            current.auto_delete_secs,
            if current.allow_public_index { "开启" } else { "关闭(保护私密群)" }
        );
        let kb = InlineKeyboardMarkup::new(vec![vec![
            InlineKeyboardButton::callback("切换 全词/前缀 触发", format!("g|trig|{}", msg.chat.id.0)),
            InlineKeyboardButton::callback("切换 私密群收录开关", format!("g|idx|{}", msg.chat.id.0)),
        ]]);
        bot.send_message(msg.chat.id, text)
            .parse_mode(ParseMode::Html)
            .reply_markup(kb)
            .await?;
        return Ok(());
    }

    if trimmed.starts_with('/') {
        return Ok(());
    }

    // Group trigger filtering + anti-flood auto-delete scheduling
    let mut query_text = trimmed.to_string();
    let mut auto_delete_secs = 0u32;

    if is_group {
        let gset = ctx
            .engine
            .storage
            .get_group_settings(msg.chat.id.0)
            .await
            .ok()
            .flatten();
        let mode = gset
            .as_ref()
            .map(|g| g.trigger_mode.as_str())
            .unwrap_or("prefix");
        auto_delete_secs = gset.as_ref().map(|g| g.auto_delete_secs).unwrap_or(60);

        if mode == "off" {
            return Ok(());
        } else if mode == "prefix" {
            let matched = ctx
                .group_prefixes
                .iter()
                .find_map(|p| trimmed.strip_prefix(p));
            let Some(stripped) = matched else {
                return Ok(());
            };
            query_text = stripped.trim().to_string();
            if query_text.is_empty() {
                return Ok(());
            }
        }
    }

    let group = is_group.then_some((msg.chat.id.0, msg.id, auto_delete_secs));
    send_search(&bot, &ctx, msg.chat.id, &query_text, uid, group).await?;
    Ok(())
}

const AD_CENTER_TEXT: &str = concat!(
    "📢 <b>猫探广告中心</b>\n\n",
    "• 关键词置顶竞价：<code>/newad 关键词1,关键词2 | 广告标题 | https://t.me/你的频道 | CPM出价美分</code>\n",
    "• 广告需审核通过后投放，按千次展示从推广金实时扣费，余额用完自动停投\n",
    "• 发 /wallet 查看推广金余额；群主收益可 1:1 兑换推广金"
);

/// Runs a search and posts the first result page. In groups the reply quotes the
/// question, is sent silently and is removed after `auto_delete_secs`.
async fn send_search(
    bot: &TgBot,
    ctx: &BotRuntimeContext,
    chat_id: ChatId,
    query_text: &str,
    uid: Option<i64>,
    group: Option<(i64, MessageId, u32)>,
) -> std::result::Result<(), teloxide::RequestError> {
    let req = SearchRequest {
        raw_query: query_text.to_string(),
        category_filter: None,
        video_filter: VideoSubFilter::All,
        sort_mode: SortMode::Relevance,
        page: 1,
        page_size: 8,
        tg_user_id: uid,
        source_group_id: group.map(|(gid, _, _)| gid),
        bot_profile: ctx.endpoint.profile_mode,
        explain: false,
    };

    match ctx.engine.search(req.clone()).await {
        Ok(resp) => {
            let qid = query_token(query_text);
            if let Err(e) = ctx.engine.storage.put_query_token(&qid, query_text).await {
                warn!("could not persist query token: {e}");
            }
            let (html, kb) = render_search_page(
                &resp,
                &req,
                &qid,
                ctx.endpoint.companion_bot_username.as_deref(),
                if group.is_some() { PageContext::Group } else { PageContext::Private },
            );
            let mut send = bot
                .send_message(chat_id, html)
                .parse_mode(ParseMode::Html)
                .disable_link_preview(true)
                .reply_markup(kb);
            if let Some((_, question_id, _)) = group {
                send = send.reply_parameters(ReplyParameters::new(question_id)).disable_notification(true);
            }
            let sent = send.await?;

            // Group anti-flood auto-deletion timer!
            if let Some((_, _, auto_delete_secs)) = group.filter(|g| g.2 > 0) {
                let bot_clone = bot.clone();
                let sent_id = sent.id;
                tokio::spawn(async move {
                    sleep(Duration::from_secs(auto_delete_secs as u64)).await;
                    let _ = bot_clone.delete_message(chat_id, sent_id).await;
                });
            }
        }
        Err(SousouError::SafetyBlocked(_)) => {
            bot.send_message(chat_id, "⛔ 查询包含平台违禁红线词汇，已拦截。").await?;
        }
        Err(e) => {
            warn!("Search execution error: {e}");
        }
    }
    Ok(())
}

/// True when `user_id` is the creator or an administrator of the chat.
async fn is_chat_admin(bot: &TgBot, chat_id: ChatId, user_id: i64) -> bool {
    bot.get_chat_member(chat_id, UserId(user_id as u64))
        .await
        .map(|m| m.is_privileged())
        .unwrap_or(false)
}

/// The group's creator, who receives the search revenue share. Falls back to `fallback`
/// (an admin who acted) when Telegram hides the creator.
async fn resolve_group_owner(bot: &TgBot, chat_id: ChatId, fallback: Option<i64>) -> Option<i64> {
    if let Ok(admins) = bot.get_chat_administrators(chat_id).await {
        if let Some(owner) = admins.iter().find(|m| m.is_owner()) {
            return Some(owner.user.id.0 as i64);
        }
    }
    fallback
}

/// Loads the group's settings, creating them on first use, and re-binds the revenue
/// owner to the actual creator if the stored owner is no longer an admin (e.g. rows
/// claimed by an arbitrary member before ownership was verified).
async fn ensure_group_settings(
    bot: &TgBot,
    ctx: &BotRuntimeContext,
    chat: &teloxide::types::Chat,
    acting_admin: Option<i64>,
) -> GroupSettings {
    let existing = ctx.engine.storage.get_group_settings(chat.id.0).await.ok().flatten();
    let owner_still_valid = match &existing {
        Some(gs) => is_chat_admin(bot, chat.id, gs.owner_tg_uid).await,
        None => false,
    };
    let mut gs = existing.unwrap_or(GroupSettings {
        chat_id: chat.id.0,
        chat_title: chat.title().unwrap_or("Group").to_string(),
        chat_username: chat.username().map(str::to_string),
        owner_tg_uid: 0,
        trigger_mode: "prefix".to_string(),
        auto_delete_secs: 60,
        allow_public_index: chat.username().is_some(),
        safe_mode: false,
    });
    if !owner_still_valid {
        if let Some(owner) = resolve_group_owner(bot, chat.id, acting_admin).await {
            gs.owner_tg_uid = owner;
        }
    }
    gs.chat_title = chat.title().unwrap_or(&gs.chat_title).to_string();
    if gs.owner_tg_uid != 0 {
        let _ = ctx.engine.storage.upsert_group_settings(&gs).await;
    }
    gs
}

/// Fires when the bot itself is added to or removed from a chat.
async fn handle_my_chat_member(
    bot: TgBot,
    upd: ChatMemberUpdated,
    ctx: BotRuntimeContext,
) -> std::result::Result<(), teloxide::RequestError> {
    let chat = &upd.chat;
    if !(chat.is_group() || chat.is_supergroup()) {
        return Ok(());
    }
    let joined = upd.new_chat_member.is_present() && !upd.old_chat_member.is_present();
    let left = !upd.new_chat_member.is_present() && upd.old_chat_member.is_present();
    if left {
        if let Ok(Some(mut gs)) = ctx.engine.storage.get_group_settings(chat.id.0).await {
            gs.trigger_mode = "off".to_string();
            let _ = ctx.engine.storage.upsert_group_settings(&gs).await;
        }
        info!("@{} was removed from group {}", ctx.endpoint.username, chat.id.0);
        return Ok(());
    }
    if !joined {
        return Ok(());
    }
    let adder = upd.from.id.0 as i64;
    let adder_is_admin = is_chat_admin(&bot, chat.id, adder).await;
    let mut gs = ensure_group_settings(&bot, &ctx, chat, adder_is_admin.then_some(adder)).await;
    if gs.trigger_mode == "off" {
        gs.trigger_mode = "prefix".to_string();
        let _ = ctx.engine.storage.upsert_group_settings(&gs).await;
    }
    info!("@{} joined group {} (owner {})", ctx.endpoint.username, chat.id.0, gs.owner_tg_uid);
    let prefixes = ctx.group_prefixes.iter().map(|p| p.trim()).collect::<Vec<_>>().join(" / ");
    let owner_line = if gs.owner_tg_uid != 0 {
        "搜索分成自动记到群主账户，群主私聊我发 /wallet 查看。".to_string()
    } else {
        "群主或管理员发 /group_settings 即可开启搜索分成。".to_string()
    };
    bot.send_message(
        chat.id,
        format!(
            "👋 猫探已加入本群！\n群成员发送「{prefixes} 关键词」即可搜索，结果 {} 秒后自动清理，不刷屏。\n{owner_line}",
            gs.auto_delete_secs
        ),
    )
    .disable_notification(true)
    .await?;
    Ok(())
}

/// Inline feedback (enable with BotFather /setinlinefeedback): the result a user
/// actually picked is a click signal for ranking.
async fn handle_chosen_inline_result(
    r: ChosenInlineResult,
    ctx: BotRuntimeContext,
) -> std::result::Result<(), teloxide::RequestError> {
    if let Some(doc_id) = r.result_id.strip_prefix("d:") {
        if let Ok(Some(doc)) = ctx.engine.storage.get_document(doc_id).await {
            let _ = ctx
                .engine
                .storage
                .record_click(&doc.doc_id, Some(r.from.id.0 as i64), doc.doc_kind)
                .await;
        }
    }
    Ok(())
}

/// Sets per-scope command menus and the profile texts shown before a chat starts.
async fn configure_bot_profile(bot: &TgBot) {
    let cmd = |c: &str, d: &str| BotCommand { command: c.into(), description: d.into() };
    let private = vec![
        cmd("start", "🐱 打开猫探搜片与热推导航"),
        cmd("submit", "📥 自助提交频道/群组极速收录"),
        cmd("wallet", "💰 群主分成账本 & 1:1 兑换推广金"),
        cmd("withdraw", "🏦 群主收益提现"),
        cmd("newad", "📢 自助发布关键词竞价置顶广告"),
        cmd("report", "🚨 举报违规或诈骗频道"),
    ];
    let group_members = vec![cmd("report", "🚨 举报违规或诈骗频道")];
    let group_admins = vec![
        cmd("group_settings", "⚙️ 群搜索设置与分成绑定"),
        cmd("report", "🚨 举报违规或诈骗频道"),
    ];
    let _ = bot.set_my_commands(private).scope(BotCommandScope::AllPrivateChats).await;
    let _ = bot.set_my_commands(group_members).scope(BotCommandScope::AllGroupChats).await;
    let _ = bot.set_my_commands(group_admins).scope(BotCommandScope::AllChatAdministrators).await;
    let _ = bot
        .set_my_short_description()
        .short_description("TG 全网搜索：频道、群组、视频、番号一搜即达。拉进群还能给群主赚分成。")
        .await;
    let _ = bot
        .set_my_description()
        .description(
            "猫探：Telegram 全网搜索引擎。\n\n发送关键词即可搜索频道、群组和视频；在任意聊天输入 @机器人 关键词 也能直接搜。\n\n把我拉进群，群成员发「搜 关键词」即可搜索，结果自动清理不刷屏，搜索分成归群主。",
        )
        .await;
}

async fn handle_callback(
    bot: TgBot,
    q: CallbackQuery,
    ctx: BotRuntimeContext,
) -> std::result::Result<(), teloxide::RequestError> {
    let Some(data) = q.data.clone() else {
        return Ok(());
    };
    let uid = Some(q.from.id.0 as i64);
    let parts: Vec<&str> = data.split('|').collect();

    match parts.as_slice() {
        // Pagination / Tab / Video Sub-Filter / Sort switch: s|qid|cat|vsub|sort|page
        ["s", qid, cat_str, vsub_str, sort_str, page_str] => {
            let Some(raw_query) = ctx.engine.storage.get_query_token(qid).await.ok().flatten() else {
                let _ = bot
                    .answer_callback_query(q.id.clone())
                    .text("这条搜索已过期，请重新发送关键词。")
                    .show_alert(true)
                    .await;
                return Ok(());
            };
            let _ = bot.answer_callback_query(q.id.clone()).await;
            let req = SearchRequest {
                raw_query,
                category_filter: DocKind::from_str_lossy(cat_str),
                video_filter: VideoSubFilter::from_code(vsub_str),
                sort_mode: SortMode::from_code(sort_str),
                page: page_str.parse().unwrap_or(1),
                page_size: 8,
                tg_user_id: uid,
                source_group_id: None,
                bot_profile: ctx.endpoint.profile_mode,
                explain: false,
            };
            if let Ok(resp) = ctx.engine.search(req.clone()).await {
                let in_group = q.regular_message().map(|m| m.chat.is_group() || m.chat.is_supergroup()).unwrap_or(false);
                let (html, kb) = render_search_page(
                    &resp,
                    &req,
                    qid,
                    ctx.endpoint.companion_bot_username.as_deref(),
                    if in_group { PageContext::Group } else { PageContext::Private },
                );
                if let Some(message) = q.regular_message() {
                    let _ = bot
                        .edit_message_text(message.chat.id, message.id, html)
                        .parse_mode(ParseMode::Html)
                        .disable_link_preview(true)
                        .reply_markup(kb)
                        .await;
                }
            }
        }
        // In-Bot Secondary Channel Aggregation Preview: p|peer_id|back_qid
        ["p", peer_id_str, back_qid] => {
            let _ = bot.answer_callback_query(q.id.clone()).await;
            if let Ok(peer_id) = peer_id_str.parse::<i64>() {
                if let Ok(card) = ctx.engine.build_peer_preview(peer_id).await {
                    let (html, kb) = render_peer_preview_card(&card, back_qid);
                    if let Some(message) = q.regular_message() {
                        let _ = bot
                            .edit_message_text(message.chat.id, message.id, html)
                            .parse_mode(ParseMode::Html)
                            .disable_link_preview(true)
                            .reply_markup(kb)
                            .await;
                    }
                }
            }
        }
        // 1:1 Internal Loop Swap (Group UV Earnings -> Ad Balance)
        ["w", "swap_all"] => {
            let user_id = q.from.id.0 as i64;
            let wallet = ctx.engine.storage.get_wallet(user_id).await.unwrap_or_default();
            if wallet.earning_balance_cents > 0 {
                if let Ok(updated) = ctx
                    .engine
                    .storage
                    .swap_earning_to_ad_balance(user_id, wallet.earning_balance_cents)
                    .await
                {
                    let _ = bot
                        .answer_callback_query(q.id.clone())
                        .await;
                    if let Some(message) = q.regular_message() {
                        let text = format!(
                            "✅ <b>1:1 免手续费兑换成功！</b>\n📢 当前广告推广金余额：<code>${:.2} USDT</code>\n🏆 剩余可提现群收益：<code>${:.2} USDT</code>",
                            updated.ad_balance_cents as f64 / 100.0,
                            updated.earning_balance_cents as f64 / 100.0
                        );
                        let _ = bot
                            .edit_message_text(message.chat.id, message.id, text)
                            .parse_mode(ParseMode::Html)
                            .await;
                    }
                    return Ok(());
                }
            }
            let _ = bot.answer_callback_query(q.id.clone()).await;
        }
        // Group settings toggles
        ["g", action, chat_id_str] => {
            if let Ok(cid) = chat_id_str.parse::<i64>() {
                if !is_chat_admin(&bot, ChatId(cid), q.from.id.0 as i64).await {
                    let _ = bot
                        .answer_callback_query(q.id.clone())
                        .text("只有群主或管理员可以修改设置。")
                        .show_alert(true)
                        .await;
                    return Ok(());
                }
                let _ = bot.answer_callback_query(q.id.clone()).await;
                if let Ok(Some(mut gs)) = ctx.engine.storage.get_group_settings(cid).await {
                    {
                        if *action == "trig" {
                            gs.trigger_mode = if gs.trigger_mode == "prefix" {
                                "all".to_string()
                            } else {
                                "prefix".to_string()
                            };
                        } else if *action == "idx" {
                            gs.allow_public_index = !gs.allow_public_index;
                        }
                        let _ = ctx.engine.storage.upsert_group_settings(&gs).await;
                    }
                }
            }
        }
        // Page indicator ("2/5"): nothing to do.
        _ => {
            let _ = bot.answer_callback_query(q.id).await;
        }
    }
    Ok(())
}

async fn handle_inline_query(
    bot: TgBot,
    q: InlineQuery,
    ctx: BotRuntimeContext,
) -> std::result::Result<(), teloxide::RequestError> {
    let query_str = q.query.trim();
    if query_str.is_empty() {
        // No query yet: offer a shortcut into the bot instead of an empty list.
        bot.answer_inline_query(q.id, Vec::<InlineQueryResult>::new())
            .button(InlineQueryResultsButton {
                text: "🐱 输入关键词搜索，或点此打开猫探".into(),
                kind: InlineQueryResultsButtonKind::StartParameter("inline".into()),
            })
            .cache_time(300)
            .await?;
        return Ok(());
    }

    // `offset` is the page Telegram asks for when the user scrolls (next_offset below).
    let page: usize = q.offset.parse().unwrap_or(1).max(1);
    let req = SearchRequest {
        raw_query: query_str.to_string(),
        page,
        page_size: 20,
        tg_user_id: Some(q.from.id.0 as i64),
        bot_profile: ctx.endpoint.profile_mode,
        ..Default::default()
    };

    let Ok(resp) = ctx.engine.search(req).await else {
        return Ok(());
    };
    let token = query_token(query_str);
    let _ = ctx.engine.storage.put_query_token(&token, query_str).await;

    let articles: Vec<InlineQueryResult> = resp
        .hits
        .iter()
        .map(|hit| {
            let d = &hit.document;
            let title = clean_title(&d.title, &d.peer_title, 60);
            let mut desc = vec![d.peer_title.clone()];
            if let Some(dur) = d.media_meta.human_duration() {
                desc.push(dur);
            }
            if hit.impersonation_warning {
                desc.push("⚠️ 疑似高仿".into());
            }
            let desc = desc.join(" · ");
            let msg_html = format!(
                "{} <a href=\"{}\">{}</a>\n<i>{}</i>",
                d.doc_kind.icon(),
                escape_html(&d.url),
                escape_html(&title),
                escape_html(&desc)
            );
            // Stable ids (`d:<doc_id>`, max 64 bytes) let chosen_inline_result feedback
            // credit the right document and let Telegram cache results correctly.
            let id = if d.doc_id.len() <= 62 { format!("d:{}", d.doc_id) } else { format!("h:{}", query_token(&d.doc_id)) };
            let item = InlineQueryResultArticle::new(
                id,
                format!("{} {}", d.doc_kind.icon(), title),
                InputMessageContent::Text(
                    InputMessageContentText::new(msg_html).parse_mode(ParseMode::Html),
                ),
            )
            .description(desc);
            InlineQueryResult::Article(item)
        })
        .collect();

    let mut answer = bot
        .answer_inline_query(q.id, articles)
        // Results use the searcher's category affinity, so they are personal.
        .is_personal(true)
        .cache_time(60)
        .button(InlineQueryResultsButton {
            text: format!("在机器人里看「{}」的全部结果", truncate_chars(query_str, 12)),
            kind: InlineQueryResultsButtonKind::StartParameter(format!("q_{token}")),
        });
    if resp.has_next_page {
        answer = answer.next_offset((page + 1).to_string());
    }
    answer.await?;
    Ok(())
}

fn truncate_chars(s: &str, n: usize) -> String {
    let mut out: String = s.chars().take(n).collect();
    if s.chars().count() > n {
        out.push('…');
    }
    out
}

/// Infers the payout chain from a receiving address: TRON base58 (`T` + 33 chars) or
/// TON (raw `0:<64 hex>` / user-friendly 48-char base64url).
fn withdrawal_chain_for_address(addr: &str) -> Option<&'static str> {
    const B58: &str = "123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz";
    if addr.len() == 34 && addr.starts_with('T') && addr.chars().all(|c| B58.contains(c)) {
        return Some("TRC20");
    }
    if let Some(hex) = addr.strip_prefix("0:").or_else(|| addr.strip_prefix("-1:")) {
        if hex.len() == 64 && hex.chars().all(|c| c.is_ascii_hexdigit()) {
            return Some("TON");
        }
    }
    if addr.len() == 48
        && addr
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '+' || c == '/')
    {
        return Some("TON");
    }
    None
}

fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

#[cfg(test)]
mod withdraw_tests {
    use super::withdrawal_chain_for_address;

    #[test]
    fn detects_payout_chains() {
        assert_eq!(withdrawal_chain_for_address("TXYZopYRdj2D9XRtbG411XZZ3kM5VkAeBf"), Some("TRC20"));
        assert_eq!(withdrawal_chain_for_address("EQD4FPq-PRDieyQKkizFTRtSDyucUIqrj0v_zXJmqaDp6_0t"), Some("TON"));
        assert_eq!(
            withdrawal_chain_for_address("0:83dfd552e63729b472fcbcc8c45ebcc6691702558b68ec7527e1ba403a0f31a8"),
            Some("TON")
        );
        assert_eq!(withdrawal_chain_for_address("0xabc"), None);
        assert_eq!(withdrawal_chain_for_address("TOOSHORT"), None);
    }
}
