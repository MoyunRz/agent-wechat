---
'@agent-wechat/agent-wechat': patch
---

Keep the "@everyone" risk acknowledgement that the operator just gave. Confirming the account response scope recorded the acknowledgement, and the following save then compared the old and new ranges in both directions and deleted that same record, so @everyone ended up active with no evidence anyone agreed to it. A scope now retires its acknowledgement only when it stops carrying `mentions_self_or_all`, so switching back off @everyone still requires a fresh confirmation while a confirm-then-save round trip keeps its record. Unrelated writes — the master switch and per-thread overrides — never clear an acknowledgement, and restoring the defaults still wipes them all.
