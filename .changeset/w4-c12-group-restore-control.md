---
'@agent-wechat/agent-wechat': patch
---

Give the manual PRD C7 pause its way out in the UI. `rules.C7.pause === 'manual'` holds a group's automatic replies indefinitely, so the group's own row in the C2 list is now the only place a person can resume it: a selected, still-usable row that `groupPauseState` reports as `human-pause` shows a 「恢复自动回复」 button under that row's controls, and clicking it clears that group's human anchor and rerenders the row. Nothing else shows the button. A numeric pause expires on its own, a keyword hold is released from the workbench, an unselected row never pauses anything, and a group the drawer has judged unusable never replies, so none of them get a resume control.

The button is deliberately not a rule edit. The pause is live state in the human-anchor store, not a value in the rule document, so clicking it writes no rule, leaves the draft clean — the footer still reports no unsaved change — and cannot save or rewrite the stored document. The anchor it drops is the same one the gate reads back, so no second copy of "who spoke last" is introduced, and only the paused row is released.

The C7 hint already described this control — "with 「直到手动恢复」, replies stay off until 「恢复自动回复」 is clicked in that row" — while the button did not exist; it is now accurate, and the missing English dictionary entries for the hint and the button are added.

This is phase 0a-i only: the UI and its English keys. The shared send ledger and the end-to-end R1 rework that the W4 group automatic reply feature still needs are not part of this change, and no send path, protobuf or daemon behaviour is touched here.
