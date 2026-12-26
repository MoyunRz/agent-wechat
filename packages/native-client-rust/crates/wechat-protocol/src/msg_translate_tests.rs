use super::*;
use crate::DeviceProfile;

fn state() -> AccountState {
    AccountState {
        schema: 1,
        device: DeviceProfile {
            device_id: b"0123456789abcdef".to_vec(),
            device_type: "UnifiedPCLinux x86_64".into(),
            client_version: -227271398,
        },
        uin: 10001,
        own_username: "synthetic_self".into(),
        cookie: vec![],
        session_key: vec![1; 16],
        request_key: vec![2; 24],
        response_key: vec![3; 24],
        auto_auth_key: vec![],
        key_info: vec![],
        database_password: vec![],
        auth_snapshot: Default::default(),
        long_host: "long.weixin.qq.com".into(),
        short_host: "short.weixin.qq.com".into(),
    }
}

fn text(text: &str, room: Option<&str>) -> TranslateTextInput {
    TranslateTextInput {
        client_msg_id: 1,
        text: text.into(),
        chat_room_id: room.map(str::to_owned),
    }
}

fn after_base(request: &[u8]) -> &[u8] {
    let (mut len, mut at, mut shift) = (0usize, 1usize, 0);
    loop {
        let byte = request[at];
        len |= usize::from(byte & 0x7f) << shift;
        (at, shift) = (at + 1, shift + 7);
        if byte & 0x80 == 0 {
            return &request[at + len..];
        }
    }
}

#[test]
fn translation_requests_encode_text_room_and_target() {
    let s = state();
    let request = encode_get_trans_text(&s, &[text("Hi", None)], "zh_CN").unwrap();
    assert_eq!(
        after_base(&request),
        b"\x10\x01\x1a\x08\x08\x01\x12\x02Hi\x20\x00\x22\x05zh_CN"
    );
    let request = encode_get_trans_text(&s, &[text("Hi", Some("r"))], " en ").unwrap();
    assert_eq!(
        after_base(&request),
        b"\x10\x01\x1a\x0b\x08\x01\x12\x02Hi\x1a\x01r\x20\x00\x22\x02en"
    );
    for (items, target) in [
        (vec![], "en"),
        (vec![text(" ", None)], "en"),
        (
            vec![text(&"x".repeat(MAX_TRANSLATE_TEXT_BYTES + 1), None)],
            "en",
        ),
        (vec![text("Hi", None)], ""),
    ] {
        assert!(encode_get_trans_text(&s, &items, target).is_err());
    }
}

#[test]
fn translation_replies_keep_text_credit_source_and_ret() {
    let mut reply = b"\x0a\x04\x08\x00\x12\x00\x10\x01\x1a\x32".to_vec();
    reply.extend(b"\x08\x01\x12\x06\xe4\xbd\xa0\xe5\xa5\xbd\x18\x00\x22\x14Translated by Weixin");
    reply.extend(b"\x2a\x08\x08\x04\x12\x04\x08\x05\x10\x03\x30\x01\x42\x02en");
    reply.extend(b"\x22\x05zh_CN");
    assert_eq!(
        decode_get_trans_text(&reply).unwrap(),
        TranslateReply {
            items: vec![TranslatedText {
                client_msg_id: 1,
                text: "你好".into(),
                ret: 0,
                credit: Some("Translated by Weixin".into()),
                source_lang: Some("en".into()),
            }],
            target_lang: Some("zh_CN".into()),
        }
    );
    let failed = b"\x0a\x04\x08\x00\x12\x00\x10\x01\x1a\x0d\x08\x01\x18\xfb\xff\xff\xff\xff\xff\xff\xff\xff\x01";
    assert_eq!(decode_get_trans_text(failed).unwrap().items[0].ret, -5);
}

#[test]
fn language_detection_and_refusals_decode() {
    let request = encode_text_lang_detect(&state(), "Hi").unwrap();
    assert_eq!(after_base(&request), b"\x12\x02Hi\x18\x01\x28\x01");
    let reply = b"\x0a\x06\x08\x00\x12\x02\x0a\x00\x12\x0f\x0a\x02en\x10\x64\x19\x00\x00\x00\x00\x00\x00\x59\x40\x1a\x02en\x20\x01";
    assert_eq!(
        decode_text_lang_detect(reply)
            .unwrap()
            .detected_lang
            .as_deref(),
        Some("en")
    );
    assert!(encode_text_lang_detect(&state(), "  ").is_err());

    let refusal = b"\x0a\x0d\x08\xfe\xff\xff\xff\xff\xff\xff\xff\xff\x01\x12\x00";
    for error in [
        decode_get_trans_text(refusal).unwrap_err(),
        decode_text_lang_detect(refusal).unwrap_err(),
    ] {
        let rejected = ServiceRejected::find(&error).unwrap();
        assert_eq!(rejected.service, Service::Translation);
        assert_eq!(rejected.code, -2);
    }
}

#[test]
fn malformed_translation_replies_fail() {
    fn reply_with(item: &[u8]) -> Vec<u8> {
        let mut reply = b"\x0a\x04\x08\x00\x12\x00".to_vec();
        reply.extend([0x1a, item.len() as u8]);
        reply.extend(item);
        reply
    }
    for bad in [
        b"\x08\x01\x12\x01\xff".as_slice(),
        b"\x08\x01\x10\x01",
        b"\x12\x01a",
        b"\x08\x01\x08\x01\x12\x01a",
        b"\x08\x80\x80\x80\x80\x10\x12\x01a",
        b"\x08\x01\x12\x01a\x18\x80\x80\x80\x80\x10",
    ] {
        assert!(decode_get_trans_text(&reply_with(bad)).is_err(), "{bad:x?}");
    }
    assert!(
        decode_get_trans_text(b"\x0a\x04\x08\x00\x12\x00\x1a\x02\x08\x01\x1a\x02\x08\x01").is_err()
    );
    assert!(decode_get_trans_text(b"\x0a\x04\x08\x00\x12\x00\x18\x01").is_err());
    assert!(decode_text_lang_detect(b"\x0a\x04\x08\x00\x12\x00\x1a\x01\xff").is_err());
}
