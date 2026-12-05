# 猫探 MaoTan — Rust Telegram 混合搜索引擎机器人

**直接体验：** [@maotan_bot](https://t.me/maotan_bot) · 备用号 [@maotan_vip_bot](https://t.me/maotan_vip_bot)

代码内部名为 SouSou（搜搜），各 crate 以 `sousou-*` 命名。

基于 **Rust 2024 Workspace (8 Crates)** 构建的高并发 Telegram 群聊 / 频道 / 视频资源 / 长文混合搜索引擎，融合 **Twitter (X) 开源 `Home-Mixer` 管线与 `Tweepcred` 图权威思想** 及针对中文 TG 视频垂类的深度自研算法。

## 核心特性

1. **视频垂类四大针对性增强 (`sousou-algo` + `sousou-index`)**
   - **番号双向归一化精准引擎 (`extract_media_codes`)**：自动归一 `SSNI-888` / `ssni888` / `FC2-PPV-3192841` 等写法并赋予高额精确权重。
   - **真长片识别 vs 30秒引流假片重锤 (`evaluate_video_quality`)**：置顶直出完整高清长片，自动对 `<65s` 且含“付费门槛群/点下方解锁完整版”诱饵词的引流假片施加 `bait_clip_penalty`，并支持 `[长片>15m | 高清 | 中字]` 快捷筛选。
   - **片源指纹跨频道去重 (`compute_media_fingerprint`)**：即使搬运号彻底重写文案标题，同片源特征视频自动聚合折叠，配合 64-bit `SimHash`（汉明距离 $\le 3$）消除矩阵刷屏。
   - **红线硬熔断 (`SafetySentinel`)**：对 CSAM 等违法红线暗语执行毫秒级零容忍秒拒并自动拉黑来源频道。

2. **单后端多 Bot 矩阵防 iOS 屏蔽 (`MultiBotOrchestrator`)**
   - 支持通过 `BOT_MATRIX_CONFIG` 在同一索引与账本底座上同时挂载 **`safe_ios` 合规主号**（防苹果端 `restricted_on_ios` 黑屏屏蔽并引导分流）与 **`full_access` 资源专享子号/备用号**。

3. **Twitter `Home-Mixer` 7 阶管线 + 自研 `TGCred` 反假群**
   - `Tantivy`（Jieba + 繁简合一 + 番号索引）与 `Qdrant`（本地 `fastembed/ort` ONNX 或云端兼容 API）并发双路召回。
   - 基于频道转发图谱、官方相似推荐图谱与订阅阅读健康比计算 `TGCred`，自动识别高僵尸粉无真实引用的高仿诈骗群（标记 `⚠️ 疑似高仿刷量` 并降权）。

4. **三通道防封自动爬群 + 商业化裂变闭环 + 白盒控制台**
   - **三通道采集**：① `t.me/s/` 无号极速网页镜像 ② `grammers` MTProto 免进群补全与 `getChannelRecommendations` 相似频道裂变 ③ `<450` 水位私密群驻留池（死群自动退群腾名额）。
   - **变现与增长飞轮**：内置关键词实时竞价置顶广告、底部赞助商按钮、USDT-TRC20/TON 充值回调接口，以及「拉 Bot 进群赚 UV 分成 $\rightarrow$ 1:1 免损兑换推广金」内循环账本。
   - **Web 白盒排序透视镜 (`http://127.0.0.1:8088`)**：在线拖动滑块热更新排序权重（无需重启），实时透视任意查询词每条结果的 12 维得分拆解。

## 快速启动

```bash
# 1. (可选) 启动生产级存储组件 PostgreSQL 16 + Redis 7 + Qdrant
# 若未启动 Docker，服务会自动降级至嵌入式内存索引与演示数据集直接运行
docker compose up -d

# 2. 复制并按需配置环境变量（Bot Token / MTProto API_ID / Embedding 模式）
cp .env.example .env

# 3. 运行全工作区算法与端到端测试
cargo test --workspace

# 4. 启动统一服务并打开 http://127.0.0.1:8088 体验白盒排序透视镜
cargo run -p sousou-server
```

## 部署到 Railway

项目根目录的多阶段 `Dockerfile` 基于 Debian trixie（`ort` 预编译的 ONNX Runtime 静态库需要 glibc ≥ 2.38、GCC ≥ 13，bookworm 上会链接失败）。

```bash
railway up --service maotan-server --detach
```

生产环境要点：

- `ADMIN_API_TOKEN` 与 `PAYMENT_WEBHOOK_SECRET` 必须设成长随机串（`openssl rand -hex 32`）；默认值写在 `.env.example` 里，等于公开。查看当前值：`railway variables --service maotan-server --kv`。
- 给服务挂一个卷到 `/app/data`，否则每次重新部署 Tantivy 索引和 MTProto 会话文件都会丢失（Postgres 里的数据还在，但全文检索会搜不到旧内容）。
- 配置了 `DATABASE_URL` 时默认不导入演示数据（演示频道的用户名是编的，可能撞上真实频道）；需要时设 `SEED_DEMO_DATA=true`。
- Bot 用长轮询（getUpdates）：同一个 Token 同时只能有一个实例在跑，线上运行时本地不要再用同一套 Token 启动。

## 后台管理 API

所有 `/api/admin/*` 接口都需要请求头 `x-admin-token: <ADMIN_API_TOKEN>`。金额单位一律是美分（USDT × 100）。资金和内容治理类操作都会写入审计日志（`/api/admin/audit`）。

| 接口 | 用途 |
| :--- | :--- |
| `GET /api/admin/overview` | 运行指标 + 资金汇总（余额总额、今日广告消耗、待审提现/广告、未处理举报） |
| `GET /api/admin/ads?status=pending` | 广告列表（`pending` / `approved` / `rejected` / `all`） |
| `POST /api/admin/ads/{id}/review` | `{"approve": true}` 通过；驳回必须带 `note` |
| `POST /api/admin/ads/{id}/active` | `{"active": false}` 暂停 / 恢复 |
| `GET /api/admin/wallets`、`GET /api/admin/wallets/{uid}` | 钱包排行；单个用户的钱包、流水、提现记录 |
| `POST /api/admin/wallets/{uid}/adjust` | 手动上分 / 扣分：`{"balance": "ad"\|"earning", "amount_cents": 500, "memo": "线下转账", "request_id": "可选幂等键"}`，余额不允许扣成负数 |
| `GET /api/admin/transactions?uid=` | 资金流水 |
| `GET /api/admin/withdrawals?status=pending` | 提现队列 |
| `POST /api/admin/withdrawals/{id}/paid` | `{"payout_tx_hash": "..."}` 标记已打款 |
| `POST /api/admin/withdrawals/{id}/reject` | `{"reason": "..."}` 驳回并退回冻结收益 |
| `GET /api/admin/reports?status=open` | 用户 `/report` 举报队列 |
| `POST /api/admin/reports/{id}/resolve` | `{"action": "dismiss"\|"takedown", "note": "..."}` |
| `POST /api/admin/takedown` | 下架：`{"target": "@频道 / t.me 链接 / t.me/频道/消息ID / peer_id", "reason": "...", "blacklist": true}`，或直接传 `doc_ids` |
| `GET /api/admin/peers?q=&status=` | 收录频道检索（含已索引文档数） |
| `DELETE /api/admin/blacklist/{id}` | 删除黑名单规则（对应频道恢复为 active） |
| `GET /api/admin/analytics?days=7` | 搜索分析：日趋势、热词、零结果词（零结果词就是下一步该去采集的方向） |
| `GET /api/admin/audit` | 审计日志 |

计费规则：

- **广告按 CPM 精确计费**：每次展示扣 `bid_cpm_cents / 1000` 美分，不足 1 分的部分累计到下次。自助广告（`owner_tg_uid ≠ 0`）从广告主推广金里扣；后台录入的 `owner_tg_uid = 0` 为线下结算的赞助位，只记消耗、不扣钱包。
- **每日预算**按 UTC 零点自动重置。推广金扣完后广告自动停投，充值后自动恢复。
- **`/newad` 提交的广告默认待审核**，审核通过后才会投放。
- **`/withdraw 金额 地址`**：提交时先冻结对应收益；后台标记打款，或驳回后自动退回。
- **数据库迁移**按 `schema_migrations` 表记录版本，每个迁移只执行一次，启动时加 advisory lock 防止多实例并发。

账本测试可以接真实 Postgres 跑（务必用一次性的测试库）：

```bash
TEST_DATABASE_URL=postgres://user@127.0.0.1:5432/sousou_test \
TEST_REDIS_URL=redis://127.0.0.1:6379 \
cargo test -p sousou-storage --test ledger
```

## BotFather 手动设置

这几项只能在 @BotFather 里设置，代码改不了：

- `/setinline` 开启内联模式，`/setinlinefeedback` 设为 100%（或按量设 10%）：用户在内联结果里选中哪条，会作为点击信号回传给排序。
- `/setprivacy` 设为 Disable：群里不带 `/` 的「搜 关键词」消息才能被机器人收到。
- `/setprivacy_policy`（或 Bot Settings 里的 Privacy Policy）：开发者条款 §4 要求提供隐私政策。
- Bot Settings → Configure Mini App 把 `https://<域名>/feed` 设为 Main Mini App，资料页会出现「打开应用」按钮。

机器人启动时会自动设置：按私聊 / 群 / 群管理员区分的命令菜单、简介（description / short description）、左下角 Mini App 菜单按钮。

## 采集审核（防止扩散跑偏）

链接扩散只在**审核通过**的频道上继续，跑偏的区域根本不会被展开：

1. **规则审核**（总是开启）：涉未成年关键词（SafetySentinel）、网赌推广特征、诈骗 / 洗钱服务特征、语言（`CRAWLER_LANGUAGES=zh` 时要求以中文为主，日文假名也算）。网赌、诈骗、涉未成年直接下架并拉黑；语言不符只退役。互推频道里夹带的单条赌博 / 洗钱广告也会被丢弃。
2. **AI 审核**（设置 `REVIEW_API_MODEL` 后开启）：规则放行的新频道再交给大模型判断；拿不准的进入「频道与下架 → 待审核」，通过前不出现在搜索里，也不继续扩散。AI 只打标签、不直接拉黑（永久下架只来自可编辑的规则）。设置 `REVIEW_API_MODEL_SECONDARY` 后，主模型标记的问题（年龄存疑、网赌、诈骗、其他违法）要第二个模型也同意才转人工；主模型看到明确的涉未成年词则直接转人工。AI 判定的成人内容会打“成人”标记。AI 接口出错时退回规则判断，不会卡住采集。
3. **人工决定优先**：后台通过或拒绝过的频道，之后的自动审核不会改动（涉未成年检查除外）。

同一频道的多个用户名（`data-post` 里的主用户名不同）只按主用户名收录。

规则或 AI 调整之后，在后台「频道与下架」点「重新审核全部频道」清理存量。

## 违禁词管理

后台「违禁词」页面可以增删改 8 类词表（直接拦截、明确指向未成年、年龄模糊、例外词、性相关、网赌强 / 弱信号、诈骗洗钱）。修改立即在搜索过滤、内容入库和频道审核三处生效，存进数据库（`app_settings.keyword_sets`），每次改动都记入操作日志（增加 / 删除了哪些词）。页面上的「测试」框可以贴一段文字看会命中哪条规则。改完词表后点「按新词表重新审核全部频道」清理存量。

所有词表都可以在后台自由增删改（包括涉未成年相关的两类）；删除这两类里的词时确认框会提示影响，所有改动记入操作日志。默认词表在 `crates/sousou-algo/src/keywords.rs`，每一类都可以「恢复默认」。

### 接入 MTProto 协议号（可选）

协议号用来调用 Telegram 官方的「相似频道」推荐做扩散。**请用专门的小号**：登录生成的会话文件就是这个账号的完整登录权限。

1. 用小号登录 https://my.telegram.org →「API development tools」→ 创建应用（名称随意），记下 `api_id` 和 `api_hash`。
2. 在本机项目目录运行 `cargo run -p sousou-server --bin mtproto-login`，按提示输入 api_id、api_hash、手机号、Telegram 发来的验证码（以及两步验证密码，如有）。会生成 `data/sessions/acc_<手机号>.json`。
3. 把凭证放进 Railway 加密变量（凭证不经过任何聊天记录）：
   ```
   railway variable set TG_API_ID=<api_id> TG_API_HASH=<api_hash> --service maotan-server --skip-deploys
   railway variable set TG_SESSIONS_JSON --stdin --service maotan-server < data/sessions/acc_<手机号>.json
   ```
4. 服务重启后，后台「采集 → 协议号」里会出现这个账号。自动加入私密群默认关闭（`CRAWLER_JOIN_PRIVATE_INVITES=false`）。

## 开源许可

本项目以 [GNU AGPL-3.0](LICENSE) 协议开源：可以自由使用、修改和部署；如果把修改后的版本作为网络服务（例如另一个搜索机器人）提供给他人使用，需要按同样的协议公开修改后的源代码。

部署自己的实例时请注意：

- `.env`、`data/`（索引、MTProto 会话文件）都已在 `.gitignore` 中，不要提交。MTProto 会话文件等同于账号登录凭证。
- `ADMIN_API_TOKEN`、`PAYMENT_WEBHOOK_SECRET` 务必换成随机长串，`.env.example` 里的默认值是公开的。
- `CRAWLER_ENABLED=false` 可以只停爬取：机器人、搜索和后台照常运行，抓取队列保留到重新开启。
