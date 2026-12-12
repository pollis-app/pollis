//! The planner over a Discord server's structure, as the relay passes it for a move's review
//! (#1180): `tests/fixtures/dragons-den/discord-guild.json`, a guild snapshot with positions,
//! empty categories, voice and stage channels, a forum, roles with permissions, per-channel
//! overwrites (one private channel) and members.

use std::path::Path;

use pollis_import::discord::snapshot::export_from_snapshot;
use pollis_import::model::Export;
use pollis_import::plan::{
    plan, ChannelNote, ExistingChannel, ImportOptions, Note, Permission, RoleTarget, TargetKind,
};
use pollis_import::report;

fn den() -> Export {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/dragons-den/discord-guild.json");
    export_from_snapshot(&std::fs::read(path).unwrap()).unwrap()
}

fn layout(p: &pollis_import::plan::ImportPlan) -> Vec<String> {
    p.channels
        .iter()
        .map(|c| {
            let kind = if c.kind == TargetKind::Voice { " (voice)" } else { "" };
            match &c.category {
                Some(k) => format!("{k} / {}{kind}", c.name),
                None => format!("{}{kind}", c.name),
            }
        })
        .collect()
}

#[test]
fn the_snapshot_supplies_order_categories_and_unexported_channels() {
    let export = den();
    assert!(export.has_snapshot);
    assert!(export.warnings.is_empty(), "{:?}", export.warnings);
    let p = plan(&export, &ImportOptions::default());
    assert_eq!(
        layout(&p),
        vec![
            "rules",
            "Text Channels / general",
            "Text Channels / looking-for-group",
            // Text-like channels before voice, as Discord draws a category.
            "Campaign / session-notes",
            "Campaign / lore",
            "Campaign / maps",
            "Campaign / gm-only",
            "Campaign / the-table (voice)",
            "Voice Channels / tavern (voice)",
            "Voice Channels / storytime (voice)",
            "Off-topic / memes",
            "Off-topic / 3-fan-art",
            // Same name as Text Channels' general: allowed in another category.
            "Off-topic / general",
        ]
    );
    let cats: Vec<_> = p.categories.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(cats, vec!["Text Channels", "Campaign", "Voice Channels", "Off-topic", "Archive"]);
    let by = |n: &str| p.channels.iter().find(|c| c.source_name == n).unwrap();
    assert!(matches!(by("rules").notes[0], ChannelNote::Announcement));
    assert!(matches!(by("lore").notes[0], ChannelNote::Forum));
    assert!(matches!(by("storytime").notes[0], ChannelNote::Stage));
    assert!(matches!(&by("<3-fan-art").notes[0], ChannelNote::Renamed { from } if from == "<3-fan-art"));
    assert_eq!(by("rules").description.as_deref(), Some("Read before your first session"));
    assert!(!p.notes.contains(&Note::NoSnapshot));
}

#[test]
fn overwrites_are_reported_and_a_private_channel_is_called_out() {
    let p = plan(&den(), &ImportOptions::default());
    let gm = p.channels.iter().find(|c| c.name == "gm-only").unwrap();
    assert!(gm.private);
    assert_eq!(gm.overwrites.len(), 2);
    assert_eq!(gm.overwrites[0].target, "@everyone");
    assert_eq!(gm.overwrites[0].deny, vec![Permission::View]);
    assert_eq!(gm.overwrites[1].target, "Dungeon Master");
    assert_eq!(gm.overwrites[1].allow, vec![Permission::View, Permission::SendMessages]);
    let memes = p.channels.iter().find(|c| c.name == "memes").unwrap();
    assert!(memes.overwrites[0].member);
    assert_eq!(memes.overwrites[0].target, "rob");
    assert!(!p.channels.iter().find(|c| c.name == "maps").unwrap().private, "a deny that is not view is not private");
    assert_eq!(p.totals.overwrites, 4);
    assert!(p.notes.contains(&Note::PrivateChannels { count: 1 }));
}

#[test]
fn roles_collapse_to_admin_and_member_and_every_role_is_reported() {
    let p = plan(&den(), &ImportOptions::default());
    assert!(p.permissions_known);
    let role = |n: &str| p.roles.iter().find(|r| r.name == n).unwrap();
    assert_eq!(role("Dungeon Master").maps_to, RoleTarget::Admin, "ADMINISTRATOR");
    assert_eq!(role("Moderator").maps_to, RoleTarget::Admin, "MANAGE_GUILD");
    assert_eq!(role("Players").maps_to, RoleTarget::Discarded);
    assert_eq!(role("Players").holders, 3);
    assert_eq!(role("Avrae").maps_to, RoleTarget::Bot);
    assert_eq!(role("@everyone").maps_to, RoleTarget::Member);
    assert!(p.notes.contains(&Note::RolesCollapsed { discarded: 2 }));

    let person = |n: &str| p.people.iter().find(|x| x.username == n).unwrap();
    assert!(person("dan").admin, "the owner");
    assert!(person("rob").admin, "a Moderator");
    assert!(!person("ashley").admin);
    // A member is on the invite plan whether or not they wrote.
    assert_eq!(person("kim").messages, 0);
    assert_eq!(person("kim").display_name, "Quiet Kim");
}

#[test]
fn a_rerun_against_the_result_creates_nothing() {
    let first = plan(&den(), &ImportOptions::default());
    let options = ImportOptions {
        existing_categories: first.categories.iter().map(|c| c.name.to_uppercase()).collect(),
        existing_channels: first
            .channels
            .iter()
            .map(|c| ExistingChannel { category: c.category.clone(), name: c.name.clone() })
            .collect(),
        existing_shortcodes: first.emoji.iter().filter_map(|e| e.shortcode.clone()).collect(),
        imported_emoji: first
            .emoji
            .iter()
            .filter_map(|e| Some((e.source_id.clone(), e.shortcode.clone()?)))
            .collect(),
        include_archived: false,
    };
    let again = plan(&den(), &options);
    assert_eq!(again.totals.to_create_categories, 0);
    assert_eq!(again.totals.to_create_channels, 0);
    assert_eq!(again.totals.to_upload_emoji, 0);
    // Kept names, not "nat20_3".
    let a: Vec<_> = first.emoji.iter().map(|e| e.shortcode.clone()).collect();
    let b: Vec<_> = again.emoji.iter().map(|e| e.shortcode.clone()).collect();
    assert_eq!(a, b);
}

#[test]
fn a_channel_matches_only_within_its_category() {
    let options = ImportOptions {
        existing_channels: vec![ExistingChannel { category: Some("text channels".into()), name: "GENERAL".into() }],
        ..ImportOptions::default()
    };
    let p = plan(&den(), &options);
    let generals: Vec<_> = p.channels.iter().filter(|c| c.name == "general").map(|c| c.exists).collect();
    assert_eq!(generals, vec![true, false]);
}

#[test]
fn the_invite_sheet_lists_people_not_bots() {
    let sheet = report::invite_sheet(&plan(&den(), &ImportOptions::default()));
    let lines: Vec<_> = sheet.lines().collect();
    assert_eq!(lines[0], "username,display_name,email,pollis_role,discord_roles,channels,messages");
    assert_eq!(lines.len(), 5);
    assert!(lines.iter().any(|l| l.starts_with("dan,DM Dan,,admin,")));
    assert!(!sheet.contains("Avrae"));
}

#[test]
fn the_plan_is_deterministic() {
    let a = serde_json::to_string(&plan(&den(), &ImportOptions::default())).unwrap();
    let b = serde_json::to_string(&plan(&den(), &ImportOptions::default())).unwrap();
    assert_eq!(a, b);
}

#[test]
fn every_planned_name_is_valid_for_pollis() {
    let p = plan(&den(), &ImportOptions::default());
    assert!(pollis_api::profile::is_valid_display_name(&p.group.name));
    for k in &p.categories {
        assert!(pollis_api::profile::is_valid_display_name(&k.name), "{}", k.name);
    }
    for c in &p.channels {
        assert!(pollis_api::profile::is_valid_display_name(&c.name), "{}", c.name);
    }
}
