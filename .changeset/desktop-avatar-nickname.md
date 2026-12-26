---
'@agent-wechat/desktop': patch
---

Show saved profile pictures in the conversation list and contacts directory,
use the signed-in WeChat account's profile picture and nickname throughout the
desktop account surfaces, draw every avatar as a rounded square, and remove
the outer frame from the selected account strip item while keeping its left
selection indicator. The contact profile panel uses centered cards for the profile
details, remark and relationship privacy, with descriptive switches for
Moments visibility and a compact danger zone for contact removal. The account
strip no longer shows the brand logo and divider, so the account list starts
at the top of the sidebar. The account strip and icon navigation rail are both
narrowed to 60px, leaving more room for the conversation area. Decoded photos
and avatars now use GPUI's BGRA pixel order and honour EXIF orientation, so
contact avatars, Moments pictures and chat images show their real colours.
