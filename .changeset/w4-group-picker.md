---
'@agent-wechat/agent-wechat': patch
---

Add the read-only support-group picker to the automatic-rules drawer. Fetching only starts from the explicit add/pull entry, uses the cursor-paged and searchable group list, and reads permission fields through a second per-group detail request because the list response does not carry them. Loading, failure, empty and stale-group states keep the operator's last successful list and never retry automatically; rows that no longer exist stay visible but cannot trigger replies until removed with a confirmation. The @everyone option follows the group's reported permission, and neither this panel nor its tests call the group-creation, member or send routes.
