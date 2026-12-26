//! Read-only Moments queries over the official `sns/sns.db` and its media
//! cache. Nothing here contacts WeChat or writes to the profile.
use crate::moments_types::*;
use crate::Core;
use anyhow::{anyhow, Result};
use std::sync::Arc;
use wechat_profile::{
    MomentMediaVariant as StoredMediaVariant, MomentPost, MomentTimeline, ProfileError,
};

/// Default number of posts in one page.
pub const DEFAULT_MOMENTS_LIMIT: usize = 20;
/// Largest number of posts one page returns.
pub const MAX_MOMENTS_LIMIT: usize = 100;
/// Largest media index the content route accepts.
pub const MAX_MOMENT_MEDIA_INDEX: usize = 63;

/// Which cached file of a post's media to read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MomentMediaVariant {
    /// The thumbnail.
    Thumb,
    /// The photo or video itself.
    Full,
}

impl From<MomentMediaVariant> for StoredMediaVariant {
    fn from(variant: MomentMediaVariant) -> Self {
        match variant {
            MomentMediaVariant::Thumb => StoredMediaVariant::Thumb,
            MomentMediaVariant::Full => StoredMediaVariant::Full,
        }
    }
}

/// Verified bytes of one cached photo or video.
#[derive(Clone, Debug)]
pub struct MomentMediaContent {
    pub bytes: Vec<u8>,
    pub content_type: String,
    pub sha256: String,
}

/// A checked Moments page request: the friend feed, or one author's album,
/// below an optional post ID, at most `limit` posts.
#[derive(Clone, Debug)]
pub struct MomentQuery {
    timeline: MomentTimeline,
    before: Option<u64>,
    limit: usize,
}

impl MomentQuery {
    /// Check a page request. `before` is a nonzero decimal 64-bit post ID and
    /// `limit` is 1 to 100 (20 when absent).
    pub fn new(author: Option<&str>, before: Option<&str>, limit: Option<usize>) -> Result<Self> {
        let timeline = match author {
            None => MomentTimeline::Feed,
            Some(author) => {
                if !(1..=256).contains(&author.len())
                    || author
                        .chars()
                        .any(|character| character.is_control() || character.is_whitespace())
                {
                    return Err(ProfileError::InvalidQuery.into());
                }
                MomentTimeline::Album(author.to_owned())
            }
        };
        let before = before.map(parse_moment_id).transpose()?;
        let limit = limit.unwrap_or(DEFAULT_MOMENTS_LIMIT);
        if !(1..=MAX_MOMENTS_LIMIT).contains(&limit) {
            return Err(ProfileError::InvalidQuery.into());
        }
        Ok(Self {
            timeline,
            before,
            limit,
        })
    }

    pub fn timeline(&self) -> &MomentTimeline {
        &self.timeline
    }

    pub fn before(&self) -> Option<u64> {
        self.before
    }

    pub fn limit(&self) -> usize {
        self.limit
    }
}

/// Parse a nonzero unsigned 64-bit post ID written in decimal.
pub fn parse_moment_id(value: &str) -> Result<u64> {
    let id = (value.len() <= 20 && !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit()))
        .then(|| value.parse::<u64>().ok())
        .flatten()
        .filter(|id| *id != 0);
    id.ok_or_else(|| ProfileError::InvalidQuery.into())
}

fn non_empty(value: &str) -> Option<String> {
    (!value.is_empty()).then(|| value.to_owned())
}

fn positive(value: u32) -> Option<u32> {
    (value > 0).then_some(value)
}

fn finite_coordinate(value: f32) -> Option<f64> {
    (value != 0.0 && value.is_finite()).then_some(f64::from(value))
}

/// An Official Account article address with only its public parameters, or
/// `None` for any other address.
fn public_article(value: &str) -> Option<String> {
    if value.len() > 8192 || value.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return None;
    }
    let mut url = url::Url::parse(value).ok()?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str() != Some("mp.weixin.qq.com")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
        || !(url.path() == "/s" || url.path().starts_with("/s/"))
    {
        return None;
    }
    const PUBLIC: &[&str] = &["__biz", "mid", "idx", "sn", "chksm", "scene", "srcid"];
    let query: Vec<(String, String)> = url
        .query_pairs()
        .filter(|(name, _)| PUBLIC.contains(&name.as_ref()))
        .map(|(name, value)| (name.into_owned(), value.into_owned()))
        .collect();
    url.set_query(None);
    if !query.is_empty() {
        url.query_pairs_mut().extend_pairs(query);
    }
    url.set_fragment(None);
    url.set_scheme("https").ok()?;
    Some(url.into())
}

fn web_address(value: &str) -> Option<String> {
    if value.is_empty()
        || value.len() > 8192
        || value.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return None;
    }
    let url = url::Url::parse(value).ok()?;
    (matches!(url.scheme(), "http" | "https") && url.host_str().is_some()).then(|| value.to_owned())
}

fn share(
    kind: MomentShareKind,
    title: String,
    source: Option<String>,
    url: Option<String>,
) -> MomentShare {
    MomentShare {
        kind,
        title,
        source,
        url,
        subtitle: None,
        album: None,
        audio_url: None,
        low_audio_url: None,
        cover_url: None,
        app_id: None,
        item_id: None,
    }
}

fn moment_share(post: &MomentPost) -> Option<MomentShare> {
    if let Some(feed) = &post.finder_feed {
        let title = if feed.desc.is_empty() {
            post.title.clone()
        } else {
            feed.desc.clone()
        };
        return Some(share(
            MomentShareKind::Channels,
            title,
            non_empty(&feed.nickname),
            None,
        ));
    }
    if let Some(url) = public_article(&post.content_url) {
        return Some(share(
            MomentShareKind::Article,
            post.title.clone(),
            non_empty(&post.source_nickname),
            Some(url),
        ));
    }
    (post.content_type == 3).then(|| {
        share(
            MomentShareKind::Link,
            post.title.clone(),
            non_empty(&post.source_nickname),
            web_address(&post.content_url),
        )
    })
}

fn moment_kind(content_type: u32, share: Option<&MomentShare>) -> MomentKind {
    if let Some(share) = share {
        return match share.kind {
            MomentShareKind::Link => MomentKind::Link,
            MomentShareKind::Article => MomentKind::Article,
            MomentShareKind::Channels => MomentKind::Channels,
            MomentShareKind::Music => MomentKind::Music,
            MomentShareKind::TingListen => MomentKind::TingListen,
            MomentShareKind::TingCategory => MomentKind::TingCategory,
            MomentShareKind::ChannelsLive => MomentKind::ChannelsLive,
            MomentShareKind::MiniProgram => MomentKind::MiniProgram,
            MomentShareKind::LiteApp => MomentKind::LiteApp,
            MomentShareKind::Note => MomentKind::Note,
        };
    }
    match content_type {
        1 => MomentKind::Images,
        2 => MomentKind::Text,
        15 => MomentKind::Video,
        28 | 36 => MomentKind::Channels,
        _ => MomentKind::Other,
    }
}

fn moment_location(location: &wechat_profile::MomentLocation) -> MomentLocation {
    let latitude = finite_coordinate(location.latitude);
    let longitude = finite_coordinate(location.longitude);
    MomentLocation {
        name: non_empty(&location.poi_name),
        address: non_empty(&location.poi_address),
        city: non_empty(&location.city),
        latitude,
        longitude,
        wechat_latitude: latitude,
        wechat_longitude: longitude,
    }
}

/// Build the API payload of a stored post. `own` is this account's WeChat ID.
pub(crate) fn moment_from_post(post: &MomentPost, own: Option<&str>) -> Moment {
    let extra = &post.extra;
    let share = moment_share(post);
    let kind = moment_kind(post.content_type, share.as_ref());
    let media = post
        .media
        .iter()
        .enumerate()
        .map(|(index, media)| MomentMediaItem {
            index: index as u32,
            kind: if media.is_video() {
                MomentMediaKind::Video
            } else {
                MomentMediaKind::Image
            },
            width: positive(media.width),
            height: positive(media.height),
            duration_seconds: (media.video_duration > 0.0 && media.video_duration.is_finite())
                .then_some(f64::from(media.video_duration)),
            full: true,
        })
        .collect();
    let likes = extra
        .likes
        .iter()
        .map(|like| MomentLike {
            user: like.username.clone(),
            name: non_empty(&like.nickname),
            at: i64::from(like.create_time),
        })
        .collect();
    let comments = extra
        .comments
        .iter()
        .filter(|comment| !comment.deleted)
        .map(|comment| {
            let comment_id = |id64: u64, id32: i32| {
                if id64 != 0 {
                    id64.to_string()
                } else {
                    id32.to_string()
                }
            };
            let replies = comment.ref_comment_64id != 0 || comment.ref_comment_id != 0;
            MomentComment {
                id: comment_id(comment.comment_64id, comment.comment_id),
                user: comment.username.clone(),
                name: non_empty(&comment.nickname),
                text: comment.content.clone(),
                reply_to: replies.then(|| MomentReplyTo {
                    id: comment_id(comment.ref_comment_64id, comment.ref_comment_id),
                    user: comment.ref_username.clone(),
                }),
                at: i64::from(comment.create_time),
                image_count: comment.image_count,
                stickers: Vec::new(),
            }
        })
        .collect();
    Moment {
        id: post.id.to_string(),
        author: post.username.clone(),
        author_name: non_empty(&extra.nickname),
        created_at: i64::from(post.create_time),
        text: post.content_desc.clone(),
        kind,
        media,
        share,
        location: post.location.as_ref().map(moment_location),
        likes,
        comments,
        liked_by_me: own.is_some_and(|own| extra.likes.iter().any(|like| like.username == own)),
        pinned: false,
        deleted: false,
    }
}

impl Core {
    fn moments_page_in_view(&self, account: &str, query: &MomentQuery) -> Result<MomentPage> {
        let reader = self.profile_reader_owned(account)?;
        let own = self.profile_username(account)?;
        let rows = reader.moments(&query.timeline, query.before, query.limit)?;
        let full = rows.len() == query.limit;
        let mut items = Vec::new();
        let mut last = None;
        let mut gap = false;
        for row in rows {
            if let Some(post) = &row.post {
                items.push(moment_from_post(post, own.as_deref()));
            }
            last = Some(row.tid);
            if row.break_flag != 0 {
                gap = true;
                break;
            }
        }
        let next = match last {
            Some(tid) if gap || full => Some(tid.to_string()),
            _ => None,
        };
        Ok(MomentPage {
            items,
            next,
            notice: None,
            scan_complete: None,
            saved_count: None,
            partial: None,
        })
    }

    /// Read one page of the friend feed or an author's album from the
    /// profile's stored Moments.
    pub async fn moments_page(
        self: &Arc<Self>,
        account: &str,
        query: MomentQuery,
    ) -> Result<MomentPage> {
        let target = account.to_owned();
        self.read(account, move |core| {
            core.moments_page_in_view(&target, &query)
        })
        .await
    }

    /// Read one stored post by its decimal ID.
    pub async fn moment(self: &Arc<Self>, account: &str, id: &str) -> Result<Moment> {
        let tid = parse_moment_id(id)?;
        let target = account.to_owned();
        self.read(account, move |core| {
            let reader = core.profile_reader_owned(&target)?;
            let own = core.profile_username(&target)?;
            let post = reader
                .moment(tid)?
                .ok_or_else(|| anyhow!("moment_not_found"))?;
            Ok(moment_from_post(&post, own.as_deref()))
        })
        .await
    }

    /// Read a cached photo, thumbnail or video of a stored post.
    pub async fn moment_media(
        self: &Arc<Self>,
        account: &str,
        id: &str,
        index: usize,
        variant: MomentMediaVariant,
    ) -> Result<MomentMediaContent> {
        let tid = parse_moment_id(id)?;
        if index > MAX_MOMENT_MEDIA_INDEX {
            return Err(ProfileError::InvalidQuery.into());
        }
        let target = account.to_owned();
        self.read(account, move |core| {
            let reader = core.profile_reader_owned(&target)?;
            let post = reader
                .moment(tid)?
                .ok_or_else(|| anyhow!("moment_not_found"))?;
            let cached = reader.moment_media(&post, index, variant.into())?;
            Ok(MomentMediaContent {
                bytes: cached.bytes,
                content_type: cached.media_type,
                sha256: cached.sha256,
            })
        })
        .await
    }
}

#[cfg(test)]
#[path = "moments_tests.rs"]
mod moments_tests;
