# GPUI Kit 桌面端迁移方案

本文件记录 `gpui-kit` 分支的迁移方案与当前进度。目标是用 Rust GPUI Kit 替换
Tauri/React 桌面前端，并把可直接复用的 hub 通信与状态逻辑收敛到
`crates/wechat-hub-client`，在功能与行为达到 parity 前继续保留现有 Tauri 桌面端。

## 约束

- 迁移在 `gpui-kit` 分支独立进行，不改动主工作区的 MSRV 与发布流水线；PoC 本地锁定
  Rust 1.100.1（GPUI Kit 1.1.0 的 `gpui-macros` 需要较新工具链）。
- `wechat-hub-client` 不依赖 GPUI 或 Tauri，单元测试独立运行。
- 正常情况下只从系统 keyring 读取访问凭据；环境变量 token 仅在设置
  `AGENT_WECHAT_DESKTOP_CONFIG` 指向合成配置时生效。
- `needs_review` 与终态失败的发送/传输任务不自动重试；可重试错误才向用户显示 Retry。
- `GPUI_POC_TRACE=1` 会输出消息正文与 AI 对话内容，只允许用于合成数据环境。

## 分阶段计划

| 阶段 | 范围 | 状态 |
| --- | --- | --- |
| Phase 0 | GPUI Kit PoC：hub API/SSE、keyring、扫码登录、会话列表与输入框、CJK IME/emoji、语音、视频 spike、托盘、通知、打包与 parity 脚手架 | 已完成 |
| Phase 1 | 抽取 UI 无关共享核心 crate `wechat-hub-client` | 已完成 |
| Phase 2 | 聊天纵向切片 + 模拟器 parity 检查脚本 `scripts/simulator-parity.mjs` | 已完成 |
| Phase 3 | 媒体/语音/视频、AI 与设置、通讯录、好友请求、群聊、全局搜索、引用与 @ 提醒、Support 工作区 | 已完成 |
| Phase 4 | 桌面集成：托盘与通知动作、单实例、自启动、更新器、打包与签名（含 macOS inline reply 的 API 缺口） | 待开始 |
| Phase 5 | parity 测试场景补齐、替代 Argos 回归、保留 Tauri 回退并切流 | 待开始 |

## 本轮交付：Phase 3 通讯录、请求、群聊、搜索与消息交互

- `crates/wechat-hub-client/src/models.rs`：新增 `TextMentions`、`TextMentionPosition`、
  `MentionOption`、`QuoteTarget`、`SendTextOptions` 与 `build_mentions`；在 hub 侧校验
  之前先做本地 UTF-16 偏移与收件人合法性校验；`Thread` 增加 `read_state_version`。
- `crates/wechat-hub-client/src/client.rs`：`send_text_with` 支持引用回复、群 @ 提醒与
  调用方指定的幂等键；无引用时不附加 `kind` 字段。
- `crates/wechat-hub-client/src/state.rs`：新增本地已读标记与版本号更新、草稿会话创建
  （从通讯录或原始微信号直接发起会话）。
- `src/chat_view/contacts_ui.rs`：通讯录分组（个人/公众号/服务号/企业微信/系统）、
  联系人详情与备注/关系隐私编辑、删除联系人、按微信号或昵称搜索发现与好友请求预检。
- `src/chat_view/requests_ui.rs`：好友请求收件箱（全部/收到/发出过滤、服务端搜索、
  分页、历史消息、接受与删除）。
- `src/chat_view/groups_ui.rs`：群详情与成员目录/分页搜索、成员 @ 选择、消息引用、
  会话内搜索与详情面板。
- `src/chat_view/search_ui.rs`：跨联系人、会话与本地已加载消息的全局搜索。
- 数据一致性：备注与隐私保存失败时回滚并给出结构化提示；读状态按 hub 返回的版本号推进。

## 验证结果

本轮在 Linux 上通过：

- `cargo +1.100.1 fmt --all --check`
- `cargo +1.100.1 check --offline --locked --all-targets`
- `cargo +1.100.1 clippy --offline --locked --all-targets -- -D warnings`
- `cargo +1.100.1 test --offline --locked --workspace --all-targets`（74 项通过）

`scripts/simulator-parity.mjs` 已通过（登录、双端收发、图片/文件/视频/语音 media
状态）。本轮另用合成 hub 与 Xvfb/xdotool 冒烟验证了通讯录加载与分组展开、联系人详情、
请求空态、全局搜索、设置面板，以及通过 hub API 建群后的群详情、成员面板、详情面板、
@ 选择器与会话内搜索；期间修复了 GPUI 调试构建下重复无障碍节点 id 导致的崩溃
（设置账户详情、联系人详情、群成员行、请求历史行）。通讯录/请求/群聊/搜索尚未并入
`simulator-parity.mjs` 的自动化场景。

## Windows 手工测试清单

在 Windows 上按 `README.md` 的构建步骤生成 release 与便携包后，针对合成 hub 逐项检查：

1. 通讯录：分类浏览、搜索发现、备注保存与回滚、关系隐私切换、删除联系人。
2. 好友请求：过滤、分页、服务端搜索、接受与删除、结果提示。
3. 群聊：群详情、成员分页与搜索、@ 成员（含 @all）、引用回复、会话内搜索。
4. 全局搜索与已读态：切换会话后未读清零、版本号同步。
5. 既有能力回归：CJK IME 与彩色 emoji、语音播放、视频内联播放、附件上传、托盘与通知、
   离线模式与缓存清理、AI 配置与 SSE 流式对话。

## 本轮交付：Phase 3 Support 工作区（含自动化）

- `crates/wechat-hub-client/src/support/`：`store.rs`（每账号 JSON 文档，镜像浏览器
  localStorage 文档结构）、`state.rs`（工单记录与草稿状态机、`build_draft_messages`）、
  `rules.rs`（A1–A12 / B1–B8 / C1–C9 / D8–D10 规则矩阵与确认语义）、`records.rs`
  （200 条自动记录环形缓冲）、`leads.rs`（D1–D7 线索卡）、`human_at.rs`（人工发言锚点）、
  `sent_ledger.rs`（频率账本）、`risk.rs`（频率层/工作与安静时段/A4 关键词/A7 输出检查/
  A12 与 C7 人工暂停/A2 回复时机）、`ai_config_gate.rs`（AI 配置 fail-closed 缓存）、
  `executor.rs`（单定时器截止时间调度）、`auto.rs`（直聊自动回复管线）、
  `group_auto.rs`（群聊 @ 自动回复）、`group_mention.rs`（C7 范围与确认判定）、
  `friend_auto.rs`（好友请求自动通过）、`lifecycle.rs`（每账号后台 worker）。
- `src/chat_view/support_ui.rs`：Support 工作区（队列/会话/草稿面板）、提示词抽屉、
  自动规则抽屉（四段规则、确认弹窗、群列表与逐群配置、线索卡编辑器）、自动记录面板、
  群列表只读选择、会话头部「标记为客服 / 取消标记」。
- `src/chat_view.rs`：`RailView::Support` 激活与清除；SSE `message.committed` 新鲜事件
  送入直聊/群聊/好友自动与人工锚点；`send.updated` 回填本地发送标识；每帧事件作为
  deadline 唤醒源；rail 显示待接管数量；发送权限拒绝后工作台发送禁用。
- `src/chat_view/ai_ui.rs`：保存 AI 设置时同步刷新自动化 AI 配置门。
- 文档：`README.md` 增加 Support 工作区与自动化说明、trace 事件与发送闸门说明。

## 验证结果

- `cargo +1.100.1 fmt --all --check`、`cargo +1.100.1 clippy --workspace --all-targets --locked -- -D warnings`、`cargo +1.100.1 test --workspace --locked`（160 项通过；含 support 核心、规则/频率/风控、直聊/群聊/好友自动化管线与 per-account worker 集成测试）均通过。
- `cargo +1.100.1 check -p agent-wechat-desktop-gpui --no-default-features` 通过。
- 本轮补充的自动化测试覆盖：直聊 A3 欢迎语/失败转人工/`needs_review` 不重试/A5 兜底/人工暂停/A4 关键词、群聊 @ 回复（@ 提问者、去重水位、频率/账本、C2 覆盖、关键词 hold）、好友请求自动通过（基线、黑名单、通过关键词、失败停机与重开）、worker 命令通道与共享 AI 配置门/发送闸门、AI 配置 fail-closed 重新打开后重放等待队列。
- 缺口修复：自动化所有发送遵守 `GPUI_POC_SEND` 闸门（此前只有工作台手动发送受控）；UI 与 worker 共享同一 AI 配置门缓存（保存 AI 设置后 worker 立即生效）；`ChatView::Drop` 停止 worker；首次收到消息/打开 Support 不再误停 worker；生成草稿使用共享 store（此前读到空 store）；群聊自动回复幂等键的 attempted 集合改为实例级；工作台事件补齐 `support.*` trace。
- Windows 手工检查清单见 `README.md`。

## 本轮交付：界面视觉对齐 wechat-ui 深色设计

- `src/theme.rs`：把 `wechat-ui/src/styles/base.css` 的深色 token 映射为 GPUI Kit 组件主题（背景、面板、边框、主色、气泡渐变、头像渐变、未读角标），在 `gpui_kit::init` 之后安装；`main.rs` 改用 `gpui_kit::assets::AllAssets` 以使用完整 Lucide 图标集。
- `src/chat_view.rs`：移除调试用顶栏与状态条，重做外壳——64px 图标 rail（账号头像与连接状态点、账号菜单、带角标的视图图标、底部设置）、284px 会话侧栏（标题/搜索/图标按钮，行内头像、时间、未读角标、置顶与免打扰标记）、60px 聊天头（头像/标题/副标题/操作按钮与客服标记 chip）、渐变收发气泡（17px 圆角、引用块、悬浮 Quote 动作、时间戳）、悬浮式圆角 composer（附件 chip、@ 提示、发送按钮与提示文案）、全屏登录页（品牌面板 + 登录卡片、二维码）、全局搜索居中弹层、底部悬浮 toast。
- `src/chat_view/{contacts_ui,requests_ui,ai_ui,support_ui,settings_ui,search_ui}.rs`：统一为深色 surface（面板背景、圆角输入框、标题层级、空态居中、胶囊分段/筛选按钮、设置页左侧分类导航）；搜索/通讯录/好友请求头像改用与网页一致的名称渐变；清理硬编码 `rgb(...)` 调试色，改用主题助手。
- `src/chat_view.rs`：新增 `GPUI_POC_VIEW`（`contacts`/`requests`/`ai`/`support`/`settings`）启动视图覆盖，便于逐页截图验证。
- 本地使用 `Label` 替换 gpui-component 的 `Label`，让文字继承父级字号与颜色（gpui-component 的 `Label` 固定取主题前景色，导致弱化说明文字与气泡内文字无法跟随）。

## 本轮交付：国际化与品牌 Logo

- `src/i18n.rs` + `i18n/zh.json`：英文源字符串、中文对照表（占位符统一为位置式 `{}`，单测校验占位符一致、回退与切换）；语言按系统语言首次检测并保存到本地数据目录 `gpui-locale.json`。全部界面文案（会话、通讯录、好友请求、群聊、搜索、AI、Support 工作台与自动化规则/记录、设置、登录页、toast、媒体错误与登录阶段、托盘菜单/提示）接入 `i18n::t`/`trf!`。
- `src/chat_view.rs`、`src/chat_view/settings_ui.rs`：设置新增 **Language** 分类（中文/English），登录页右上角同样可切换；切换后刷新窗口标题、24 个输入框占位符、默认 AI 会话标题，并通知托盘更新菜单与提示。
- `src/assets.rs`、`assets/`、`build.rs`：新增品牌资源源（在 `AllAssets` 之上提供 `assets/agent-wechat-logo.png`/`.svg` 与 `app-icon.png`），登录品牌区、空会话欢迎页、侧栏空态与空闲聊天头改用真实 Logo；托盘改用品牌图标；通过 `assets/windows.rc` + `embed-resource` 将 `app.ico` 嵌入 Windows 可执行文件，`WindowOptions.icon` 提供给支持窗口图标的平台；`main.rs` 改用 `assets::AppAssets`。
- `src/tray.rs`：托盘句柄可刷新，菜单项与提示随语言即时更新。
- 清理 i18n 期间的临时分析脚本，仅保留 `scripts/simulator-parity.mjs`。

## 本轮交付：主题外观与气泡样式迁移

- `src/ui_settings.rs`：新增本机外观设置文档 `gpui-ui-settings.json`（本地数据目录，与微信资料分开），字段对齐浏览器端 `vane.wechat.ui-settings`：主题模式（`dark`/`light`）、界面主题色（蓝/绿/紫/橙/玫红）、气泡字号（12–18px，0.5px 步进）、收发气泡颜色（空=跟随主题，或 `#rrggbb`），并容错解析缺失或越界字段。
- `src/theme.rs`：把主题模式与主题色映射到 GPUI Kit `Theme`（`ThemeColor`/`ThemeTokens`）：深浅两套背景、面板、边框、文字 token，`primary`/`ring`/`caret`/`sidebar`/`link` 跟随所选 accent，气泡渐变/文字/次要文字/引用块按对比度选择深色或白色文字；启动时 `theme::install` 恢复保存的设置，切换时 `Theme::update` 重绘全部窗口。
- `src/chat_view/settings_ui.rs`：设置页新增 **Appearance**（深浅模式、五个主题色圆点与选中标记）与 **Bubble style**（对方/我方预设色、色块预览、`#rrggbb` 输入框、Auto 按钮、气泡字号滑块）。全部使用 GPUI Kit `Button`/`Input`/`Slider`/`Icon` 组件与主题 token；修改即时生效并写入本地文档。
- `src/chat_view.rs`、`src/chat_view/{ai_ui,support_ui}.rs`：聊天气泡、AI 气泡与客服工作台气泡统一读取动态字号、气泡填充、气泡文字与次要文字颜色；列表选中、rail 激活、请求/客服/AI 选中边框改用动态 `accent_alpha`，不再固定默认蓝。
- `i18n/zh.json`：补齐 Appearance / Bubble style 的中英文案（主题名、控件标签、自定义色值提示）。
- `README.md`：补充外观与气泡设置说明及本地存储位置。

## 本轮交付：聊天列表拖拽调宽

- `src/chat_view.rs`：聊天列表与聊天区之间改用 GPUI Kit `resize_handle` 分隔线（`HandleEdge::Trailing`，保留单条边界线与 hover/drag 指示）；拖拽实时调整列表宽度并限制在 200–420px，同时按窗口宽度、停靠侧栏与聊天区最小 360px 计算当前上限；双击分隔线恢复响应式默认宽度。
- `src/ui_settings.rs`：`gpui-ui-settings.json` 新增可选 `threadListWidth`，拖拽结束后保存、启动时恢复，缺失或非法值继续使用默认宽度。
- 实拍验证：真实指针拖拽 272→350/368px、左右夹取至 200/420px、拖出窗口后松开仍保存、双击复位、重启后恢复保存宽度、窄窗口与打开详情面板时自动夹取并保持聊天区可用；`README.md` 补充操作说明。

## 本轮交付：只读朋友圈桌面浏览

- `crates/wechat-profile/src/sns.rs`：读取官方 profile 的 `db_storage/sns/sns.db`（`SnsTimeLine`、`SnsMainTimeLineBreakFlag`、`SnsUserTimeLineBreakFlagV2`），解析朋友圈 XML、点赞/评论/位置/分享/媒体元数据；按官方缓存规则读取 `cache/<YYYY-MM>/Sns/{Img,Video}` 下的 V2 `.dat` 图片缩略图/原图与视频 MP4，全程只读、不写 profile。
- `crates/wechat-core/src/moments*.rs`：新增 `Core::moments_page`、`Core::moment`、`Core::moment_media` 以及只读 `Moment`、`MomentPage`、`MomentQuery`、`MomentMediaVariant` 等公共类型与错误映射。
- `crates/wechat-api/src/moments.rs`：新增 `GET /v1/accounts/{a}/moments`、`GET /v1/accounts/{a}/moments/{id}`、`GET /v1/accounts/{a}/moments/{id}/media/{index}/content`；列表支持 `author`/`before`/`limit` 分页，媒体支持 `thumb`/`full` 与 ETag/`If-None-Match`，路由、OpenAPI、生成类型与接口清单同步更新。
- `packages/desktop-gpui/crates/wechat-hub-client`：新增 `list_moments`、`get_moment`、`moment_media_content` 与 Moments 模型，复用 `get_avatar` 读取缓存头像；结构化保留 `media_not_cached` 等错误。
- `packages/desktop-gpui/src/chat_view/moments_ui.rs`、`src/chat_view.rs`、`src/assets.rs`、`assets/moments-icon.svg`：左侧 rail 在 Support 与 Settings 之间新增六色光圈入口；页面采用深色背景、居中窄列、圆角方形头像、正文、1–9 图媒体网格、视频封面/时长、分享卡片、地点、真实点赞与评论/回复、相对时间、右侧圆角 `⋯` 与分隔线，支持刷新、分页、错误重试、空态和长文展开；仅展示已存储的真实 profile/hub 数据，不提供点赞、评论、发布、删除、置顶等写操作。
- `i18n/zh.json`：补充朋友圈导航、时间、媒体、互动、错误与空态中文文案，保持 `{}` 位置占位符一致。
- 数据一致性：账号切换会递增请求序号并清空列表/媒体/头像缓存，过期响应不会回写当前账号；媒体仅在缓存可读时显示，缺失时展示不可用占位，不触发下载或写回。

## 验证结果

- 桌面端：`cargo +1.100.1 fmt --all --check`、`cargo +1.100.1 check --workspace --all-targets --locked`、`cargo +1.100.1 clippy --workspace --all-targets --locked -- -D warnings` 通过；`cargo +1.100.1 test --workspace --locked` 通过（`wechat-hub-client` 168 项、`agent-wechat-desktop-gpui` 36 项，共 204 项）。
- 原生端：`cargo +1.93.1 fmt --all --check`、`cargo +1.93.1 clippy --workspace --all-targets --locked -- -D warnings` 通过；朋友圈定向测试通过（`wechat-profile sns` 9 项、`wechat-core moments` 5 项、`wechat-api moments` 2 项）。Windows 上全工作区测试另有 488 项通过、23 项失败，均与朋友圈无关（缺少 FFmpeg/WXGF 解码器、仅 Linux 验证的官方 profile/网络路由用例，以及既有 native-compat fixture 差异）。
- 接口清单：`pnpm interfaces --check cli storage websocket http ui scenes` 通过；OpenClaw 清单因本机缺少 `turbo` 未执行。
- Windows GPUI + 合成只读 hub 实拍：深浅色模式、1/2/3/4/7/9 图网格与 9 图以上 `+N`、视频封面/时长、分享卡片、地点、点赞/评论与回复、相对时间、长文“Show more/Show less”切换、只读 `⋯` 提示与滚动均正常；期间修复了多图网格高度塌陷（改用显式列网格）并补齐深色模式作者名与互动名的微信链接色。

## 本轮交付：恢复默认外发（移除 PoC 发送闸门）

- 移除 `GPUI_POC_SEND` 环境变量与 `SendGate`：聊天输入发送、Support 草稿发送、直聊自动回复、群 @ 自动回复和好友欢迎语不再检查 opt-in 闸门，直接向 hub 发起发送；权限拒绝（`send_denied`）、`needs_review` 不自动重试等既有语义保持不变。
- 同步移除 `send_disabled` 开闸日志分支、中文文案与对应测试；`scripts/simulator-parity.mjs` 不再设置 `GPUI_POC_SEND`。

## 本轮交付：朋友圈 rail 图标随主题着色

- `src/chat_view.rs`：左侧 rail 的 Moments 入口由 `img()` 彩色位图改为与其它入口一致的 `Icon`/SVG 蒙版着色（`rail_icon_button` 泛化为接受 `Icon`，删除仅朋友圈使用的 `rail_asset_button`）；未选中为 `rail_muted`、选中为 `rail_selected`，与其它图标一致。图形不变，朋友圈页头与空态仍保留彩色光圈。
- `README.md`、`src/assets.rs` 注释同步；新增 `.changeset/desktop-moments-rail-icon-tint.md`。

## 下一步

1. 进入 Phase 4：自启动、更新器、Windows/macOS 打包与签名（托盘/通知动作与单实例已在
   Phase 0 就位；macOS inline reply 受 GPUI Kit API 限制）。
2. 扩展模拟器 parity 场景到通讯录/请求/群聊/搜索，完成 Phase 5 的 parity 回归与切流。
