---
'@agent-wechat/agent-wechat': patch
---

Recognise synced copies of the assistant's own group and direct messages by the daemon send identity saved before sending. These copies no longer count as a person speaking and no longer start the five-minute reply pause; an unknown, missing or unreadable identity still writes the pause.
