---
'@agent-wechat/agent-wechat': patch
---

Pin the manual PRD C7 restore control to the group decision with one end-to-end regression test in `wechat-ui/src/components/SupportRulesDrawer.test.tsx`. A saved document with the master switch on, `C1` on, one selected `C2` row at `mentions_self` and `C7: { enabled: true, pause: 'manual' }` is seeded, a human group message records the anchor, and `decideGroupArrival` first returns `{ allow: false, reason: 'human_pause' }`. After the row's 「恢复自动回复」 button is clicked in the mounted drawer, the anchor is gone, the same input returns `{ allow: true, reason: 'eligible' }`, and the stored rule document is byte-identical to what was there before the click.

No production code changes: no new behaviour, no send path, no engine start and no network in the test.
