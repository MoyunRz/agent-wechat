# GPUI Kit 桌面端迁移方案

本文件记录 `gpui-kit` 分支的迁移方案与当前进度。目标是用 Rust GPUI Kit 替换
Tauri/React 桌面前端，并把可直接复用的 hub 通信与状态逻辑收敛到
`crates/wechat-hub-client`，在功能与行为达到 parity 前继续保留现有 Tauri 桌面端。

## 约束

- 迁移在 `gpui-kit` 分支独立进行，不改动主工作区的 MSRV 与发布流水线；PoC 本地锁定
  Rust 1.100.1（GPUI Kit 1.1.0 的 `gpui-macros` 需要较新工具链）。
- `wechat-hub-client` 不依赖 GPUI 或 Tauri，单元测试独立运行。
- 外发消息默认关闭，只有显式设置 `GPUI_POC_SEND=1` 才允许向 hub 发起发送。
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
| Phase 3 | 媒体/语音/视频、AI 与设置、通讯录、好友请求、群聊、全局搜索、引用与 @ 提醒、Support 工作区 | 进行中；本轮完成通讯录/请求/群聊/搜索/引用与 @ 提醒，Support 仍为占位 |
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

## 下一步

1. 补齐 Support 工作区，并相应地更新导航与说明文档。
2. 进入 Phase 4：托盘/通知、单实例、自启动、更新器、Windows/macOS 打包与签名。
3. 扩展模拟器 parity 场景到通讯录/请求/群聊/搜索，完成 Phase 5 的 parity 回归与切流。
