---
'@agent-wechat/agent-wechat': minor
---

Accept inbound friend requests automatically once the account's risk
confirmations are in place. A new module scans the pending requests every 20
seconds and right after a rules change, but only when the master switch, both
friend-request switches and the two recorded acknowledgements are all on, and it
never touches a request that was already pending when the switches were opened —
only those that arrive afterwards.

Each candidate is filtered by the blocklist and pass keywords, checked against
the daemon's preflight, kept inside the hourly and daily acceptance ceilings and
spaced at least five seconds apart, then accepted by applicant username and
followed to a terminal result. Only a request that actually ends `accepted`
spends the acceptance budget and can trigger the configured welcome message; a
result the daemon cannot confirm is recorded and left to a person. Every
decision, including the ones that skipped or failed, leaves a local audit record
rather than acting silently.

Turning the feature off mid-way stops the scanning immediately and forgets the
baseline, so re-enabling it starts from the requests pending at that moment.
