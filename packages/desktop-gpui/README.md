# GPUI desktop PoC

A standalone experiment to validate GPUI Kit for replacing the Tauri/React
desktop frontend and to build the shared Rust core for later migration phases.
It is not part of the shipped desktop app, release workflow, or public
interfaces.

## Layout

- `src/`: GPUI Kit desktop shell (Phase 3 media, contacts, requests, groups,
  search and read-only Moments slices, tray, voice playback adapter and video
  frame adapter). The chat view is behind the default
  `chat-slice` feature; building with `--no-default-features` keeps only the
  window shell and skips the image/audio dependencies.
- `src/i18n.rs` and `i18n/zh.json`: Chinese/English interface strings. Source
  strings are English; `zh.json` maps them to Chinese (placeholders are
  positional `{}`). The chosen language is saved as
  `gpui-locale.json` under the app's local data directory, separate from the
  official profile, and can be switched in Settings → Language or from the
  Basic settings panel on the login screen.
- `src/theme.rs` and `src/ui_settings.rs`: the dark/light palette and accent
  tokens mapped onto GPUI Kit's `Theme`, plus the local appearance document
  (`gpui-ui-settings.json` under the app's local data directory). Theme mode
  (dark/light), interface colour (five accents), incoming/outgoing bubble
  colours (preset, `#rrggbb` or follow theme) and bubble font size (12–18 px in
  0.5 px steps) are saved there, applied on launch and affect only this
  device's desktop window, not the WeChat profile. The same document stores the
  dragged chat-list width (`threadListWidth`); drag the divider between the
  list and the conversation to resize it (200–420 px, further limited so the
  chat pane keeps at least 360 px), or double-click the divider to restore the
  responsive default.
- `assets/`: brand logo (`agent-wechat-logo.png`/`.svg`), the six-colour
  Moments aperture icon (`moments-icon.svg`), window/tray icon
  (`app-icon*.png`, `app-icon-*.rgba`, `app.ico`) and `windows.rc` for the
  embedded Windows executable icon (`build.rs`). `src/assets.rs` serves these
  files through GPUI's asset source alongside the Lucide icon catalog.
- `crates/wechat-hub-client/`: UI-independent core shared with future frontends:
  hub `/v1` HTTP/SSE client, desktop config and keyring access, chat/login
  models, chat state, background task helpers (snapshot fetch, QR login
  polling with generation refresh, cursor-tracking event reconnection) and
  media selection, validation and transfer helpers. It has no GPUI or Tauri
  dependency, so its tests run on their own.
- `scripts/simulator-parity.mjs`: Linux parity check that runs the GPUI window
  and the React UI against one isolated simulator hub.

## Why it has its own toolchain pin

GPUI Kit 1.1.0's default GPUI backend requires a newer Rust than the main
workspace's 1.93.1 pin (`gpui-macros` uses `str::trim_prefix`). This crate pins
Rust 1.100.1 locally so the PoC does not change the published native crates' MSRV
or the existing CI pins.

## Run

```sh
cargo check --manifest-path packages/desktop-gpui/Cargo.toml
cargo +1.100.1 check -p agent-wechat-desktop-gpui --no-default-features --manifest-path packages/desktop-gpui/Cargo.toml
cargo fmt --all --check --manifest-path packages/desktop-gpui/Cargo.toml
cargo clippy --all-targets --locked --manifest-path packages/desktop-gpui/Cargo.toml -- -D warnings
cargo build --manifest-path packages/desktop-gpui/Cargo.toml
cargo +1.100.1 test --workspace --locked --manifest-path packages/desktop-gpui/Cargo.toml
```

On Linux, building needs the development headers for GTK 3, AppIndicator,
fontconfig/freetype, X11, Wayland, xkbcommon, ALSA and Vulkan. Running needs a
desktop session with Wayland or X11. The tray icon is enabled by default; set
`GPUI_POC_NO_TRAY=1` on a bare virtual display with no status notifier host.

## Windows test build

```powershell
cargo +1.100.1 build --release --locked
powershell -ExecutionPolicy Bypass -File packaging/windows-package.ps1
```

On Windows the tray, keyring (`windows-native`), native file dialogs and WASAPI
audio output are used. Install FFmpeg on `PATH` for the video spike. Start a
local hub with a `desktop.json` pointing to it, or let the PoC read the shipped
desktop app's config and keyring. This produces a portable zip for manual
testing; installer signing, notarization and auto-updates from the shipped Tauri
release pipeline are not implemented in this experiment.

Notification action buttons (`Show` / `Dismiss`), tray Show/Quit menu and a
single-instance lock are wired up. GPUI Kit's `SystemNotification` API does not
expose macOS inline text reply, so that Tauri/macOS feature remains a gap.
Closing the main window quits the app; the tray menu offers Show and Quit.

The shell uses a native WeChat-style layout: a 38px custom title bar with the
standard window controls, a 60px multi-account strip with account avatars,
add and manage buttons, a 60px icon navigation rail, the
resizable conversation sidebar with search and a new-chat shortcut, and the
conversation canvas. The account strip stays visible in every state, including
while signed out or before a hub connection is configured. Selecting another
account switches to it; right-clicking the current account opens the
account menu, which includes manage, add, refresh and logout actions. The title
bar and account strip share one charcoal color, while the icon rail uses a
slightly distinct charcoal tone, followed by a neutral conversation list, flat
WeChat-green selected row, darker message canvas and WeChat-green navigation
highlight; light
mode uses the same layout with neutral light greys. Theme tokens are mapped onto GPUI Kit's component theme in
`src/theme.rs`, and the session icons use the full bundled Lucide catalog
(`gpui_kit::assets::AllAssets`). The brand asset source adds the Agent WeChat
logo and app icon. The logo appears on the login screen and empty sidebar; the
app icon is used for the window, the Windows executable and the system tray.
The tray menu
("Show Agent WeChat" / "Quit") and tooltip follow the interface language.

The window reads the shipped desktop app's settings (`desktop.json`) and access
key from the system keyring, loads accounts/threads/messages from the hub's
`/v1` API, and keeps the event stream connected. Signed-out accounts show a
full-screen QR login screen (brand panel plus sign-in card) with the current
login stage, QR generation and cancellation;
the client polls until the attempt reaches a terminal state, refreshes the QR
image when its generation changes, and reloads accounts and chat after a
successful sign-in. The event stream reconnects with the last handled cursor
and falls back to a fresh stream plus a full refresh when the hub reports that
the cursor expired. The Composer uses `InputState`, so CJK IME composition and
color emoji can be checked in a desktop session.

Thread rows use the native WeChat directory layout: full-width flat rows with a
40px rounded-square avatar, a red unread dot on the avatar, an unread-count
prefix such as `[3 unread]`, muted/pinned/group markers and the latest preview.
Timestamps show the clock time today, `Yesterday HH:MM` for the previous day
and the date for older rows; the selected row uses WeChat green in dark mode.
Message rows show direction alignment, sender, timestamp, quote and recall
state.

Inbound media uses the hub's verified-media workflow:

- Images and stickers load through lookup and, when the selected copy is not
  cached, one bounded download transfer request; bytes are checked as a
  supported image before rendering.
- Video messages load their poster image with a thumbnail-quality transfer
  request. **Play video** downloads the normal-quality copy, validates the
  container, decodes bounded frames with FFmpeg and animates them inline;
  **Stop video** cancels the animation. The `GPUI_POC_VIDEO=<path>` harness
  still decodes and animates a local file at startup.
- File messages show filename and size from lookup metadata without
  downloading the file. **Save file…** asks for a destination path, then starts
  the transfer and writes the verified bytes.
- Voice messages fetch only verified `audio/wav` bytes and play with local
  Play/Stop buttons.

The client selects only `available` assets served from hub `/v1/...` content
paths, validates image/video/WAV bytes, never treats HTTP 403/404 as expiry and
shows structured failure states with Retry only when the failure is retryable.
`needs_review` and terminal transfer failures are not resent automatically.

Outbound attachments use **Attach…** to select files through the native path
dialog. Selected files are staged with their name, detected kind (image, video,
voice or file) and size; empty files and files over the per-kind ceiling
(25 MiB minus 17 bytes for image/voice, 512 MiB for video/file) are skipped
before any network request. **Send** uploads each staged file as multipart
form data and creates one idempotent hub send job per file, then polls the job
until `accepted`. A transport or poll timeout after the send request, or a
`needs_review` job, is reported as needing review without automatically
uploading or sending again.

The left navigation rail switches between Chats, Contacts, Requests, AI,
Support, Moments and Settings workspaces. The Moments entry sits between
Support and Settings and uses the aperture icon, tinted like the other rail
icons. Phase 3 implements all seven, including the AI support workbench; see
`MIGRATION-PLAN.md` for the phased migration plan and current status.

The **Moments** workspace is a read-only feed backed by the selected account's
stored official profile (`sns.db` and the profile's cached Moments media) via
the hub's `/v1/accounts/{account}/moments` routes. It renders rounded-square
avatars, author names, post text, 1–9 media grids, video posters and durations,
share cards, locations, likes, comment threads, relative timestamps and the
read-only action indicator. Avatars come from cached contact avatars; photos
load the cached thumbnail and fall back to the cached full copy when needed,
while videos show their cached poster. Media is read from the hub's verified
content routes without downloading new bytes or writing to the official
profile. The page supports paging, account-isolated state, refresh,
loading/empty/error/retry states and read-only copy expansion. It does not
provide like, comment, publish, pin, delete or other interactions.

Contacts uses the same full-width avatar-and-name rows as the conversation list,
grouped into personal, official, service, WeCom and system directories. Clicking
a contact opens its conversation; user details, remark and relationship-privacy
editing, and contact removal live in a side panel opened by clicking the
person's avatar in the conversation header or beside their messages. Group
avatars open group details. Contacts also covers WeChat-ID discovery and
friend-request preflight. Requests provides an
incoming/outgoing friend-request inbox with server search, paging, history,
accept and delete. Chats adds group detail and member directory, a mention
picker, quoted replies, per-conversation search and global search across
contacts, threads and messages, plus local unread clearing tied to the hub's
read-state version.

Settings covers account status and actions, appearance and bubble style, media
cache controls, the per-account AI assistant configuration and the interface
language:

- **Account & connection** reads the selected account's detail (connection,
  authentication, offline mode, contact sync readiness, native runtime, storage
  mode), refreshes its status, toggles offline mode (which stops WeChat server
  requests and reads the local cache only) and logs out.
- **Appearance** switches dark/light mode and the five interface colours
  (Default blue, WeChat green, Violet, Warm orange, Rose). The accent repaints
  GPUI Kit components, links, focus rings, selected rows and the default
  outgoing bubble.
- **Bubble style** sets the incoming and outgoing bubble colours from presets,
  a custom `#rrggbb` value or **Auto** (incoming follows the theme, outgoing
  follows the accent), and adjusts the bubble font size from 12 to 18 px in
  0.5 px steps. Bubble text and metadata choose readable light/dark colours
  from the active fill.
- **Media & cache** reads and updates the per-kind proactive cache switches
  (images, stickers, files, video, voice) with optimistic updates and rollback
  on failure, and clears derived media cache entries older than 24 hours, 3, 7,
  14 or 30 days or all entries after an inline confirmation. Clearing only
  removes derived cache files; chat history and media metadata stay.
- **AI settings** reads and saves the per-account OpenAI-compatible base URL,
  API key (write-only; the stored key is never shown), model list, current
  model and reasoning effort. **Pull from service** saves the current form once
  and fetches the provider's model list; the pulled list is written only when
  **Save AI settings** is pressed.
- **Language** switches the interface between Chinese and English. The choice
  is saved locally, all windows and input placeholders are refreshed, default
  AI session titles follow the language, and the tray menu/tooltip update
  immediately. The login screen's corner has a small Basic settings panel for
  both theme mode and language.

The **AI** workspace streams chat completions from the configured account
service. It keeps per-account sessions in the local app data directory
(`gpui-ai-chats-<account>.json`), supports archiving, restoring, clearing and
deleting sessions, and a **Stop** control that preserves the partial reply. The
model is chosen from a picker inside the message composer that lists the models
saved in Settings → AI settings; the reasoning effort, service address, API
key and model list are edited only in Settings → AI settings. Streaming uses the hub
`/v1/accounts/{account}/ai/chat/completions` route over SSE and falls back to a
plain JSON response when the service does not stream. API keys are never
included in trace lines.

The **Support** workspace is the AI support workbench: a queue of marked direct
chats, a read-only transcript, an AI draft panel, a prompt drawer, an automatic
rules drawer and an automatic-records panel. Support state is stored per
account as JSON under `gpui-support/<account>/` in the local app data directory
(`state.json`, `rules.json`, `records.json`, `leads.json`, `human-at.json`,
`sent-ledger.json`, `group-auto.json`), mirroring the browser frontend's
localStorage documents. A direct chat joins/leaves the queue from the chat
header's **Mark as support** / **Remove mark** bar; groups, system chats and the
account itself are not eligible.

The queue shows the marked chats grouped by status (waiting for an agent, AI,
with an agent) with pending/agent filters and 20-row paging. The transcript
shows the latest 50 messages oldest to newest and opens at the newest message;
background automation updates the queue, drafts and records live. The draft
panel edits the reply, shows the draft state, can generate/regenerate/stop a
draft and send it. A draft is generated from the latest 20 messages / 8000
characters with a 20 s first-token and 120 s overall timeout; an uncertain send
outcome stays as `needs_review` and is never resent automatically. Manual sends
are refused after a permission refusal.

The **Automatic rules** drawer covers the PRD rule matrix with risk
confirmations: direct auto-reply (A1–A12, including welcome template,
hand-to-agent keywords, failover, work/quiet hours, frequency ceilings and
human pause), friend-request auto-accept (B1–B8), group @ auto-reply (C1–C9,
group list with per-group mode/prompt/range) and lead analysis (D8–D10 with a
per-chat D1–D7 lead card). Rule edits wait for **Save rules**; the master switch
and risk acknowledgements persist immediately. The **Records** panel shows the
newest 200 automatic-action audit records (time, type, object, action, result,
reason) and clears them after confirmation.

The automation runs in a per-account background worker started with the signed-in
account's event stream. Every SSE frame wakes due deadlines; direct, group and
friend-request automation follow the same gates, ledgers and audit records as the
React frontend, with the same idempotency keys and `needs_review` handling. The
workbench and automation share one AI-config gate: saving AI settings refreshes
the same cache the worker uses, and a missing or unreadable config keeps
automation closed. The workbench and automation share the hub client's `/v1`
routes; no support-specific hub routes exist. `GPUI_POC_TRACE=1` prints
`support.*` trace events (mark,
draft, rules, records, send, automation); like the other trace families it
includes message bodies and must only be used against synthetic data.


For a synthetic local hub test, set `AGENT_WECHAT_DESKTOP_CONFIG` to a temporary
`desktop.json` and `GPUI_POC_HUB_TOKEN` to a 32+ character test token; the env
token is only consulted when `AGENT_WECHAT_DESKTOP_CONFIG` is set. With the
normal config path, the keyring is the only credential source. Setting
`GPUI_POC_QR=1` together with the config override starts a QR login attempt on
launch to exercise QR image rendering in a headless check. `GPUI_POC_VIEW`
(`contacts`, `requests`, `ai`, `support`, `moments` or `settings`) opens that
view after the account loads, for per-view screenshots. `GPUI_POC_VOICE=1`
plays the first voice message if a synthetic hub provides a verified WAV copy,
and `GPUI_POC_VIDEO=<path>` decodes and animates a local video through FFmpeg
and GPUI `RenderImage` (bounded to 320x180 at 5 fps, 60 frames).

`GPUI_POC_TRACE=1` prints JSON lines prefixed with `[gpui-trace]` to stderr for
hub events, snapshots, sends and media requests/results (`media.request`,
`media.ready`, `media.lookup`, `media.error`, `media.file.*`, `voice.*`,
`video.*`, `media.attach.staged`, `media.send.*`), settings and cache actions
(`account.detail*`, `account.refresh*`, `account.offline*`, `account.logout*`,
`settings.load*`, `settings.save*`, `cache.purge*`), contacts and friend
requests (`contacts.directory*`, `contacts.sync.*`, `contact.*`,
`contact.group`, `requests.list*`, `request.action.*`), groups, conversation
panels and search (`group.detail`, `group.members.search`, `groups.list`,
`thread.draft`, `thread.read*`, `thread.panel`, `thread.search*`,
`message.reply`, `message.highlight`, `search.global*`, `send.restriction`)
and AI actions (`ai.config.load*`, `ai.config.save*`, `ai.config.select*`,
`ai.models.refresh*`, `ai.chat.*`, `ai.session.*`) and Moments listing
(`moments.list`, `moments.list.error`). The trace includes message bodies, AI
prompts and AI replies, and must only be enabled against synthetic data, never
a live account.

## Parallel parity check (Linux)

`scripts/simulator-parity.mjs` starts `wx-dev dev` in a temporary private data
directory, signs in a synthetic `parity` account through the GPUI QR flow,
loads the same account in the React Vite dev server, and checks that an
inbound simulator message, a React send and a GPUI keyboard send reach both
clients. It also injects simulated inbound image, file, video and voice
messages and checks their media state in both UIs (image displayed, file
metadata, video poster or video element, voice bubble and GPUI `voice.loaded`
with `audio/wav`). It starts a dedicated Xvfb display and uses xdotool for the
GPUI window. It never contacts a real WeChat connection.

Prerequisites: a built simulator (`cargo +1.93.1 build --locked --manifest-path
packages/native-client-rust/Cargo.toml -p wechat-simulator --bin wx-dev`), a
built GPUI debug binary, `wechat-ui/node_modules` (`npm ci`), Xvfb, xdotool and
a Playwright Chromium browser. Then run:

```sh
node packages/desktop-gpui/scripts/simulator-parity.mjs
```

The hub limits human sends per conversation, so the script waits until about
31 seconds have passed since the React send before sending from GPUI to the
same thread. Set
`PARITY_KEEP=1` to keep the temporary data directory and logs, or
`PARITY_ARTIFACTS_DIR=<dir>` to save a React screenshot, an `xwd` capture of
the GPUI display and the JSONL trace. `WX_DEV_BIN` and `GPUI_PARITY_BIN`
override the default binary paths.

On a normal hub, voice messages show Play/Stop buttons and fetch only
hub-verified `audio/wav` bytes; the hub already decodes SILK, so the client
does not bundle its own codec or audio cache.

Remaining checks: real desktop audio device and CJK IME / color emoji
rendering, tray and notification activation on Windows/macOS/Linux, and
signed installer/auto-updater parity with the shipped desktop release.
Interface language switching, the brand logo placements and the embedded
window/tray/exe icon are verified on Windows against a synthetic hub; macOS and
Linux window/tray icons are not yet checked on those desktops.
