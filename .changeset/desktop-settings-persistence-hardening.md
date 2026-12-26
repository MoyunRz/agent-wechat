---
'@agent-wechat/desktop': patch
---

Keep the desktop appearance and language preferences from being lost. Theme,
bubble and language choices are written through a temporary file and renamed
into place, so an interrupted save cannot leave a truncated preferences file
that loads as defaults on the next launch. The translation unit test now checks
the catalogue without switching the process-wide language or rewriting the
language preference stored on the machine running the tests.
