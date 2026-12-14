---
'@agent-wechat/agent-wechat': patch
---

Collapse the group module's private C8/C9 ceiling derivation into one authoritative, fail-closed function. The group gate used to build its own `SupportFrequencyLimits` from `rules.C8`/`rules.C9` in `support-group-auto.ts`, a second copy of the same conversion the direct pipeline already exported as `groupFrequencyLimits`; two copies of a ceiling rule drift apart silently, and only the group copy clamped a damaged value.

The one derivation now lives in `support-risk.ts` as `groupFrequencyLimits` and is fail-closed: a missing, negative or non-finite ceiling tightens to 0 — "nothing left" — and never to unlimited, so a damaged rules document can only make the group path stricter, never more permissive. `support-auto.ts` keeps its exported `groupFrequencyLimits` but delegates to that shared function, so the direct pipeline and the group gate read the exact same ceilings from the exact same code, and the direct A10/A11 thread and customer layers stay structurally null on the group path.

The group module imports the shared function straight from `support-risk.ts` rather than from `support-auto.ts`: the group gate is guarded by a standing isolation rule that it never references the direct auto-reply pipeline, so reaching the shared ceiling code through a neutral low-level module keeps that guard intact while removing the duplicate. `decideGroupArrival` is otherwise unchanged — same order, same group-only layers, same empty direct feeds.
