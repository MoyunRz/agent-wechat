---
'@agent-wechat/agent-wechat': patch
---

Make B1 a composite action in the support rules drawer. Turning on 「自动通过好友申请」 now calls `openFriendAcceptGate` first and only sets `B1` (with `B2`) when the daemon reports that the friend-request gate opened. A failed gate leaves the switch off, writes nothing, and shows the 「未能开启好友验证通道，自动通过保持关闭。」 line in the row. Turning B1 off only clears the local draft and never closes the gate. The B1 hint now states that enabling needs the risk confirmation, the current source scope, and the gate.

`wechat-ui/src/components/SupportRulesDrawer.test.tsx` adds four cases: a successful open calls the gate once with `(accountId, true)` and turns B1/B2 on; a rejected gate keeps B1 off, shows the failure line, and leaves the stored document byte-identical; turning B1 off makes no gate call; and a `setItem` call-order assertion proves the gate opens before the rules document is written on save. The default gate stub in `beforeEach` keeps the existing B1 cases on the success path.
