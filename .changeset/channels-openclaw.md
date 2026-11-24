---
"@agent-wechat/cli": patch
"@agent-wechat/rust-crates": patch
"@agent-wechat/agent-wechat": patch
---

Received WeChat Channels cards in OpenClaw now show the post text and cover by default instead of WeChat's upgrade notice. `wechat_media` and `wechat_archive_media` retrieve the card's video on request, and `quality: "thumbnail"` returns the cover. When a sandboxed agent cannot open a downloaded file, the tools mark the path as unreachable instead of returning a path the agent cannot read. Image sends now wait up to two minutes for a delayed local receipt before reporting an uncertain outcome.
