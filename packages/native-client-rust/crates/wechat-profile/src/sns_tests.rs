//! Synthetic profile tests for the read-only Moments reader.

use super::*;
use crate::{encode_dat_v2, ImageDatKey, KeyFile, ProfileLocation, ReadOptions};
use image::{ImageBuffer, Rgba};
use rusqlite::{params, Connection};
use std::{
    fs,
    io::Cursor,
    path::{Path, PathBuf},
};

const KEY_AES: [u8; 16] = [7; 16];
const KEY_XOR: u8 = 0x5a;

fn image_key() -> ImageDatKey {
    ImageDatKey::new(KEY_AES, KEY_XOR)
}

fn create_sns_database(root: &Path) {
    let directory = root.join("db_storage/sns");
    fs::create_dir_all(&directory).unwrap();
    let db = Connection::open(directory.join("sns.db")).unwrap();
    db.execute_batch(
        "CREATE TABLE SnsTimeLine(tid INTEGER PRIMARY KEY, user_name TEXT, content TEXT);
         CREATE TABLE SnsMainTimeLineBreakFlag(
             tid INTEGER, tid_heigh_bit INTEGER, tid_low_bit INTEGER, break_flag INTEGER);
         CREATE TABLE SnsUserTimeLineBreakFlagV2(
             tid INTEGER, tid_heigh_bit INTEGER, tid_low_bit INTEGER,
             break_flag INTEGER, user_name TEXT);",
    )
    .unwrap();
}

fn open_reader(root: &Path) -> ProfileReader {
    let mut keys = KeyFile::empty("account");
    keys.image_dat = Some(image_key());
    ProfileReader::open(
        ProfileLocation::new(root).unwrap(),
        keys,
        ReadOptions {
            allow_plaintext: true,
            stopped_or_consistent_snapshot: true,
            ..Default::default()
        },
    )
    .unwrap()
}

fn split_tid(tid: u64) -> (i64, i64, i64) {
    (tid as i64, (tid >> 32) as i64, (tid & 0xffff_ffff) as i64)
}

fn insert_post(root: &Path, tid: u64, user: &str, content: &str) {
    let db = Connection::open(root.join("db_storage/sns/sns.db")).unwrap();
    db.execute(
        "INSERT INTO SnsTimeLine(tid,user_name,content) VALUES(?1,?2,?3)",
        params![tid as i64, user, content],
    )
    .unwrap();
}

fn insert_feed_row(root: &Path, tid: u64, break_flag: i64) {
    let db = Connection::open(root.join("db_storage/sns/sns.db")).unwrap();
    let (tid_value, high, low) = split_tid(tid);
    db.execute(
        "INSERT INTO SnsMainTimeLineBreakFlag(tid,tid_heigh_bit,tid_low_bit,break_flag) \
         VALUES(?1,?2,?3,?4)",
        params![tid_value, high, low, break_flag],
    )
    .unwrap();
}

fn insert_album_row(root: &Path, tid: u64, user: &str, break_flag: i64) {
    let db = Connection::open(root.join("db_storage/sns/sns.db")).unwrap();
    let (tid_value, high, low) = split_tid(tid);
    db.execute(
        "INSERT INTO SnsUserTimeLineBreakFlagV2(\
         tid,tid_heigh_bit,tid_low_bit,break_flag,user_name) VALUES(?1,?2,?3,?4,?5)",
        params![tid_value, high, low, break_flag, user],
    )
    .unwrap();
}

fn fixture() -> (tempfile::TempDir, PathBuf) {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("account");
    create_sns_database(&root);
    (temp, root)
}

fn rich_post_xml(id: u64) -> String {
    format!(
        r#"<SnsDataItem>
          <TimelineObject>
            <id>{id}</id>
            <username>wxid_author</username>
            <createTime>1700000000</createTime>
            <contentDesc>湖边散步 hello</contentDesc>
            <sourceNickName>Source Name</sourceNickName>
            <ContentObject>
              <type>1</type>
              <title>Post title</title>
              <description>Post description</description>
              <contentUrl>https://example.invalid/post</contentUrl>
              <contentSubStyle>3</contentSubStyle>
              <mediaList>
                <media>
                  <id>media-photo-1</id>
                  <type>2</type>
                  <title>Photo title</title>
                  <description>Photo description</description>
                  <thumb type="1" key="11" enc_idx="1" md5="thumb-md5" token="thumb-token">https://example.invalid/thumb</thumb>
                  <url type="2" key="22" enc_idx="2" md5="full-md5" token="full-token">https://example.invalid/full</url>
                  <size width="640" height="480" totalSize="12345"/>
                  <videoDuration>0</videoDuration>
                  <enc key="99">1</enc>
                </media>
              </mediaList>
            </ContentObject>
            <location city="Hangzhou" poiName="West Lake" poiAddress="1 Lake Road"
                      latitude="30.25" longitude="120.15" poiClassifyId="poi-1"/>
          </TimelineObject>
          <LocalExtraInfo>
            <tid>{id}</tid>
            <nickname>Author Nick</nickname>
            <like_user_list>
              <user_comment>
                <username>wxid_self</username><nickname>Me</nickname>
                <type>1</type><create_time>1700000010</create_time>
              </user_comment>
            </like_user_list>
            <comment_user_list>
              <user_comment>
                <comment_id>9</comment_id><username>wxid_b</username><nickname>B</nickname>
                <content>Nice</content><type>2</type><create_time>1700000020</create_time>
                <ref_comment_id>3</ref_comment_id><ref_username>wxid_c</ref_username>
                <comment_imageinfo_count>2</comment_imageinfo_count>
                <comment_emojiinfo_count>1</comment_emojiinfo_count>
              </user_comment>
              <user_comment>
                <comment_id>10</comment_id><username>wxid_d</username>
                <content>Deleted</content><b_deleted>1</b_deleted>
              </user_comment>
            </comment_user_list>
            <with_user_list>
              <user_comment><username>wxid_e</username><nickname>E</nickname></user_comment>
            </with_user_list>
            <shared_group_id_list><group_id>12345</group_id></shared_group_id_list>
            <is_bidirectional_fan>1</is_bidirectional_fan>
            <is_rich_text>1</is_rich_text>
            <like_flag>1</like_flag>
            <no_change>0</no_change>
            <ext_flag>7</ext_flag>
          </LocalExtraInfo>
        </SnsDataItem>"#
    )
}

fn small_png() -> Vec<u8> {
    // DAT V2 requires at least 1024 plaintext bytes; a varied 64x64 image is
    // larger than that even after PNG compression.
    let image = ImageBuffer::from_fn(64, 64, |x, y| {
        Rgba([
            ((x * 37 + y * 17) % 256) as u8,
            ((x * 11 + y * 53 + 7) % 256) as u8,
            ((x * 71 + y * 29 + 13) % 256) as u8,
            255,
        ])
    });
    let mut bytes = Vec::new();
    image::DynamicImage::ImageRgba8(image)
        .write_to(&mut Cursor::new(&mut bytes), image::ImageFormat::Png)
        .unwrap();
    bytes
}

fn write_cache(root: &Path, relative: &str, bytes: &[u8]) {
    let path = root.join(relative);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

#[test]
fn absent_database_reads_as_empty() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("account");
    fs::create_dir_all(root.join("db_storage")).unwrap();
    // A profile snapshot requires at least one ordinary database.
    let other = Connection::open(root.join("db_storage/other.db")).unwrap();
    other
        .execute_batch("CREATE TABLE placeholder(x INTEGER);")
        .unwrap();
    drop(other);
    let reader = open_reader(&root);
    assert!(!reader.has_moments().unwrap());
    assert!(reader
        .moments(&MomentTimeline::Feed, None, 20)
        .unwrap()
        .is_empty());
    assert!(reader
        .moments(&MomentTimeline::Album("wxid_a".into()), None, 20)
        .unwrap()
        .is_empty());
    assert!(reader.moment(1).unwrap().is_none());
}

#[test]
fn incomplete_schema_is_rejected() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("account");
    let directory = root.join("db_storage/sns");
    fs::create_dir_all(&directory).unwrap();
    let db = Connection::open(directory.join("sns.db")).unwrap();
    db.execute_batch(
        "CREATE TABLE SnsTimeLine(tid INTEGER PRIMARY KEY, user_name TEXT, content TEXT);
         CREATE TABLE SnsMainTimeLineBreakFlag(
             tid INTEGER, tid_heigh_bit INTEGER, tid_low_bit INTEGER, break_flag INTEGER);
         CREATE TABLE SnsUserTimeLineBreakFlagV2(
             tid INTEGER, tid_heigh_bit INTEGER, tid_low_bit INTEGER, break_flag INTEGER);",
    )
    .unwrap();
    let reader = open_reader(&root);
    assert!(matches!(
        reader.has_moments(),
        Err(ProfileError::UnsupportedSchema(database)) if database == "sns.db"
    ));
}

#[test]
fn parses_post_fields_media_location_and_interactions() {
    let (_temp, root) = fixture();
    let tid = 42u64;
    insert_post(&root, tid, "wxid_author", &rich_post_xml(tid));
    insert_feed_row(&root, tid, 0);
    let reader = open_reader(&root);
    assert!(reader.has_moments().unwrap());

    let post = reader.moment(tid).unwrap().expect("stored post");
    assert_eq!(post.id, tid);
    assert_eq!(post.username, "wxid_author");
    assert_eq!(post.create_time, 1_700_000_000);
    assert_eq!(post.content_desc, "湖边散步 hello");
    assert_eq!(post.content_type, 1);
    assert_eq!(post.content_sub_style, 3);
    assert_eq!(post.title, "Post title");
    assert_eq!(post.description, "Post description");
    assert_eq!(post.content_url, "https://example.invalid/post");
    assert_eq!(post.source_nickname, "Source Name");
    assert!(post.finder_feed.is_none());

    assert_eq!(post.media.len(), 1);
    let media = &post.media[0];
    assert_eq!(media.id, "media-photo-1");
    assert_eq!(media.kind, 2);
    assert!(!media.is_video());
    assert_eq!(media.title, "Photo title");
    assert_eq!(media.description, "Photo description");
    assert_eq!(media.width, 640);
    assert_eq!(media.height, 480);
    assert_eq!(media.total_size, 12345);
    assert_eq!(media.enc, 1);
    assert_eq!(media.enc_key, 99);
    assert_eq!(media.thumbs.len(), 1);
    assert_eq!(media.thumbs[0].kind, 1);
    assert_eq!(media.thumbs[0].md5, "thumb-md5");
    assert_eq!(media.thumbs[0].key, 11);
    assert_eq!(media.thumbs[0].enc_idx, 1);
    assert_eq!(media.thumbs[0].token, "thumb-token");
    assert_eq!(media.thumbs[0].url, "https://example.invalid/thumb");
    let full = media.url.as_ref().expect("full url");
    assert_eq!(full.kind, 2);
    assert_eq!(full.key, 22);
    assert_eq!(full.url, "https://example.invalid/full");

    let location = post.location.as_ref().expect("location");
    assert_eq!(location.city, "Hangzhou");
    assert_eq!(location.poi_name, "West Lake");
    assert_eq!(location.poi_address, "1 Lake Road");
    assert!((location.latitude - 30.25).abs() < 1e-6);
    assert!((location.longitude - 120.15).abs() < 1e-4);
    assert_eq!(location.classify_id, "poi-1");

    let extra = &post.extra;
    assert_eq!(extra.tid, tid);
    assert_eq!(extra.nickname, "Author Nick");
    assert_eq!(extra.likes.len(), 1);
    assert_eq!(extra.likes[0].username, "wxid_self");
    assert_eq!(extra.likes[0].kind, 1);
    assert_eq!(extra.likes[0].create_time, 1_700_000_010);
    assert_eq!(extra.comments.len(), 2);
    assert_eq!(extra.comments[0].comment_id, 9);
    assert_eq!(extra.comments[0].content, "Nice");
    assert_eq!(extra.comments[0].ref_comment_id, 3);
    assert_eq!(extra.comments[0].ref_username, "wxid_c");
    assert_eq!(extra.comments[0].image_count, 2);
    assert_eq!(extra.comments[0].emoji_count, 1);
    assert!(!extra.comments[0].deleted);
    assert!(extra.comments[1].deleted);
    assert_eq!(extra.with_users.len(), 1);
    assert_eq!(extra.with_users[0].username, "wxid_e");
    assert_eq!(extra.shared_group_ids, vec!["12345".to_owned()]);
    assert!(extra.is_bidirectional_fan);
    assert!(extra.is_rich_text);
    assert!(extra.like_flag);
    assert!(!extra.no_change);
    assert_eq!(extra.ext_flag, 7);

    let rows = reader.moments(&MomentTimeline::Feed, None, 20).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].tid, tid);
    assert_eq!(rows[0].break_flag, 0);
    assert_eq!(
        rows[0].post.as_ref().unwrap().content_desc,
        "湖边散步 hello"
    );
}

#[test]
fn channels_feed_and_bare_timeline_object_parse() {
    let (_temp, root) = fixture();
    let channels_tid = 7u64;
    let channels_xml = format!(
        "<SnsDataItem><TimelineObject><id>{channels_tid}</id><username>wxid_feed</username>\
         <createTime>10</createTime><contentDesc>Channels post</contentDesc>\
         <ContentObject><type>28</type><title>ignored</title>\
         <finderFeed><nickname>Feed Author</nickname><desc>Feed description</desc></finderFeed>\
         </ContentObject></TimelineObject></SnsDataItem>"
    );
    insert_post(&root, channels_tid, "wxid_feed", &channels_xml);
    insert_feed_row(&root, channels_tid, 0);

    let bare_xml = "<TimelineObject><id>8</id><username>wxid_bare</username>\
        <createTime>11</createTime><contentDesc>Bare</contentDesc>\
        <ContentObject><contentStyle>2</contentStyle></ContentObject></TimelineObject>";
    insert_post(&root, 8, "wxid_bare", bare_xml);
    insert_feed_row(&root, 8, 0);

    let bad_xml = "<SnsDataItem><TimelineObject><id>9</id>";
    insert_post(&root, 9, "wxid_bad", bad_xml);
    insert_feed_row(&root, 9, 0);

    let reader = open_reader(&root);
    let channels = reader.moment(channels_tid).unwrap().expect("channels post");
    assert_eq!(channels.content_type, 28);
    let feed = channels.finder_feed.as_ref().expect("finder feed");
    assert_eq!(feed.nickname, "Feed Author");
    assert_eq!(feed.desc, "Feed description");

    let bare = reader.moment(8).unwrap().expect("bare timeline object");
    assert_eq!(bare.content_type, 2);
    assert_eq!(bare.content_desc, "Bare");
    assert!(bare.extra.likes.is_empty());

    let rows = reader.moments(&MomentTimeline::Feed, None, 20).unwrap();
    let by_tid: std::collections::BTreeMap<_, _> = rows
        .iter()
        .map(|row| (row.tid, row.post.is_some()))
        .collect();
    assert_eq!(by_tid.get(&channels_tid), Some(&true));
    assert_eq!(by_tid.get(&8), Some(&true));
    assert_eq!(by_tid.get(&9), Some(&false));
}

#[test]
fn orders_by_unsigned_id_and_paginates_with_before_and_album_filter() {
    let (_temp, root) = fixture();
    let low = 5u64;
    let high_low_space = 0xffff_fffeu64;
    let next_high = (1u64 << 32) | 7;
    let unsigned_high_a = (0x8000_0000u64 << 32) | 3;
    let unsigned_high_b = (0x8000_0000u64 << 32) | 9;
    let tids = [
        low,
        high_low_space,
        next_high,
        unsigned_high_a,
        unsigned_high_b,
    ];
    for (index, tid) in tids.iter().enumerate() {
        let user = if index % 2 == 0 { "wxid_a" } else { "wxid_b" };
        insert_post(
            &root,
            *tid,
            user,
            &format!(
                "<TimelineObject><id>{tid}</id><username>{user}</username>\
                 <contentDesc>Post {tid}</contentDesc></TimelineObject>"
            ),
        );
        insert_feed_row(&root, *tid, 0);
        insert_album_row(&root, *tid, user, 0);
    }
    let reader = open_reader(&root);

    let first = reader.moments(&MomentTimeline::Feed, None, 2).unwrap();
    let order: Vec<u64> = first.iter().map(|row| row.tid).collect();
    assert_eq!(order, vec![unsigned_high_b, unsigned_high_a]);

    let second = reader
        .moments(&MomentTimeline::Feed, Some(unsigned_high_b), 2)
        .unwrap();
    let order: Vec<u64> = second.iter().map(|row| row.tid).collect();
    assert_eq!(order, vec![unsigned_high_a, next_high]);

    let all = reader.moments(&MomentTimeline::Feed, None, 10).unwrap();
    let order: Vec<u64> = all.iter().map(|row| row.tid).collect();
    assert_eq!(
        order,
        vec![
            unsigned_high_b,
            unsigned_high_a,
            next_high,
            high_low_space,
            low
        ]
    );
    assert!(reader.moments(&MomentTimeline::Feed, None, 0).is_err());
    assert!(reader
        .moments(&MomentTimeline::Feed, None, MAX_MOMENT_ROWS + 1)
        .is_err());

    let album = reader
        .moments(&MomentTimeline::Album("wxid_a".into()), None, 10)
        .unwrap();
    let order: Vec<u64> = album.iter().map(|row| row.tid).collect();
    assert_eq!(order, vec![unsigned_high_b, next_high, low]);
    assert!(reader
        .moments(&MomentTimeline::Album("has space".into()), None, 10)
        .is_err());
}

#[test]
fn missing_timeline_row_marks_gap_and_skips_top_gap() {
    let (_temp, root) = fixture();
    for tid in [8u64, 9, 10] {
        insert_feed_row(&root, tid, 0);
    }
    insert_post(&root, 10, "wxid_a", &rich_post_xml(10));
    insert_post(&root, 8, "wxid_a", &rich_post_xml(8));
    let reader = open_reader(&root);

    let rows = reader.moments(&MomentTimeline::Feed, None, 10).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].tid, 10);
    assert_eq!(rows[0].break_flag, 1);

    let rows = reader.moments(&MomentTimeline::Feed, Some(9), 10).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].tid, 8);
    assert_eq!(rows[0].break_flag, 0);
}

#[test]
fn media_cache_paths_use_official_md5_and_read_checked_bytes() {
    let (_temp, root) = fixture();
    let tid = 42u64;
    let post_xml = format!(
        r#"<SnsDataItem><TimelineObject><id>{tid}</id><username>wxid_a</username>
        <createTime>1700000000</createTime><contentDesc>Media</contentDesc>
        <ContentObject><type>1</type><mediaList>
          <media><id>media-photo-1</id><type>2</type><size width="640" height="480"/></media>
          <media><id>media-video-1</id><type>6</type>
            <size width="320" height="240"/><videoDuration>5.5</videoDuration></media>
        </mediaList></ContentObject></TimelineObject></SnsDataItem>"#
    );
    let post = MomentPost::parse(&post_xml).unwrap();
    assert!(post.media[1].is_video());

    let md5 = |name: &str| hex::encode(Md5::digest(name.as_bytes()));
    let full_photo_md5 = md5("42_media-photo-1_2");
    let thumb_photo_md5 = md5("42_media-photo-1_1");
    let video_md5 = md5("42_media-video-1_3");

    let full_photo = moment_media_path(&post, 0, MomentMediaVariant::Full).unwrap();
    assert!(full_photo.starts_with("cache/"));
    assert!(full_photo.contains("/Sns/Img/"));
    assert!(full_photo.ends_with(&format!(
        "/{}/{}",
        &full_photo_md5[..2],
        &full_photo_md5[2..]
    )));
    let thumb_photo = moment_media_path(&post, 0, MomentMediaVariant::Thumb).unwrap();
    assert!(thumb_photo.ends_with(&format!(
        "/{}/{}",
        &thumb_photo_md5[..2],
        &thumb_photo_md5[2..]
    )));
    assert_ne!(full_photo, thumb_photo);
    let video = moment_media_path(&post, 1, MomentMediaVariant::Full).unwrap();
    assert!(video.contains("/Sns/Video/"));
    assert!(video.ends_with(&format!("/{}/{}.mp4", &video_md5[..2], &video_md5[2..])));
    let video_thumb = moment_media_path(&post, 1, MomentMediaVariant::Thumb).unwrap();
    assert!(video_thumb.contains("/Sns/Img/"));

    let png = small_png();
    let encrypted = encode_dat_v2(&png, &image_key(), None).unwrap();
    write_cache(&root, &full_photo, &encrypted);
    write_cache(&root, &video, b"synthetic-mp4-bytes");
    let reader = open_reader(&root);

    let cached = reader
        .moment_media(&post, 0, MomentMediaVariant::Full)
        .unwrap();
    assert_eq!(cached.bytes, png);
    assert_eq!(cached.media_type, "image/png");
    assert_eq!(cached.source_database, "cache");
    assert_eq!(cached.source_table, full_photo);
    assert_eq!(cached.sha256, hex::encode(Sha256::digest(&png)));

    assert!(matches!(
        reader.moment_media(&post, 0, MomentMediaVariant::Thumb),
        Err(ProfileError::NotCached)
    ));

    let cached_video = reader
        .moment_media(&post, 1, MomentMediaVariant::Full)
        .unwrap();
    assert_eq!(cached_video.bytes, b"synthetic-mp4-bytes");
    assert_eq!(cached_video.media_type, "video/mp4");

    assert!(matches!(
        moment_media_path(&post, 2, MomentMediaVariant::Full),
        Err(ProfileError::NotCached)
    ));
    let mut bad_post = post.clone();
    bad_post.media[0].id = "line\nbreak".into();
    assert!(matches!(
        moment_media_path(&bad_post, 0, MomentMediaVariant::Full),
        Err(ProfileError::InvalidMetadata)
    ));

    // A cache file that is not valid DAT and not a valid image is rejected.
    write_cache(&root, &thumb_photo, b"not-a-dat");
    let reader = open_reader(&root);
    assert!(reader
        .moment_media(&post, 0, MomentMediaVariant::Thumb)
        .is_err());
}

#[test]
fn xml_safety_rejects_entity_declarations_and_bounds_sizes() {
    let oversized = "x".repeat(MAX_MOMENT_CONTENT_BYTES + 1);
    assert!(matches!(
        MomentPost::parse(&oversized),
        Err(ProfileError::ResourceLimit)
    ));
    assert!(matches!(
        MomentPost::parse("<!DOCTYPE x [<!ENTITY e 'a'>]><TimelineObject/>"),
        Err(ProfileError::InvalidMetadata)
    ));
    assert!(matches!(
        MomentPost::parse("not xml"),
        Err(ProfileError::InvalidMetadata)
    ));
    assert!(matches!(
        MomentPost::parse("<Unknown/>"),
        Err(ProfileError::InvalidMetadata)
    ));

    let text = MomentPost::parse(
        "<TimelineObject><id>1</id><contentDesc>a&#0;b&#x110000;c</contentDesc>\
         </TimelineObject>",
    )
    .unwrap();
    assert_eq!(text.content_desc, "a\u{FFFD}b\u{FFFD}c");
}

#[test]
fn numeric_parsers_take_prefixes_and_clamp() {
    assert_eq!(as_u32("12abc"), 12);
    assert_eq!(as_u32("0x10tail"), 16);
    assert_eq!(as_u32("-5"), 0);
    assert_eq!(as_u32("999999999999999999999999"), u32::MAX);
    assert_eq!(as_i32("-5xyz"), -5);
    assert_eq!(as_i32(" 12"), 12);
    assert_eq!(as_i32("-999999999999999999999999"), i32::MIN);
    assert_eq!(as_u64("0xffffffffffffffff"), u64::MAX);
    assert!(as_bool("1"));
    assert!(as_bool("true"));
    assert!(!as_bool("0"));
    assert!(!as_bool(""));
}
