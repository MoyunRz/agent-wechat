---
'@agent-wechat/agent-wechat': patch
---

Let the test suite, not the wall clock, decide when deferred UI work lands in two
suites. `SupportRecordsPanel` waited 20 ms of real time for the records overlay's
one-frame initial focus, and `AiSettings` handed the event loop over with a real
`setTimeout(0)` before asserting on mocked reads. Both now drive that moment through
a fixture: the shared `src/test/animation-frames.ts` harness runs the held focus
frame on demand, and a fake timer clock turns the loop. `SupportRecordsPanel` also
asserts that the mount actually ran that frame (`frames.pending()` is zero), so a
deferred effect that never runs fails the test instead of racing it. Test-only:
shipped behaviour, timing and accessibility are unchanged.
