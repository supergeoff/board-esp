use board_model::badge::messages::{Conversation, Failure, FromPhone, Message, ToPhone};
use serde_json::{Value, json};

use super::*;

fn taken(phone: &mut RelayPhone) -> Vec<Value> {
    std::iter::from_fn(|| phone.take())
        .map(|text| serde_json::from_str(&text).unwrap())
        .collect()
}

fn linked() -> RelayPhone {
    let mut phone = RelayPhone::default();
    ready(&mut phone);
    assert_eq!(phone.poll(0), Some(FromPhone::Link(true)));
    phone
}

/// The socket opens, then the relay says that it is linked.
fn ready(phone: &mut RelayPhone) {
    phone.link(true);
    assert!(phone.receive(r#"{"type":"link","on":true}"#));
}

fn send(phone: &mut RelayPhone, messages: &[ToPhone]) {
    for message in messages {
        phone.send(0, message.clone());
    }
}

#[test]
fn every_message_of_the_badge_is_written() {
    let mut phone = linked();
    send(
        &mut phone,
        &[
            ToPhone::Start(3),
            ToPhone::Send(3),
            ToPhone::Discard(4),
            ToPhone::Mute(5),
            ToPhone::Replay,
            ToPhone::Select("c2".into()),
            ToPhone::NewConversation,
            ToPhone::AskMessages,
            ToPhone::ForgetPhone,
        ],
    );
    phone.output(true, false);
    assert_eq!(
        taken(&mut phone),
        [
            json!({"type": "start", "turn": 3}),
            json!({"type": "send", "turn": 3}),
            json!({"type": "discard", "turn": 4}),
            json!({"type": "mute", "turn": 5}),
            json!({"type": "replay"}),
            json!({"type": "select", "id": "c2"}),
            json!({"type": "new_conversation"}),
            json!({"type": "ask_messages"}),
            json!({"type": "forget_phone"}),
            json!({"type": "output", "ear": true, "speaker": false}),
        ]
    );
    assert_eq!(phone.turn(), 3);
}

#[test]
fn every_message_of_the_relay_is_read() {
    let cases = [
        (json!({"type": "link", "on": true}), FromPhone::Link(true)),
        (
            json!({"type": "phone", "name": "Mac", "can_replay": true}),
            FromPhone::Phone {
                name: "Mac".into(),
                can_replay: true,
            },
        ),
        (
            json!({"type": "current", "id": null, "title": "T"}),
            FromPhone::Current {
                id: None,
                title: "T".into(),
            },
        ),
        (
            json!({"type": "current", "id": "a", "title": "T"}),
            FromPhone::Current {
                id: Some("a".into()),
                title: "T".into(),
            },
        ),
        (
            json!({"type": "conversations", "items": [{"id": "a", "title": "T", "when": "Hier"}]}),
            FromPhone::Conversations(vec![Conversation {
                id: "a".into(),
                title: "T".into(),
                when: "Hier".into(),
            }]),
        ),
        (
            json!({"type": "messages", "items": [{"mine": true, "text": "Oui"}]}),
            FromPhone::Messages(vec![Message {
                mine: true,
                text: "Oui".into(),
            }]),
        ),
        (
            json!({"type": "understood", "turn": 2, "text": "Q"}),
            FromPhone::Understood(2, "Q".into()),
        ),
        (
            json!({"type": "answer", "turn": 2, "text": "R", "cut": true}),
            FromPhone::Answer {
                turn: 2,
                text: "R".into(),
                cut: true,
            },
        ),
        (
            json!({"type": "speaking", "turn": 2, "on": false}),
            FromPhone::Speaking(2, false),
        ),
        (
            json!({"type": "approval", "turn": 2}),
            FromPhone::Approval(2),
        ),
        (
            json!({"type": "call_closed", "turn": 2}),
            FromPhone::CallClosed(2),
        ),
        (
            json!({"type": "pairing_code", "code": 123_456}),
            FromPhone::PairingCode(Some(123_456)),
        ),
        (
            json!({"type": "pairing_code", "code": null}),
            FromPhone::PairingCode(None),
        ),
    ];
    let mut phone = linked();
    for (text, message) in cases {
        assert!(phone.receive(&text.to_string()), "{text}");
        assert_eq!(phone.poll(0), Some(message));
    }
    for (name, failure) in [
        ("phone_missing", Failure::PhoneMissing),
        ("no_network", Failure::NoNetwork),
        ("link_lost", Failure::LinkLost),
        ("voice_unavailable", Failure::VoiceUnavailable),
        ("not_understood", Failure::NotUnderstood),
        ("model_failed", Failure::ModelFailed),
        ("session_expired", Failure::SessionExpired),
    ] {
        let text = json!({"type": "failed", "turn": 1, "failure": name}).to_string();
        assert!(phone.receive(&text));
        assert_eq!(phone.poll(0), Some(FromPhone::Failed(1, failure)));
    }
}

#[test]
fn an_invalid_text_is_ignored() {
    let mut phone = linked();
    for text in [
        "",
        "{",
        "[]",
        r#"{"type":"hello","version":1}"#,
        r#"{"type":"answer","turn":-1,"text":"R","cut":false}"#,
        r#"{"type":"answer","turn":1,"cut":false}"#,
        r#"{"type":"current","id":7,"title":"T"}"#,
        r#"{"type":"failed","turn":1,"failure":"other"}"#,
        r#"{"type":"conversations","items":[{"id":"a"}]}"#,
        r#"{"type":"speaking","turn":4294967296,"on":true}"#,
    ] {
        assert!(!phone.receive(text), "{text}");
    }
    assert_eq!(phone.poll(0), None);
}

#[test]
fn nothing_leaves_without_a_link_then_the_output_goes_first() {
    let mut phone = RelayPhone::default();
    phone.output(false, true);
    send(&mut phone, &[ToPhone::Start(1), ToPhone::Send(1)]);
    assert_eq!(phone.take(), None);
    ready(&mut phone);
    assert_eq!(
        taken(&mut phone),
        [
            json!({"type": "output", "ear": false, "speaker": true}),
            json!({"type": "start", "turn": 1}),
            json!({"type": "send", "turn": 1}),
        ]
    );
}

fn held(messages: &[ToPhone]) -> Vec<Value> {
    let mut phone = RelayPhone::default();
    send(&mut phone, messages);
    ready(&mut phone);
    taken(&mut phone)
}

#[test]
fn held_phrases_follow_the_rules() {
    use ToPhone::{Discard, Replay, Send, Start};
    let start = |turn| json!({"type": "start", "turn": turn});
    assert_eq!(
        held(&[Start(1), Send(1), Replay, Start(2)]),
        [json!({"type": "replay"}), start(2)]
    );
    assert_eq!(held(&[Send(1)]), Vec::<Value>::new());
    assert_eq!(
        held(&[Start(1), Send(1), Discard(1)]),
        [json!({"type": "discard", "turn": 1})]
    );
}

#[test]
fn a_lost_link_tells_the_badge_and_keeps_what_was_not_taken() {
    let mut phone = linked();
    send(&mut phone, &[ToPhone::Send(1), ToPhone::Start(2)]);
    phone.link(false);
    phone.link(false);
    assert_eq!(phone.poll(0), Some(FromPhone::Link(false)));
    assert_eq!(phone.poll(0), None);
    assert_eq!(phone.take(), None);
    ready(&mut phone);
    assert_eq!(taken(&mut phone), [json!({"type": "start", "turn": 2})]);
}

#[test]
fn only_the_output_leaves_before_the_relay_is_linked() {
    let mut phone = RelayPhone::default();
    phone.output(true, false);
    send(&mut phone, &[ToPhone::Start(1), ToPhone::Send(1)]);
    phone.link(true);
    assert_eq!(
        taken(&mut phone),
        [json!({"type": "output", "ear": true, "speaker": false})]
    );
    phone.receive(r#"{"type":"link","on":true}"#);
    assert_eq!(taken(&mut phone).len(), 2);
}

#[test]
fn a_link_lost_during_a_pairing_ends_it_when_it_returns() {
    let mut phone = linked();
    phone.receive(r#"{"type":"pairing_code","code":123456}"#);
    phone.link(false);
    while phone.poll(0).is_some() {}
    ready(&mut phone);
    assert_eq!(phone.poll(0), Some(FromPhone::Link(true)));
    assert_eq!(phone.poll(0), Some(FromPhone::PairingCode(None)));
    // Once only.
    phone.link(false);
    while phone.poll(0).is_some() {}
    ready(&mut phone);
    assert_eq!(phone.poll(0), Some(FromPhone::Link(true)));
    assert_eq!(phone.poll(0), None);
}

#[test]
fn every_untaken_message_waits_again_when_the_link_is_lost() {
    use ToPhone::*;
    let mut phone = linked();
    send(
        &mut phone,
        &[
            Start(3),
            Send(3),
            Discard(4),
            Mute(5),
            Replay,
            Select("c2".into()),
            NewConversation,
            AskMessages,
            ForgetPhone,
        ],
    );
    phone.link(false);
    ready(&mut phone);
    assert_eq!(
        taken(&mut phone),
        [
            json!({"type": "start", "turn": 3}),
            json!({"type": "send", "turn": 3}),
            json!({"type": "discard", "turn": 4}),
            json!({"type": "mute", "turn": 5}),
            json!({"type": "replay"}),
            json!({"type": "select", "id": "c2"}),
            json!({"type": "new_conversation"}),
            json!({"type": "ask_messages"}),
            json!({"type": "forget_phone"}),
        ]
    );
}

#[test]
fn the_relay_saying_it_lost_the_phone_holds_what_was_not_taken() {
    let mut phone = linked();
    send(&mut phone, &[ToPhone::Replay]);
    assert!(phone.receive(r#"{"type":"link","on":false}"#));
    assert_eq!(phone.take(), None);
    assert_eq!(phone.poll(0), Some(FromPhone::Link(false)));
    assert!(phone.receive(r#"{"type":"link","on":true}"#));
    assert_eq!(taken(&mut phone), [json!({"type": "replay"})]);
}
