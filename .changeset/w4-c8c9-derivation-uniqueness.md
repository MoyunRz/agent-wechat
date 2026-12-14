---
"@agent-wechat/agent-wechat": patch
---

Add a permanent test that pins the fail-closed C8/C9 group frequency derivation to
`wechat-ui/src/support-risk.ts`, so a second copy cannot appear elsewhere in the
source tree. No behavior changes.
