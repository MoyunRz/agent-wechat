//! Read-only access to the official Moments database and media cache.
//!
//! Posts live in `db_storage/sns/sns.db`. Photos and thumbnails are cached as
//! V2 `.dat` files encrypted with the account's image key, while videos are
//! plain MP4 files. Nothing in this module writes to the profile.

use crate::{
    media::read_cache, schema::TableSchema, CachedBytes, DatabaseState, ProfileError,
    ProfileReader, Result,
};
use md5::{Digest, Md5};
use rusqlite::{types::Value, OptionalExtension};
use sha2::Sha256;
use std::borrow::Cow;

/// Largest post XML accepted from `SnsTimeLine.content`.
pub const MAX_MOMENT_CONTENT_BYTES: usize = 1024 * 1024;
/// Most rows returned by one [`ProfileReader::moments`] call.
pub const MAX_MOMENT_ROWS: usize = 200;
/// Largest cached photo or thumbnail.
pub const MAX_MOMENT_IMAGE_BYTES: usize = 64 * 1024 * 1024;
/// Largest cached video.
pub const MAX_MOMENT_VIDEO_BYTES: usize = 512 * 1024 * 1024;

const MAX_XML_NODES: usize = 100_000;
const MAX_MEDIA_PER_POST: usize = 512;
const MAX_INTERACTIONS: usize = 10_000;

/// Which stored list to read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MomentTimeline {
    /// The account's friend feed.
    Feed,
    /// One author's album.
    Album(String),
}

/// One listed post, newest first.
#[derive(Clone, Debug)]
pub struct MomentRow {
    pub tid: u64,
    /// Nonzero when an older post has not been stored yet.
    pub break_flag: i64,
    /// The parsed post, or `None` when its stored XML is unreadable.
    pub post: Option<MomentPost>,
}

/// One URL stored with a media item.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MomentMediaUrl {
    pub url: String,
    pub kind: i64,
    pub md5: String,
    pub key: u64,
    pub enc_idx: i32,
    pub token: String,
}

/// One stored photo or video.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MomentMedia {
    pub id: String,
    /// 2 for a photo, 6 for a video.
    pub kind: i32,
    pub title: String,
    pub description: String,
    pub thumbs: Vec<MomentMediaUrl>,
    pub url: Option<MomentMediaUrl>,
    pub width: u32,
    pub height: u32,
    pub total_size: i32,
    pub video_duration: f32,
    pub enc: i32,
    pub enc_key: u64,
}

impl MomentMedia {
    pub fn is_video(&self) -> bool {
        self.kind == 6
    }
}

/// Where a post was made.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MomentLocation {
    pub city: String,
    pub poi_name: String,
    pub poi_address: String,
    pub latitude: f32,
    pub longitude: f32,
    pub classify_id: String,
}

/// Author and description of an embedded Channels share.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MomentFinderFeed {
    pub nickname: String,
    pub desc: String,
}

/// One stored like, comment or tagged friend.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MomentInteraction {
    pub comment_id: i32,
    pub comment_64id: u64,
    pub username: String,
    pub nickname: String,
    pub content: String,
    pub source: i32,
    /// 1 like, 2 comment, 3 tagged friend.
    pub kind: i32,
    pub create_time: u32,
    pub is_local_added: u32,
    pub ref_comment_id: i32,
    pub ref_comment_64id: u64,
    pub ref_username: String,
    pub is_rich_text: bool,
    pub deleted: bool,
    pub comment_flag: i32,
    pub content_type: i32,
    pub image_count: u32,
    pub emoji_count: u32,
}

/// Stored local/remote details of a post (`<LocalExtraInfo>`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MomentLocalExtra {
    pub tid: u64,
    pub nickname: String,
    pub likes: Vec<MomentInteraction>,
    pub comments: Vec<MomentInteraction>,
    pub with_users: Vec<MomentInteraction>,
    pub shared_group_ids: Vec<String>,
    pub is_bidirectional_fan: bool,
    pub is_rich_text: bool,
    pub like_flag: bool,
    pub no_change: bool,
    pub ext_flag: u32,
}

/// A post parsed from `SnsTimeLine.content`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MomentPost {
    pub id: u64,
    pub username: String,
    pub create_time: u32,
    pub content_desc: String,
    /// 1 photos, 2 text, 3 link, 15 video, 28/36 Channels.
    pub content_type: u32,
    pub content_sub_style: u32,
    pub title: String,
    pub description: String,
    pub content_url: String,
    pub source_nickname: String,
    pub media: Vec<MomentMedia>,
    pub location: Option<MomentLocation>,
    pub finder_feed: Option<MomentFinderFeed>,
    pub extra: MomentLocalExtra,
}

/// Which cached file of a media item to read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MomentMediaVariant {
    Thumb,
    Full,
}

impl MomentMediaVariant {
    fn cache_kind(self, video: bool) -> u32 {
        match (self, video) {
            (Self::Thumb, _) => 1,
            (Self::Full, false) => 2,
            (Self::Full, true) => 3,
        }
    }
}

fn required_table<'a>(
    tables: &'a [TableSchema],
    name: &str,
    columns: &[&str],
) -> Result<&'a TableSchema> {
    let table = tables
        .iter()
        .find(|table| table.name == name)
        .ok_or_else(|| ProfileError::UnsupportedSchema("sns.db".into()))?;
    if !columns
        .iter()
        .all(|name| table.columns.iter().any(|column| column.name == *name))
    {
        return Err(ProfileError::UnsupportedSchema("sns.db".into()));
    }
    Ok(table)
}

fn check_sns_schema(tables: &[TableSchema]) -> Result<()> {
    required_table(tables, "SnsTimeLine", &["tid", "user_name", "content"])?;
    required_table(
        tables,
        "SnsMainTimeLineBreakFlag",
        &["tid", "tid_heigh_bit", "tid_low_bit", "break_flag"],
    )?;
    required_table(
        tables,
        "SnsUserTimeLineBreakFlagV2",
        &[
            "tid",
            "tid_heigh_bit",
            "tid_low_bit",
            "break_flag",
            "user_name",
        ],
    )?;
    Ok(())
}

fn tid_parts(tid: u64) -> (i64, i64, i64) {
    (tid as i64, (tid >> 32) as i64, (tid & 0xffff_ffff) as i64)
}

fn before_clause(high: usize, low: usize) -> String {
    format!("(b.tid_heigh_bit<?{high} OR (b.tid_heigh_bit=?{high} AND b.tid_low_bit<?{low}))")
}

impl ProfileReader {
    /// Find, open and validate the profile's `sns.db`, or `None` when absent.
    fn sns(&self) -> Result<Option<crate::snapshot::ReadConnection<'_>>> {
        let databases: Vec<_> = self
            .snapshot
            .inventory
            .iter()
            .filter(|db| db.relative_path.rsplit('/').next() == Some("sns.db"))
            .collect();
        let database = match databases.as_slice() {
            [] => return Ok(None),
            [one] => *one,
            _ => return Err(ProfileError::UnsupportedSchema("sns.db".into())),
        };
        if database.state != DatabaseState::Readable {
            return match database.state {
                DatabaseState::KeyUnavailable => {
                    Err(ProfileError::KeyUnavailable(database.relative_path.clone()))
                }
                DatabaseState::KeyMismatch => {
                    Err(ProfileError::KeyMismatch(database.relative_path.clone()))
                }
                _ => Err(ProfileError::UnsupportedSchema(
                    database.relative_path.clone(),
                )),
            };
        }
        let schema = self
            .schemas
            .iter()
            .find(|schema| schema.database == database.relative_path)
            .ok_or_else(|| ProfileError::UnsupportedSchema(database.relative_path.clone()))?;
        check_sns_schema(&schema.tables)?;
        Ok(Some(self.snapshot.open(&database.relative_path)?))
    }

    /// Whether this profile contains a readable Moments database.
    pub fn has_moments(&self) -> Result<bool> {
        Ok(self.sns()?.is_some())
    }

    /// Read up to `limit` rows of the feed or one author's album, newest
    /// first and strictly below `before` when given. An absent `sns.db`
    /// returns an empty list. A listed post without a stored row marks a gap
    /// and ends the page, as the official client does.
    pub fn moments(
        &self,
        timeline: &MomentTimeline,
        before: Option<u64>,
        limit: usize,
    ) -> Result<Vec<MomentRow>> {
        if !(1..=MAX_MOMENT_ROWS).contains(&limit) {
            return Err(ProfileError::InvalidQuery);
        }
        if let MomentTimeline::Album(user) = timeline {
            validate_identity(user)?;
        }
        let Some(db) = self.sns()? else {
            return Ok(Vec::new());
        };
        let (table, user) = match timeline {
            MomentTimeline::Feed => ("SnsMainTimeLineBreakFlag", None),
            MomentTimeline::Album(user) => ("SnsUserTimeLineBreakFlagV2", Some(user.as_str())),
        };
        let mut conditions = vec!["1".to_owned()];
        let mut values = Vec::new();
        if let Some(before) = before {
            let (_, high, low) = tid_parts(before);
            let high_index = values.len() + 1;
            values.extend([Value::Integer(high), Value::Integer(low)]);
            conditions.push(before_clause(high_index, high_index + 1));
        }
        if let Some(user) = user {
            values.push(Value::Text(user.to_owned()));
            conditions.push(format!("b.user_name=?{}", values.len()));
        }
        values.push(Value::Integer(limit as i64 + 1));
        let sql = format!(
            "SELECT b.tid,b.tid_heigh_bit,b.tid_low_bit,b.break_flag,t.content,t.tid IS NULL \
             FROM {table} b LEFT JOIN SnsTimeLine t ON t.tid=b.tid \
             WHERE {} ORDER BY b.tid_heigh_bit DESC,b.tid_low_bit DESC LIMIT ?{}",
            conditions.join(" AND "),
            values.len()
        );
        let mut query = db.prepare(&sql)?;
        let raw = query
            .query_map(rusqlite::params_from_iter(values), |row| {
                Ok((
                    row.get::<_, Option<i64>>(0)?,
                    row.get::<_, Option<i64>>(1)?,
                    row.get::<_, Option<i64>>(2)?,
                    row.get::<_, Option<i64>>(3)?,
                    row.get::<_, Option<String>>(4)?,
                    row.get::<_, bool>(5)?,
                ))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        let mut rows: Vec<MomentRow> = Vec::new();
        for (tid, high, low, flag, content, missing) in raw {
            let tid = match (high, low, tid) {
                (Some(high), Some(low), _) => ((high as u32 as u64) << 32) | (low as u32 as u64),
                (_, _, Some(tid)) => tid as u64,
                _ => continue,
            };
            if missing {
                match rows.last_mut() {
                    Some(above) => {
                        above.break_flag = 1;
                        break;
                    }
                    // Nothing above it in this read to mark.
                    None => continue,
                }
            }
            if rows.len() == limit {
                break;
            }
            rows.push(MomentRow {
                tid,
                break_flag: flag.unwrap_or(0),
                post: content.and_then(|content| MomentPost::parse(&content).ok()),
            });
        }
        Ok(rows)
    }

    /// Read one stored post by its ID, or `None` when it is absent or
    /// unreadable.
    pub fn moment(&self, tid: u64) -> Result<Option<MomentPost>> {
        let Some(db) = self.sns()? else {
            return Ok(None);
        };
        let content: Option<Option<String>> = db
            .query_row(
                "SELECT content FROM SnsTimeLine WHERE tid=?1",
                [tid_parts(tid).0],
                |row| row.get(0),
            )
            .optional()?;
        Ok(content.flatten().and_then(|c| MomentPost::parse(&c).ok()))
    }

    /// Read a cached photo, thumbnail or video of a stored post.
    pub fn moment_media(
        &self,
        post: &MomentPost,
        index: usize,
        variant: MomentMediaVariant,
    ) -> Result<CachedBytes> {
        let relative = moment_media_path(post, index, variant)?;
        let media = &post.media[index];
        let video = media.is_video() && variant == MomentMediaVariant::Full;
        let limit = if video {
            MAX_MOMENT_VIDEO_BYTES
        } else {
            MAX_MOMENT_IMAGE_BYTES + 31
        };
        let stored = read_cache(
            self.snapshot.location.root(),
            std::path::Path::new(&relative),
            limit,
        )?;
        let (bytes, media_type) = if video {
            (stored, "video/mp4".to_owned())
        } else {
            let (plain, _) = self.decode_dat(&stored)?;
            let inspection =
                wechat_media::inspect_image(&plain).map_err(|_| ProfileError::InvalidMetadata)?;
            (plain, inspection.content_type)
        };
        Ok(CachedBytes {
            media_type,
            sha256: hex::encode(Sha256::digest(&bytes)),
            bytes,
            source_database: "cache".into(),
            source_table: relative,
        })
    }
}

#[cfg(test)]
#[path = "sns_tests.rs"]
mod sns_tests;

fn validate_identity(value: &str) -> Result<()> {
    if value.is_empty()
        || value.len() > 256
        || value.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        Err(ProfileError::InvalidQuery)
    } else {
        Ok(())
    }
}

/// Relative cache path for one media item, using the official client's
/// `<post id>_<media id>_<kind>` MD5 and month directory.
pub fn moment_media_path(
    post: &MomentPost,
    index: usize,
    variant: MomentMediaVariant,
) -> Result<String> {
    let media = post.media.get(index).ok_or(ProfileError::NotCached)?;
    if media.id.is_empty() || media.id.len() > 128 || media.id.chars().any(char::is_control) {
        return Err(ProfileError::InvalidMetadata);
    }
    let video = media.is_video() && variant == MomentMediaVariant::Full;
    let kind = variant.cache_kind(video);
    let md5 = hex::encode(Md5::digest(
        format!("{}_{}_{}", post.id, media.id, kind).as_bytes(),
    ));
    use chrono::TimeZone;
    let time = chrono::Local
        .timestamp_opt(i64::from(post.create_time), 0)
        .single()
        .ok_or(ProfileError::InvalidMetadata)?;
    let month = time.format("%Y-%m").to_string();
    let (folder, extension) = if video {
        ("Video", ".mp4")
    } else {
        ("Img", "")
    };
    Ok(format!(
        "cache/{month}/Sns/{folder}/{}/{}{}",
        &md5[..2],
        &md5[2..],
        extension
    ))
}

fn xml_safe(content: &str) -> Result<Cow<'_, str>> {
    if content.len() > MAX_MOMENT_CONTENT_BYTES {
        return Err(ProfileError::ResourceLimit);
    }
    let upper = content.to_ascii_uppercase();
    if upper.contains("<!DOCTYPE") || upper.contains("<!ENTITY") {
        return Err(ProfileError::InvalidMetadata);
    }
    if !content.contains("&#") {
        return Ok(Cow::Borrowed(content));
    }
    let mut out = String::with_capacity(content.len());
    let mut rest = content;
    while let Some(start) = rest.find("&#") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let (radix, digits) = match after.strip_prefix(['x', 'X']) {
            Some(hex) => (16, hex),
            None => (10, after),
        };
        let end = digits.find(';');
        let parsed = end
            .filter(|end| *end > 0 && *end <= 8)
            .and_then(|end| u32::from_str_radix(&digits[..end], radix).ok())
            .zip(end);
        match parsed {
            Some((value, end)) if !is_xml_char(value) => {
                out.push('\u{FFFD}');
                rest = &digits[end + 1..];
            }
            _ => {
                out.push_str("&#");
                rest = after;
            }
        }
    }
    out.push_str(rest);
    Ok(Cow::Owned(out))
}

fn is_xml_char(value: u32) -> bool {
    matches!(
        value,
        0x9 | 0xA | 0xD | 0x20..=0xD7FF | 0xE000..=0xFFFD | 0x10000..=0x10FFFF
    )
}

fn parse_integer(value: &str, min: i128, max: i128) -> i128 {
    let value = value.trim_start_matches([' ', '\t', '\r', '\n']);
    let (negative, value) = match value.as_bytes().first() {
        Some(b'-') => (true, &value[1..]),
        Some(b'+') => (false, &value[1..]),
        _ => (false, value),
    };
    let (radix, digits) = match value.get(..2) {
        Some("0x" | "0X") => (16, &value[2..]),
        _ => (10, value),
    };
    let mut result: i128 = 0;
    let mut overflow = false;
    for ch in digits.chars() {
        let Some(digit) = ch.to_digit(radix) else {
            break;
        };
        result = result * i128::from(radix) + i128::from(digit);
        if result > u64::MAX as i128 {
            overflow = true;
            result = u64::MAX as i128;
        }
    }
    if negative {
        if overflow || result > -min {
            min
        } else {
            -result
        }
    } else if overflow || result > max {
        max
    } else {
        result
    }
}

fn as_u32(value: &str) -> u32 {
    parse_integer(value, 0, i128::from(u32::MAX)) as u32
}
fn as_i32(value: &str) -> i32 {
    parse_integer(value, i128::from(i32::MIN), i128::from(i32::MAX)) as i32
}
fn as_u64(value: &str) -> u64 {
    parse_integer(value, 0, i128::from(u64::MAX)) as u64
}
fn as_f32(value: &str) -> f32 {
    value.trim().parse::<f32>().unwrap_or(0.0)
}
fn as_bool(value: &str) -> bool {
    matches!(value.chars().next(), Some('1' | 't' | 'T' | 'y' | 'Y'))
}

fn child<'a, 'i>(node: roxmltree::Node<'a, 'i>, tag: &str) -> Option<roxmltree::Node<'a, 'i>> {
    node.children()
        .find(|child| child.is_element() && child.has_tag_name(tag))
}

fn children<'a, 'i, 'tag>(
    node: roxmltree::Node<'a, 'i>,
    tag: &'tag str,
) -> impl Iterator<Item = roxmltree::Node<'a, 'i>> + 'tag
where
    'a: 'tag,
    'i: 'tag,
{
    node.children()
        .filter(move |child| child.is_element() && child.has_tag_name(tag))
}

fn node_text<'a, 'i>(node: Option<roxmltree::Node<'a, 'i>>) -> &'a str {
    node.and_then(|node| {
        node.children()
            .filter(|child| child.is_text())
            .filter_map(|child| child.text())
            .find(|text| !text.chars().all(|c| matches!(c, ' ' | '\t' | '\r' | '\n')))
    })
    .unwrap_or("")
}

fn text<'a, 'i>(node: Option<roxmltree::Node<'a, 'i>>, tag: &str) -> &'a str {
    node_text(node.and_then(|node| child(node, tag)))
}

fn attr<'a, 'i>(node: Option<roxmltree::Node<'a, 'i>>, name: &str) -> &'a str {
    node.and_then(|node| node.attribute(name)).unwrap_or("")
}

fn media_url(node: Option<roxmltree::Node<'_, '_>>) -> MomentMediaUrl {
    MomentMediaUrl {
        url: node_text(node).to_owned(),
        kind: parse_integer(
            attr(node, "type"),
            i128::from(i64::MIN),
            i128::from(i64::MAX),
        ) as i64,
        md5: attr(node, "md5").to_owned(),
        key: as_u64(attr(node, "key")),
        enc_idx: as_i32(attr(node, "enc_idx")),
        token: attr(node, "token").to_owned(),
    }
}

fn parse_media(node: roxmltree::Node<'_, '_>) -> MomentMedia {
    let size = child(node, "size");
    let enc = child(node, "enc");
    let url = child(node, "url");
    MomentMedia {
        id: text(Some(node), "id").to_owned(),
        kind: as_i32(text(Some(node), "type")),
        title: text(Some(node), "title").to_owned(),
        description: text(Some(node), "description").to_owned(),
        thumbs: children(node, "thumb")
            .map(|thumb| media_url(Some(thumb)))
            .collect(),
        url: url.map(|url| media_url(Some(url))),
        width: as_u32(attr(size, "width")),
        height: as_u32(attr(size, "height")),
        total_size: as_i32(attr(size, "totalSize")),
        video_duration: as_f32(text(Some(node), "videoDuration")),
        enc: as_i32(node_text(enc)),
        enc_key: as_u64(attr(enc, "key")),
    }
}

fn parse_interaction(node: roxmltree::Node<'_, '_>) -> MomentInteraction {
    MomentInteraction {
        comment_id: as_i32(text(Some(node), "comment_id")),
        comment_64id: as_u64(text(Some(node), "comment_64id")),
        username: text(Some(node), "username").to_owned(),
        nickname: text(Some(node), "nickname").to_owned(),
        content: text(Some(node), "content").to_owned(),
        source: as_i32(text(Some(node), "source")),
        kind: as_i32(text(Some(node), "type")),
        create_time: as_u32(text(Some(node), "create_time")),
        is_local_added: as_u32(text(Some(node), "is_local_added")),
        ref_comment_id: as_i32(text(Some(node), "ref_comment_id")),
        ref_comment_64id: as_u64(text(Some(node), "ref_comment_64id")),
        ref_username: text(Some(node), "ref_username").to_owned(),
        is_rich_text: as_bool(text(Some(node), "is_rich_text")),
        deleted: as_bool(text(Some(node), "b_deleted")),
        comment_flag: as_i32(text(Some(node), "comment_flag")),
        content_type: as_i32(text(Some(node), "comment_content_type")),
        image_count: as_u32(text(Some(node), "comment_imageinfo_count")),
        emoji_count: as_u32(text(Some(node), "comment_emojiinfo_count")),
    }
}

fn interactions(extra: roxmltree::Node<'_, '_>, list: &str) -> Vec<MomentInteraction> {
    child(extra, list)
        .map(|list| {
            children(list, "user_comment")
                .take(MAX_INTERACTIONS)
                .map(parse_interaction)
                .collect()
        })
        .unwrap_or_default()
}

fn repeated_text(extra: roxmltree::Node<'_, '_>, list: &str, item: &str) -> Vec<String> {
    child(extra, list)
        .map(|list| {
            children(list, item)
                .take(MAX_INTERACTIONS)
                .map(|node| node_text(Some(node)).to_owned())
                .collect()
        })
        .unwrap_or_default()
}

fn parse_extra(node: Option<roxmltree::Node<'_, '_>>) -> MomentLocalExtra {
    let Some(node) = node else {
        return MomentLocalExtra::default();
    };
    MomentLocalExtra {
        tid: as_u64(text(Some(node), "tid")),
        nickname: text(Some(node), "nickname").to_owned(),
        likes: interactions(node, "like_user_list"),
        comments: interactions(node, "comment_user_list"),
        with_users: interactions(node, "with_user_list"),
        shared_group_ids: repeated_text(node, "shared_group_id_list", "group_id"),
        is_bidirectional_fan: as_bool(text(Some(node), "is_bidirectional_fan")),
        is_rich_text: as_bool(text(Some(node), "is_rich_text")),
        like_flag: as_bool(text(Some(node), "like_flag")),
        no_change: as_bool(text(Some(node), "no_change")),
        ext_flag: as_u32(text(Some(node), "ext_flag")),
    }
}

impl MomentPost {
    /// Parse a stored `<SnsDataItem>` (or a bare `<TimelineObject>`).
    pub fn parse(content: &str) -> Result<Self> {
        let safe = xml_safe(content)?;
        let document =
            roxmltree::Document::parse(&safe).map_err(|_| ProfileError::InvalidMetadata)?;
        if document.descendants().take(MAX_XML_NODES + 1).count() > MAX_XML_NODES {
            return Err(ProfileError::ResourceLimit);
        }
        let root = document.root_element();
        let (timeline, extra) = match root.tag_name().name() {
            "SnsDataItem" => {
                let timeline =
                    child(root, "TimelineObject").ok_or(ProfileError::InvalidMetadata)?;
                (timeline, child(root, "LocalExtraInfo"))
            }
            "TimelineObject" => (root, None),
            _ => return Err(ProfileError::InvalidMetadata),
        };
        let content_object = child(timeline, "ContentObject");
        let media = content_object
            .and_then(|node| child(node, "mediaList"))
            .map(|list| {
                children(list, "media")
                    .take(MAX_MEDIA_PER_POST)
                    .map(parse_media)
                    .collect()
            })
            .unwrap_or_default();
        let location_node = child(timeline, "location");
        let location = location_node
            .map(|node| MomentLocation {
                city: attr(Some(node), "city").to_owned(),
                poi_name: attr(Some(node), "poiName").to_owned(),
                poi_address: attr(Some(node), "poiAddress").to_owned(),
                latitude: as_f32(attr(Some(node), "latitude")),
                longitude: as_f32(attr(Some(node), "longitude")),
                classify_id: attr(Some(node), "poiClassifyId").to_owned(),
            })
            .filter(|location| !location.city.is_empty() || !location.poi_name.is_empty());
        let content_type_node = content_object
            .and_then(|node| child(node, "contentStyle").or_else(|| child(node, "type")));
        let content_type = as_u32(node_text(content_type_node));
        let finder = content_object.and_then(|node| child(node, "finderFeed"));
        let channels = matches!(content_type, 28 | 36);
        let timeline_source = text(Some(timeline), "sourceNickName");
        let source_nickname = if timeline_source.is_empty() {
            text(Some(timeline), "publicPhotoAccountNickName").to_owned()
        } else {
            timeline_source.to_owned()
        };
        Ok(Self {
            id: as_u64(text(Some(timeline), "id")),
            username: text(Some(timeline), "username").to_owned(),
            create_time: as_u32(text(Some(timeline), "createTime")),
            content_desc: text(Some(timeline), "contentDesc").to_owned(),
            content_type,
            content_sub_style: as_u32(text(content_object, "contentSubStyle")),
            title: text(content_object, "title").to_owned(),
            description: text(content_object, "description").to_owned(),
            content_url: text(content_object, "contentUrl").to_owned(),
            source_nickname,
            media,
            location,
            finder_feed: channels.then(|| MomentFinderFeed {
                nickname: text(finder, "nickname").to_owned(),
                desc: text(finder, "desc").to_owned(),
            }),
            extra: parse_extra(extra),
        })
    }
}
