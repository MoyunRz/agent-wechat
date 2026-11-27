---
'@agent-wechat/agent-wechat': patch
---

Give every support group its own mention scope in the automatic-rules drawer. Each row in the support group list now offers follow-the-account, mentions-me-only, or mentions-me-or-everyone, stored as that group's `range`, so the choice survives a save, a reload, and a document written before the field existed, and the row spells out which scope is really in effect once the account default and the override are resolved. Choosing the broader scope asks for the same risk confirmation the account-level setting uses, recorded under that group's own acknowledgement key, so narrowing the range again retires only that group's record. Nothing here decides whether a group reply is sent, and the group list itself is unchanged — no add or fetch action was added.
