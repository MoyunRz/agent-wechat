use super::*;
use crate::DeviceProfile;

const SILK: &[u8] = b"\x02#!SILK_V3\x03\x00abc";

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

fn note(audio: &[u8], scene: VoiceTransScene) -> VoiceTransInput {
    VoiceTransInput {
        voice_id: "v1".into(),
        msg_id: 7,
        new_msg_id: 999,
        from_user: "a".into(),
        to_user: "b".into(),
        scene,
        audio: audio.into(),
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
fn requests_declare_the_documented_audio_attributes() {
    let request = encode_check_voice_trans(&state(), &note(SILK, VoiceTransScene::Direct)).unwrap();
    assert!(after_base(&request).starts_with(b"\x12\x02v1"));
    let amr =
        encode_check_voice_trans(&state(), &note(b"#!AMR\n123", VoiceTransScene::Group)).unwrap();
    let amr_attrs = b"\x08\x05\x10\x05\x18\xc0\x3e\x20\x10";
    assert!(after_base(&amr)
        .windows(amr_attrs.len())
        .any(|window| window == amr_attrs));
    for audio in [&b"#!AMR-WB\n1"[..], b"RIFF", b""] {
        assert!(!supported_voice_trans_audio(audio));
        assert!(encode_check_voice_trans(&state(), &note(audio, VoiceTransScene::Direct)).is_err());
    }
}

#[test]
fn upload_and_poll_requests_keep_the_identifier_and_range() {
    let input = note(SILK, VoiceTransScene::Direct);
    let request = encode_upload_voice_for_trans(&state(), &input, 12, 3).unwrap();
    let body = after_base(&request);
    assert!(body.starts_with(b"\x12\x02v1"));
    assert!(body.ends_with(b"\x30\x01\x3a\x01a\x42\x01b"));
    for (start, len) in [(0, 0), (15, 1), (12, 4), (u32::MAX, u32::MAX)] {
        assert!(encode_upload_voice_for_trans(&state(), &input, start, len).is_err());
    }
    let poll = encode_get_voice_trans_res(&state(), "v1").unwrap();
    assert_eq!(after_base(&poll), b"\x12\x02v1");
}

#[test]
fn replies_decode_text_finality_upload_and_refusal() {
    let check =
        hex::decode("0a040800120010011a0a08001000220208002800220a089b90011000188080012a0208023000")
            .unwrap();
    let check = decode_check_voice_trans(&check).unwrap();
    assert_eq!(check.upload.unwrap().chunk_len, 16_384);
    assert_eq!(check.poll_interval_secs, 2);

    let uploaded = decode_upload_voice_for_trans(
        &hex::decode("0a0408001200120b089b900110808001189b10").unwrap(),
    )
    .unwrap();
    assert_eq!(
        (uploaded.next_start_pos, uploaded.next_len),
        (Some(16_384), Some(2_075))
    );

    let result = decode_get_voice_trans_res(
        b"\x0a\x04\x08\x00\x12\x00\x12\x0b\x08\x01\x10\x01\x1a\x05hello\x1a\x02\x08\x02",
    )
    .unwrap();
    assert_eq!(
        (result.result.text.as_str(), result.result.finished),
        ("hello", true)
    );

    let refusal = b"\x0a\x0d\x08\xfe\xff\xff\xff\xff\xff\xff\xff\xff\x01\x12\x00";
    let refusal = decode_upload_voice_for_trans(refusal).unwrap_err();
    let rejected = ServiceRejected::find(&refusal).unwrap();
    assert_eq!(rejected.service, Service::VoiceTranscription);
    assert_eq!(rejected.code, -2);
}

#[test]
fn no_speech_is_a_final_empty_text_and_malformed_replies_fail() {
    let base = b"\x0a\x5e\x08\x98\xff\xff\xff\xff\xff\xff\xff\xff\x01\x12\x51\x0a\x4f\
        <e><Content><![CDATA[\xe6\x9c\xaa\xe8\xaf\x86\xe5\x88\xab\xe5\x88\xb0\xe6\x96\x87\
        \xe5\xad\x97]]></Content><ShowType>10</ShowType></e>";
    let polled = [base.as_slice(), b"\x12\x02\x08\x00\x1a\x02\x08\x02"].concat();
    let result = decode_get_voice_trans_res(&polled).unwrap().result;
    assert_eq!((result.text.as_str(), result.finished), ("", true));
    let checked = [base.as_slice(), b"\x10\x03"].concat();
    let checked = decode_check_voice_trans(&checked).unwrap();
    assert_eq!(checked.result, result);
    assert_eq!(checked.upload, None);
    assert!(
        decode_get_voice_trans_res(b"\x0a\x04\x08\x00\x12\x00\x12\x05\x10\x01\x1a\x01\xff")
            .is_err()
    );
    assert!(decode_upload_voice_for_trans(base).is_err());
}
