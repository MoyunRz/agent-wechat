---
'@agent-wechat/agent-wechat': patch
---

Permanent sentinel for contract C11 clause 11, now asserted in the shipped test suite: a group thread can never reach the workbench `marked` state through any production path. The eligibility predicate rejects the `group` and `system` kinds, exactly one non-test module holds a `marked: true` literal, and its single production caller sits behind that predicate — so widening the workbench to groups has to break this test on purpose instead of by accident.
