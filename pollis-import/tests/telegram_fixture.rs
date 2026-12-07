//! The Telegram reader (#2416) over two exports in Telegram Desktop's JSON
//! shape, built from the documented schema: `telegram-forum` (a supergroup
//! with Topics, every kind of content and the lossy paths) and
//! `telegram-plain` (a group without Topics).

use std::path::{Path, PathBuf};

use pollis_import::model::{Media, MessageKind, Source};
use pollis_import::plan::{plan, ImportOptions, Note, TargetKind};
use pollis_import::{read_export, report, SourceKind};

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures").join(name)
}

fn forum() -> pollis_import::model::Export {
    read_export(SourceKind::Telegram, &fixture("telegram-forum")).expect("reads")
}

#[test]
fn the_group_and_its_topics() {
    let e = forum();
    assert_eq!(e.source, Source::TelegramExport);
    assert_eq!(e.community.name, "Night Owls");
    assert_eq!(e.community.id, "1987654321");
    let names: Vec<&str> = e.channels.iter().map(|c| c.name.as_str()).collect();
    // General first, then topics in creation order; a topic_edit renames.
    assert_eq!(names, ["general", "Books", "Trips 2024"]);
    let ids: Vec<&str> = e.channels.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(ids, ["general", "3", "4"]);
}

#[test]
fn messages_follow_their_reply_chain_into_topics() {
    let e = forum();
    let ids = |i: usize| -> Vec<&str> {
        e.channels[i]
            .messages
            .iter()
            .filter(|m| m.kind == MessageKind::Normal)
            .map(|m| m.id.as_str())
            .collect()
    };
    assert_eq!(ids(0), ["2", "12", "13", "14", "16", "18"]);
    assert_eq!(ids(1), ["5", "6", "15"]);
    assert_eq!(ids(2), ["7", "8", "9"]);
}

#[test]
fn content_becomes_pollis_text() {
    let e = forum();
    let msg = |id: &str| {
        e.channels
            .iter()
            .flat_map(|c| &c.messages)
            .find(|m| m.id == id)
            .unwrap_or_else(|| panic!("message {id}"))
    };
    assert_eq!(msg("2").content, "Welcome \\*everyone\\*");
    assert_eq!(msg("5").content, "**Reading** this week");
    assert_eq!(msg("6").content, "Same, see https://example.com/a_b");
    assert_eq!(msg("6").edited_at.as_deref(), Some("1709287560"));
    assert_eq!(msg("6").reply_to.as_deref(), Some("5"));
    assert_eq!(msg("8").content, "Poll: Where to?\n- Coast (2)\n- Hills (1)\n3 voters");
    assert!(msg("8").pinned, "pinned by the pin_message service message");
    assert!(!msg("9").pinned);
    assert_eq!(msg("9").content, "Location: Cove (50.1, -5.5)");
    assert_eq!(msg("12").content, "Forwarded from Travel News\nTrains run late on Sunday");
    // A still sticker is its picture; an animated one its emoji.
    assert_eq!(msg("13").content, "");
    assert_eq!(msg("13").attachments.len(), 1);
    assert_eq!(msg("14").content, "🎉");
    assert!(msg("14").attachments.is_empty());
    assert_eq!(msg("18").content, "Contact: Eve, +15550100\nvia @gif");
    assert_eq!(msg("5").reactions.len(), 1);
    assert_eq!(msg("5").reactions[0].emoji, "👍");
    assert_eq!(msg("5").reactions[0].count, 2);
    assert_eq!(msg("5").sent_at_ms, 1_709_287_200_000);
    assert_eq!(msg("5").author_id, "1002");
    assert_eq!(e.people["1002"].display_name(), "Ben");
}

#[test]
fn files_present_missing_and_outside() {
    let e = forum();
    let msg = |id: &str| e.channels.iter().flat_map(|c| &c.messages).find(|m| m.id == id).unwrap();
    let photo = &msg("5").attachments[0];
    assert!(matches!(&photo.media, Media::Local(p) if p.is_file()));
    assert_eq!(photo.size_bytes, 1234);
    let notes = &msg("15").attachments[0];
    assert_eq!(notes.file_name, "notes.txt");
    assert!(matches!(&notes.media, Media::Local(p) if p.is_file()));
    // Over the size limit: listed as missing, under its own name.
    let pdf = &msg("7").attachments[0];
    assert_eq!(pdf.file_name, "itinerary.pdf");
    assert!(matches!(&pdf.media, Media::Local(p) if !p.exists()));
    // A path climbing out of the export is never followed.
    let odd = &msg("16").attachments[0];
    assert!(matches!(&odd.media, Media::Local(p) if !p.exists() && p.starts_with(fixture("telegram-forum"))));
    assert!(e.warnings.iter().any(|w| w.contains("File exceeds maximum size")), "{:?}", e.warnings);
    assert!(e.warnings.iter().any(|w| w.contains("outside the export folder")));
    assert!(e.warnings.iter().any(|w| w.contains("2 message(s) could not be read")), "{:?}", e.warnings);
}

#[test]
fn the_plan_creates_one_channel_per_topic_and_imports_history() {
    let p = plan(&forum(), &ImportOptions::default());
    assert_eq!(p.source, SourceKind::Telegram);
    assert_eq!(p.group.name, "Night Owls");
    assert!(p.categories.is_empty());
    let names: Vec<&str> = p.channels.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, ["general", "Books", "Trips 2024"]);
    assert!(p.channels.iter().all(|c| c.kind == TargetKind::Text));
    assert_eq!(p.totals.messages, 12);
    assert_eq!(p.totals.system_messages, 6);
    assert_eq!(p.totals.media_missing, 2);
    assert!(p.notes.contains(&Note::NoEmails));
    assert!(p.notes.iter().any(|n| matches!(n, Note::HistoryImportable { messages: 12, .. })));
    assert!(!p.notes.iter().any(|n| matches!(n, Note::NoSnapshot | Note::NoWorkspaceSnapshot)));
    let ada = p.people.iter().find(|x| x.username == "Ada").unwrap();
    assert_eq!(ada.messages, 6);
    // Dee only joined: not a poster, so not on the people list.
    assert!(!p.people.iter().any(|x| x.username == "Dee"));
    let text = report::render(&p);
    assert!(text.contains("can be imported as unclaimed messages"), "{text}");
}

#[test]
fn a_group_without_topics_is_one_channel() {
    let e = read_export(SourceKind::Telegram, &fixture("telegram-plain").join("result.json")).expect("reads the file itself");
    assert_eq!(e.channels.len(), 1);
    assert_eq!(e.channels[0].name, "general");
    assert_eq!(e.channels[0].messages.len(), 3);
    // A deleted account has no name: named from its id.
    assert_eq!(e.people["1009"].display_name(), "Telegram user 1009");
    let photo = &e.channels[0].messages[1].attachments[0];
    assert_eq!(photo.file_name, "photo in message 101");
    assert!(e.warnings.iter().any(|w| w.contains("File not included")));
}

#[test]
fn other_chats_and_files_are_refused() {
    let dir = std::env::temp_dir().join(format!("pollis-tg-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let write = |body: &str| {
        let f = dir.join("result.json");
        std::fs::write(&f, body).unwrap();
        read_export(SourceKind::Telegram, &f)
    };
    let err = write(r#"{"name":"News","type":"public_channel","id":1,"messages":[]}"#).unwrap_err();
    assert!(err.to_string().contains("public channel"), "{err}");
    let err = write(r#"{"name":"Bob","type":"personal_chat","id":2,"messages":[]}"#).unwrap_err();
    assert!(err.to_string().contains("personal chat"), "{err}");
    let err = write(r#"{"about":"x","chats":{"about":"y","list":[]}}"#).unwrap_err();
    assert!(err.to_string().contains("whole-account"), "{err}");
    assert!(write("not json").is_err());
    assert!(write(r#"{"messages":[]}"#).is_err());
    // An empty folder has no result.json.
    let empty = dir.join("empty");
    std::fs::create_dir_all(&empty).unwrap();
    assert!(read_export(SourceKind::Telegram, &empty).is_err());
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_large_export_streams() {
    // 50 000 messages (about 10 MB of JSON) read message by message.
    let dir = std::env::temp_dir().join(format!("pollis-tg-big-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut body = String::from(r#"{"name":"Big","type":"private_supergroup","id":9,"messages":["#);
    for i in 0..50_000u64 {
        if i > 0 {
            body.push(',');
        }
        body.push_str(&format!(
            r#"{{"id":{},"type":"message","date_unixtime":"{}","from":"P{}","from_id":"user{}","text":"message number {} with some words in it","text_entities":[{{"type":"plain","text":"message number {} with some words in it"}}]}}"#,
            i + 1,
            1_700_000_000 + i,
            i % 40,
            i % 40,
            i,
            i
        ));
    }
    body.push_str("]}");
    std::fs::write(dir.join("result.json"), &body).unwrap();
    let e = read_export(SourceKind::Telegram, &dir).unwrap();
    assert_eq!(e.channels[0].messages.len(), 50_000);
    assert_eq!(e.people.len(), 40);
    std::fs::remove_dir_all(&dir).ok();
}
