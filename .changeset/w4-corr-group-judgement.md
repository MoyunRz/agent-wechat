---
'@agent-wechat/agent-wechat': patch
---

Land the W4 stage-1 group module on its own base: `support-group-auto.ts` decides a group arrival from the rules document only (master switch, `C1`, the group's `C2` row, its `range`, the `mention-all` ack keys, the `C7` human pause, `C6` dedup and the `C8`/`C9` ceilings) and keeps a ledger of its own, so a group never borrows the direct pipeline's state. The gate is a pure function over an authoritative stored message and an injected clock, and it fails closed: no evidence, unknown mention state or an unreadable send timestamp means no answer. Nothing sends yet — an accepted arrival is only observed, and the module imports no `support-auto.ts` code.
