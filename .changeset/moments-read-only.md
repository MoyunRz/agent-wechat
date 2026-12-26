---
"@agent-wechat/rust-crates": minor
"@agent-wechat/shared": minor
---

Add read-only Moments browsing from the account's stored official profile.
The new `/v1/accounts/{account}/moments` routes list the friend feed with
`author`/`before`/`limit` paging, return one stored post, and serve cached
profile media with thumbnail/full variants and ETag support. The GPUI desktop
adds a Moments entry between Support and Settings using the six-colour
aperture icon, with a theme-matched header, centred card feed, rounded-square
avatars, 1–9 media grids, video posters, share cards, locations, real likes and
comments, relative timestamps and pagination. Reads use the profile's `sns.db`
and cached media without writing to the official profile or downloading new
bytes; like, comment, publish, pin and delete actions are not included.
