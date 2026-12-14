---
'@agent-wechat/agent-wechat': patch
---

Let the group human pause (PRD C7) be held indefinitely, the way the single-chat pause (A12) already can. `rules.C7.pause` widens from a minute count to `5 | 15 | 30 | 'manual'`: `manual` keeps a group on human-priority hold until a person resumes it, instead of expiring on a timer. The default row is unchanged at enabled with a 5-minute pause, and the document version stays 1 because this only widens what the reader accepts — an archive written before the change can only hold 5, 15 or 30, so there is nothing to migrate.

Unusable values always fall back to 5 minutes and are never read as `manual`: the literal is matched exactly, so `'manual '`, `'MANUAL'`, a boolean, `0`, `60`, `NaN`, `null` or a non-object row all normalize to the numeric default. The bias is deliberate, because a wrongly upgraded pause silences a group indefinitely while a wrongly downgraded one only answers too early. No rule decided here changes whether a group reply is sent, and the drawer's own control for this row is unchanged in this step: it still offers the three minute counts, so the `manual` value is reachable through stored documents and the write API until the UI adds the choice.
