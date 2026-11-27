---
'@agent-wechat/agent-wechat': patch
---

Stop the automatic-rules drawer from pulling focus back to its own panel while it is already on a control inside it. Changing what the drawer shows — starting from the empty state, or retrying a failed read — no longer moves the caret or the keyboard focus, so tabbing and typing continue where the operator left them. The drawer still takes focus the first time it opens, and Escape and Tab wrapping are unchanged.
