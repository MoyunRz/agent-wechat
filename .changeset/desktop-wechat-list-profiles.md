---
'@agent-wechat/desktop': patch
---

Use the native WeChat directory layout for both the chat and contact lists:
full-width rows with 40px avatars, unread dots on avatars, muted icons, and a
green selected conversation in dark mode. Unread counts are prefixed into the
preview text, and timestamps show the clock time today, `Yesterday HH:MM`, or
the date for older messages. Contact rows open the conversation directly
instead of a profile pane. Contact details, remarks, relationship privacy and
removal now open in a side panel when clicking a person's avatar in the
conversation header or beside their messages; group avatars open group
details, and group-member profiles open the same side panel. The contact
directory also keeps group listing as a top-level row, matches the chat list's
saved width, and collapses its WeChat-ID lookup button to an icon on narrow
lists.
