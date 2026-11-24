---
"@agent-wechat/cli": patch
"@agent-wechat/rust-crates": patch
---

Add `wx groups members list --search`, which passes the text to the members route it already accepted, and expose each member's `nickname` and custom WeChat ID `alias` in the member contract so typed clients and tools can read them. Rows saved before these fields existed still deserialize, with both fields null.
