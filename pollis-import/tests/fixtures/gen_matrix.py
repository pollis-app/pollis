#!/usr/bin/env python3
"""Writes tests/fixtures/matrix: two Element room exports of one space.

Events are in the shape Element's exporter writes them (JSONExport.ts calls
MatrixEvent.getEffectiveEvent(), so a decrypted event appears as the plain
event it was; an edited message already carries its latest text, with the
edit bundled under unsigned["m.relations"]["m.replace"]).

- "Element - Tavern - Chat Export - ….json": the export without attachments.
  Members with display names, power levels, an invite-only room, formatted
  bodies, a reply with its fallback, an emote, an edit bundled by the server
  and one sent as its own m.replace event (plus one by someone else, which
  must be ignored), a thread with a fallback reply and a real one, reactions
  (one redacted), a poll, a pinned message, a redacted message, a message the
  exporting device could not decrypt (both shapes), literal formatting
  characters, and state notices.
- "Element - Quests - Chat Export - …/": what the ZIP unpacks to: export.json
  plus images/, files/ and stickers/ named by the event id with
  non-alphanumerics stripped. One image is not in it (the export's size limit
  was reached). The test zips this folder under the same prefix Element uses.

Run from pollis-import/: python3 tests/fixtures/gen_matrix.py
"""

import json
import os
import shutil

HERE = os.path.dirname(os.path.abspath(__file__))
OUT = os.path.join(HERE, "matrix")
PNG = os.path.join(HERE, "dragons-den", "emoji", "700.png")

ASH, BO, CAROL = "@ash:example.org", "@bo:matrix.org", "@carol:example.org"
T0 = 1_764_000_000_000


def ev(room, n, sender, kind, content, ts=None, **extra):
    e = {
        "type": kind,
        "sender": sender,
        "content": content,
        "origin_server_ts": ts if ts is not None else T0 + n * 60_000,
        "unsigned": extra.pop("unsigned", {"age": 1000}),
        "event_id": eid(room, n),
        "room_id": room,
    }
    e.update(extra)
    return e


def eid(room, n):
    # Room v4+ event ids: "$" + 43 URL-safe base64 characters.
    tag = room[1:].split(":")[0]
    body = f"{tag}{n:03d}-x_" + "A" * 43
    return "$" + body[:43]


def safe(event_id):
    return "".join(c for c in event_id if c.isalnum())


def member(room, n, who, name, membership="join"):
    return ev(room, n, who, "m.room.member", {"membership": membership, "displayname": name}, state_key=who)


def tavern():
    r = "!tavern:example.org"
    E = []
    E.append(ev(r, 1, ASH, "m.room.create", {"room_version": "10", "creator": ASH}, state_key=""))
    E.append(member(r, 2, ASH, "Ash"))
    E.append(member(r, 3, BO, "Bo"))
    E.append(member(r, 4, CAROL, "Carol"))
    E.append(ev(r, 5, ASH, "m.room.join_rules", {"join_rule": "invite"}, state_key=""))
    E.append(ev(r, 6, ASH, "m.room.power_levels", {"users": {ASH: 100, BO: 50}, "users_default": 0}, state_key=""))
    E.append(ev(r, 7, ASH, "m.room.encryption", {"algorithm": "m.megolm.v1.aes-sha2"}, state_key=""))
    # 8: edited; Element writes the latest text, the server bundles the edit.
    E.append(ev(r, 8, ASH, "m.room.message", {
        "msgtype": "m.text",
        "body": "Welcome to the **tavern**, friends",
        "format": "org.matrix.custom.html",
        "formatted_body": "Welcome to the <strong>tavern</strong>, friends",
    }, unsigned={"m.relations": {"m.replace": {
        "event_id": eid(r, 30), "origin_server_ts": T0 + 30 * 60_000, "sender": ASH}}}))
    # 9: a reply, with the fallback in both bodies.
    E.append(ev(r, 9, BO, "m.room.message", {
        "msgtype": "m.text",
        "body": f"> <{ASH}> Welcome to the **tavern**, friends\n\nThanks Ash!",
        "format": "org.matrix.custom.html",
        "formatted_body": f"<mx-reply><blockquote><a href=\"https://matrix.to/#/!tavern:example.org/{eid(r, 8)}\">In reply to</a> <a href=\"https://matrix.to/#/{ASH}\">{ASH}</a><br>Welcome</blockquote></mx-reply>Thanks <a href=\"https://matrix.to/#/{ASH}\">Ash</a>!",
        "m.relates_to": {"m.in_reply_to": {"event_id": eid(r, 8)}},
        "m.mentions": {"user_ids": [ASH]},
    }))
    E.append(ev(r, 10, CAROL, "m.room.message", {"msgtype": "m.emote", "body": "waves at everyone"}))
    # 11: the exporting device never had the keys.
    E.append(ev(r, 11, CAROL, "m.room.encrypted", {
        "algorithm": "m.megolm.v1.aes-sha2", "ciphertext": "AwgAEpABx", "device_id": "CAROLDEV",
        "sender_key": "k", "session_id": "s"}))
    # 12: the same, as matrix-js-sdk renders a failed decryption.
    E.append(ev(r, 12, CAROL, "m.room.message", {"msgtype": "m.bad.encrypted", "body": "** Unable to decrypt: DecryptionError: unknown session **"}))
    # 13: redacted later (14 removes it); Element keeps the empty shell.
    E.append(ev(r, 13, BO, "m.room.message", {}, unsigned={"redacted_because": {"type": "m.room.redaction", "sender": BO, "redacts": eid(r, 13)}}))
    E.append(ev(r, 14, BO, "m.room.redaction", {"redacts": eid(r, 13)}, redacts=eid(r, 13)))
    # 15 then its edit 16 (by Bo) and a forged one 17 (by Carol, ignored).
    E.append(ev(r, 15, BO, "m.room.message", {"msgtype": "m.text", "body": "typo mesage"}))
    E.append(ev(r, 16, BO, "m.room.message", {
        "msgtype": "m.text", "body": " * typo message",
        "m.new_content": {"msgtype": "m.text", "body": "typo message"},
        "m.relates_to": {"rel_type": "m.replace", "event_id": eid(r, 15)}}))
    E.append(ev(r, 17, CAROL, "m.room.message", {
        "msgtype": "m.text", "body": " * hijacked",
        "m.new_content": {"msgtype": "m.text", "body": "hijacked"},
        "m.relates_to": {"rel_type": "m.replace", "event_id": eid(r, 15)}}))
    # 18: a thread root; 19 a reply in it (fallback only); 20 a real reply in it to 19.
    E.append(ev(r, 18, ASH, "m.room.message", {"msgtype": "m.text", "body": "Who brings snacks?"}))
    E.append(ev(r, 19, CAROL, "m.room.message", {"msgtype": "m.text", "body": "Me!", "m.relates_to": {
        "rel_type": "m.thread", "event_id": eid(r, 18), "is_falling_back": True,
        "m.in_reply_to": {"event_id": eid(r, 18)}}}))
    E.append(ev(r, 20, BO, "m.room.message", {"msgtype": "m.text", "body": "Bring dice too", "m.relates_to": {
        "rel_type": "m.thread", "event_id": eid(r, 18), "is_falling_back": False,
        "m.in_reply_to": {"event_id": eid(r, 19)}}}))
    # Reactions on 8: Bo and Carol 👍 (Carol twice counts once), Carol 🎉, Ash 😂 then removed.
    rel = lambda key: {"m.relates_to": {"rel_type": "m.annotation", "event_id": eid(r, 8), "key": key}}
    E.append(ev(r, 21, BO, "m.reaction", rel("👍")))
    E.append(ev(r, 22, CAROL, "m.reaction", rel("👍")))
    E.append(ev(r, 23, CAROL, "m.reaction", rel("👍")))
    E.append(ev(r, 24, CAROL, "m.reaction", rel("🎉")))
    E.append(ev(r, 25, ASH, "m.reaction", rel("😂")))
    E.append(ev(r, 26, ASH, "m.room.redaction", {"redacts": eid(r, 25)}, redacts=eid(r, 25)))
    E.append(ev(r, 27, ASH, "org.matrix.msc3381.poll.start", {
        "org.matrix.msc3381.poll.start": {
            "kind": "org.matrix.msc3381.poll.disclosed", "max_selections": 1,
            "question": {"org.matrix.msc1767.text": "Next session?"},
            "answers": [{"id": "a", "org.matrix.msc1767.text": "Friday"}, {"id": "b", "org.matrix.msc1767.text": "Saturday"}]},
        "org.matrix.msc1767.text": "Next session?\n1. Friday\n2. Saturday"}))
    E.append(ev(r, 28, ASH, "m.room.pinned_events", {"pinned": [eid(r, 8)]}, state_key=""))
    E.append(ev(r, 29, BO, "m.room.message", {"msgtype": "m.text", "body": "2*3 = 6, snake_case and ~tilde~"}))
    return {
        "room_name": "Tavern",
        "room_creator": "Ash",
        "topic": "Where the party gathers",
        "export_date": "30 Nov 2026",
        "exported_by": "Ash",
        "messages": E,
    }


def quests():
    r = "!quests:example.org"
    E = []
    E.append(member(r, 1, ASH, "Ash"))
    E.append(member(r, 2, BO, "Bo"))
    E.append(member(r, 3, "@dax_telegram_42:t2bot.io", "Dax (Telegram)"))
    E.append(member(r, 4, CAROL, "Carol", membership="leave"))
    E.append(ev(r, 5, ASH, "m.room.message", {
        "msgtype": "m.image", "body": "map.png",
        "info": {"mimetype": "image/png", "size": os.path.getsize(PNG), "w": 4, "h": 4},
        "file": {"url": "mxc://example.org/map", "key": {}, "iv": "", "hashes": {}, "v": "v2"}}))
    E.append(ev(r, 6, BO, "m.room.message", {
        "msgtype": "m.file", "body": "Notes from session 3", "filename": "notes.pdf",
        "format": "org.matrix.custom.html", "formatted_body": "Notes from <em>session 3</em>",
        "info": {"mimetype": "application/pdf", "size": 9}, "url": "mxc://matrix.org/notes"}))
    # 7: past the export's size limit, so not in the ZIP.
    E.append(ev(r, 7, ASH, "m.room.message", {
        "msgtype": "m.image", "body": "huge-dungeon.png",
        "info": {"mimetype": "image/png", "size": 900_000_000}, "url": "mxc://example.org/huge"}))
    E.append(ev(r, 8, "@dax_telegram_42:t2bot.io", "m.sticker", {
        "body": "a happy dragon", "info": {"mimetype": "image/png", "size": os.path.getsize(PNG)},
        "url": "mxc://t2bot.io/sticker"}))
    E.append(ev(r, 9, "@dax_telegram_42:t2bot.io", "m.room.message", {
        "msgtype": "m.text", "body": "hello from the bridge",
        "format": "org.matrix.custom.html",
        "formatted_body": "<p>hello from <b>the bridge</b></p><ul><li>one</li><li>two</li></ul><pre><code class=\"language-python\">print(\"*hi*\")\n</code></pre>"}))
    E.append(ev(r, 10, CAROL, "m.room.message", {"msgtype": "m.notice", "body": "Carol left the quest board"}))
    files = {
        f"images/{safe(eid(r, 5))}.png": open(PNG, "rb").read(),
        f"files/{safe(eid(r, 6))}.pdf": b"%PDF-1.4\n",
        f"stickers/{safe(eid(r, 8))}.png": open(PNG, "rb").read(),
    }
    doc = {
        "room_name": "Quests",
        "room_creator": "Ash",
        "topic": "",
        "export_date": "30 Nov 2026",
        "exported_by": "Ash",
        "messages": E,
    }
    return doc, files


def main():
    if os.path.isdir(OUT):
        shutil.rmtree(OUT)
    os.makedirs(OUT)
    with open(os.path.join(OUT, "Element - Tavern - Chat Export - 2026-11-30T10-00-00.000Z.json"), "w") as f:
        json.dump(tavern(), f, indent=2, ensure_ascii=False)
        f.write("\n")
    qdir = os.path.join(OUT, "Element - Quests - Chat Export - 2026-11-30T10-05-00.000Z")
    doc, files = quests()
    os.makedirs(qdir)
    with open(os.path.join(qdir, "export.json"), "w") as f:
        json.dump(doc, f, indent=2, ensure_ascii=False)
        f.write("\n")
    for rel, data in files.items():
        path = os.path.join(qdir, rel)
        os.makedirs(os.path.dirname(path), exist_ok=True)
        with open(path, "wb") as f:
            f.write(data)


if __name__ == "__main__":
    main()
