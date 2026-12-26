//! Unit tests for turning stored Moments posts into API payloads.
use super::*;

fn post(xml: &str) -> MomentPost {
    MomentPost::parse(xml).expect("synthetic post")
}

fn article_xml(url: &str) -> String {
    format!(
        "<SnsDataItem><TimelineObject><id>18446744073709551615</id>\
         <username>wxid_author</username><createTime>1700000000</createTime>\
         <contentDesc>hello</contentDesc><sourceNickName>Publisher</sourceNickName>\
         <ContentObject><type>3</type><title>Article title</title>\
         <contentUrl>{url}</contentUrl></ContentObject></TimelineObject>\
         <LocalExtraInfo><nickname>Author</nickname>\
         <like_user_list><user_comment><username>wxid_self</username>\
         <nickname>Me</nickname><type>1</type><create_time>1700000010</create_time>\
         </user_comment></like_user_list>\
         <comment_user_list><user_comment><comment_id>9</comment_id>\
         <username>wxid_b</username><content>hi</content><type>2</type>\
         <create_time>1700000020</create_time><ref_comment_id>3</ref_comment_id>\
         <ref_username>wxid_c</ref_username></user_comment>\
         <user_comment><comment_id>10</comment_id><b_deleted>1</b_deleted></user_comment>\
         </comment_user_list></LocalExtraInfo></SnsDataItem>"
    )
}

#[test]
fn maps_post_fields_media_interactions_and_liked_by_me() {
    let xml = article_xml("https://mp.weixin.qq.com/s?__biz=a&amp;sn=b");
    let parsed = post(&xml);
    let moment = moment_from_post(&parsed, Some("wxid_self"));
    assert_eq!(moment.id, "18446744073709551615");
    assert_eq!(moment.author, "wxid_author");
    assert_eq!(moment.author_name.as_deref(), Some("Author"));
    assert_eq!(moment.created_at, 1_700_000_000);
    assert_eq!(moment.text, "hello");
    assert_eq!(moment.kind, MomentKind::Article);
    let share = moment.share.as_ref().expect("article share");
    assert_eq!(share.kind, MomentShareKind::Article);
    assert_eq!(share.title, "Article title");
    assert_eq!(share.source.as_deref(), Some("Publisher"));
    assert_eq!(
        share.url.as_deref(),
        Some("https://mp.weixin.qq.com/s?__biz=a&sn=b")
    );
    assert_eq!(moment.likes.len(), 1);
    assert_eq!(moment.likes[0].user, "wxid_self");
    assert_eq!(moment.likes[0].name.as_deref(), Some("Me"));
    assert_eq!(moment.likes[0].at, 1_700_000_010);
    assert_eq!(moment.comments.len(), 1, "deleted comments are left out");
    assert_eq!(moment.comments[0].id, "9");
    assert_eq!(moment.comments[0].reply_to.as_ref().unwrap().id, "3");
    assert_eq!(moment.comments[0].reply_to.as_ref().unwrap().user, "wxid_c");
    assert!(moment.liked_by_me);
    assert!(!moment.pinned);
    assert!(!moment.deleted);

    let by_other = moment_from_post(&parsed, Some("wxid_other"));
    assert!(!by_other.liked_by_me);
}

#[test]
fn article_addresses_keep_only_public_parameters() {
    assert_eq!(
        public_article("http://mp.weixin.qq.com/s?__biz=a&pass_ticket=private&sn=b#rd").as_deref(),
        Some("https://mp.weixin.qq.com/s?__biz=a&sn=b")
    );
    assert_eq!(
        public_article("https://mp.weixin.qq.com/s/AbCdEf").as_deref(),
        Some("https://mp.weixin.qq.com/s/AbCdEf")
    );
    for value in [
        "https://mp.weixin.qq.com.invalid/s",
        "https://user@mp.weixin.qq.com/s",
        "https://mp.weixin.qq.com:444/s",
        "https://mp.weixin.qq.com/other",
        "https://example.com/s?__biz=a",
        "http://mp.weixin.qq.com/s?__biz=a b",
    ] {
        assert!(public_article(value).is_none(), "{value}");
    }
}

#[test]
fn maps_link_channels_and_plain_posts() {
    let link = post(
        "<TimelineObject><id>1</id><username>wxid_a</username><contentDesc>link</contentDesc>\
         <ContentObject><type>3</type><title>Page</title>\
         <contentUrl>https://example.com/page</contentUrl></ContentObject></TimelineObject>",
    );
    let moment = moment_from_post(&link, None);
    assert_eq!(moment.kind, MomentKind::Link);
    assert_eq!(
        moment.share.as_ref().unwrap().url.as_deref(),
        Some("https://example.com/page")
    );
    assert_eq!(moment.share.as_ref().unwrap().kind, MomentShareKind::Link);

    let channels = post(
        "<SnsDataItem><TimelineObject><id>2</id><username>wxid_a</username>\
         <contentDesc></contentDesc><ContentObject><type>28</type><title>fallback</title>\
         <finderFeed><nickname>Feed</nickname><desc>Channel text</desc></finderFeed>\
         </ContentObject></TimelineObject></SnsDataItem>",
    );
    let moment = moment_from_post(&channels, None);
    assert_eq!(moment.kind, MomentKind::Channels);
    let share = moment.share.as_ref().unwrap();
    assert_eq!(share.kind, MomentShareKind::Channels);
    assert_eq!(share.title, "Channel text");
    assert_eq!(share.source.as_deref(), Some("Feed"));
    assert!(share.url.is_none());

    let text = post(
        "<TimelineObject><id>3</id><username>wxid_a</username><contentDesc>plain</contentDesc>\
         <ContentObject><type>2</type></ContentObject></TimelineObject>",
    );
    let moment = moment_from_post(&text, None);
    assert_eq!(moment.kind, MomentKind::Text);
    assert!(moment.share.is_none());
}

#[test]
fn maps_media_and_location_without_inventing_values() {
    let parsed = post(
        "<SnsDataItem><TimelineObject><id>5</id><username>wxid_a</username>\
         <createTime>1700000000</createTime><contentDesc>media</contentDesc>\
         <ContentObject><type>1</type><mediaList>\
         <media><id>m1</id><type>2</type><size width=\"0\" height=\"480\"/></media>\
         <media><id>m2</id><type>6</type><size width=\"320\" height=\"240\"/>\
         <videoDuration>5.5</videoDuration></media></mediaList></ContentObject>\
         <location city=\"City\" poiName=\"Place\" poiAddress=\"Road\" latitude=\"31.2\" \
         longitude=\"121.5\"/></TimelineObject></SnsDataItem>",
    );
    let moment = moment_from_post(&parsed, None);
    assert_eq!(moment.kind, MomentKind::Images);
    assert_eq!(moment.media.len(), 2);
    assert_eq!(moment.media[0].index, 0);
    assert_eq!(moment.media[0].kind, MomentMediaKind::Image);
    assert_eq!(moment.media[0].width, None);
    assert_eq!(moment.media[0].height, Some(480));
    assert_eq!(moment.media[0].duration_seconds, None);
    assert!(moment.media[0].full);
    assert_eq!(moment.media[1].index, 1);
    assert_eq!(moment.media[1].kind, MomentMediaKind::Video);
    assert_eq!(moment.media[1].duration_seconds, Some(5.5));
    let location = moment.location.as_ref().expect("location");
    assert_eq!(location.name.as_deref(), Some("Place"));
    assert_eq!(location.address.as_deref(), Some("Road"));
    assert_eq!(location.city.as_deref(), Some("City"));
    assert!((location.latitude.unwrap() - 31.2).abs() < 1e-4);
    assert!((location.longitude.unwrap() - 121.5).abs() < 1e-4);
    assert_eq!(location.wechat_latitude, location.latitude);
    assert_eq!(location.wechat_longitude, location.longitude);
}

#[test]
fn checked_query_and_id_parsing() {
    assert_eq!(parse_moment_id("42").unwrap(), 42);
    assert_eq!(parse_moment_id("18446744073709551615").unwrap(), u64::MAX);
    assert_eq!(parse_moment_id("0010").unwrap(), 10);
    for invalid in [
        "",
        "0",
        "-1",
        "+1",
        "0x10",
        "1 ",
        "18446744073709551616",
        "x",
    ] {
        assert!(parse_moment_id(invalid).is_err(), "{invalid}");
    }

    let feed = MomentQuery::new(None, None, None).unwrap();
    assert_eq!(feed.timeline(), &MomentTimeline::Feed);
    assert_eq!(feed.before(), None);
    assert_eq!(feed.limit(), DEFAULT_MOMENTS_LIMIT);

    let album = MomentQuery::new(Some("wxid_a"), Some("42"), Some(100)).unwrap();
    assert_eq!(
        album.timeline(),
        &MomentTimeline::Album("wxid_a".to_owned())
    );
    assert_eq!(album.before(), Some(42));
    assert_eq!(album.limit(), 100);

    for (author, before, limit) in [
        (Some(""), None, None),
        (Some("has space"), None, None),
        (None, Some("0"), None),
        (None, None, Some(0)),
        (None, None, Some(101)),
    ] {
        assert!(
            MomentQuery::new(author, before, limit).is_err(),
            "{author:?} {before:?} {limit:?}"
        );
    }
}
