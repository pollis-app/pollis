# Store listing — App Store + Google Play

Everything the owner needs to fill in App Store Connect and the Play Console for the Pollis
mobile app (`mobile/`, iOS bundle id `com.pollis.ios`, Android package `com.pollis.mobile`). Compliance-questionnaire drafts
(privacy manifest, export analysis, Data-safety reasoning) live in
`docs/mobile-compliance-answers.md`; this file is the listing copy plus the answers in
fill-the-form order, and repeats a compliance answer only where a store form asks for it.

**Publisher context:** published by **Pollis Inc.** Developer accounts are both `dan@pollis.com`: **Apple** team `8JT3WH45NZ` (since 2026-10-28; the earlier personal team `9JF7WWYMU2` under `dankral01@gmail.com` is retired, its never-approved app record renamed "Pollis Retired" and still holding `com.pollis.mobile`), and **Google Play**. The public support contact on both listings is `support@pollis.com`, and the seller name shown on both stores is Pollis Inc.

---

## 0. App record identifiers (App Store Connect → My Apps → +)

Fill these once, when the app record is created. Chosen 2026-08-22.

| Field | Value | Note |
|---|---|---|
| Platform | iOS | The universal binary covers iPad; there is no separate iPad record. |
| Name | `Pollis` | Globally unique across the App Store — this form is where a clash surfaces. |
| Primary language | English (U.S.) | |
| Bundle ID | `com.pollis.ios` | Registered on the Pollis Inc. team (dan@pollis.com) 2026-10-28. `com.pollis.mobile` stays held by the retired personal team, so iOS cannot use it. |
| **SKU** | `com.pollis.ios` | **Permanent — cannot be changed after creation.** Internal only: never shown to users or reviewers, appears in sales/financial reports. Only has to be unique within the account, so it mirrors the bundle ID rather than inventing a second identifier to remember. |

`ascAppId` appears under App Information once the record exists; it is what any
later `eas submit` / Transporter automation would need.

## 1. Copy

### App name

**Pollis** — both stores. (App Store name limit 30; Play title limit 30. Leave the descriptor to
the subtitle/short description rather than keyword-stuffing the name.)

### App Store subtitle (30 chars max)

> `End-to-end encrypted messaging`

Exactly 30 characters.

### Play short description (80 chars max)

> `Private, end-to-end encrypted messaging. Only your devices can read your keys.`

78 characters.

### Full description (both stores; App Store limit 4000, Play limit 4000)

> Pollis is a private messenger for teams, friends and communities: group channels and direct
> messages, encrypted on your device with MLS, the IETF standard for secure group messaging
> (RFC 9420).
>
> Your messages and files are encrypted before they leave your device. Our servers can't read
> either, and that's guaranteed by the protocol, not by a policy.
>
> WHAT YOU GET
> • Groups with channels, plus direct messages
> • Encryption on every message and file, always on, with no special mode to switch on
> • Post-quantum protection (ML-KEM and ML-DSA) on top of MLS
> • Your phone and your computer together: add a device by scanning a QR code
> • Notifications built on your phone: the push we send never says what was written, by whom or where
> • Safety numbers to confirm who you're talking to, backed by a public transparency log
>
> WHAT YOU DON'T GET
> • Ads, tracking or analytics. The source code is public, so you can check
> • A phone number requirement. Sign in with your email and a one-time code
> • Anyone reading your messages, including us
>
> Our privacy policy, security whitepaper, subprocessor list and source code are all public at
> https://pollis.com

(Play allows the same text; drop the bullets' `•` for `-` if the console complains about
formatting. No emoji, no em dashes, no "#1", no store-badge language.)

### App Store keywords (100 chars max, comma-separated)

> `encrypted,messenger,private,secure,chat,e2ee,mls,privacy,group,team,dm,message,channels`

87 characters. Do not add competitor trademarks (signal/telegram/whatsapp): grounds for
rejection under 2.3.7.

### App Store promotional text (170 chars max, editable without review)

> `End-to-end encrypted groups and DMs. No ads, no tracking, no phone number.`

### Category

- **App Store:** primary **Social Networking**; secondary **Utilities** (optional, or leave
  empty).
- **Play:** category **Communication** (Play has no "Social Networking"; Communication is where
  Signal/Telegram/WhatsApp sit), tags "messaging".

### URLs

| Field | Value |
|---|---|
| Marketing URL | `https://pollis.com` |
| Support URL | `https://pollis.com/faq.html` (support contact: `support@pollis.com`) |
| Privacy Policy URL (both stores) | `https://pollis.com/privacy.html` |
| Terms of Service / EULA | `https://pollis.com/terms.html` (App Store: leave "standard Apple EULA" selected unless you want the custom one; Play: enter the URL) |
| Play account-deletion URL (required — Play asks for a web resource describing deletion) | `https://pollis.com/privacy.html#deletion` |
| Copyright (App Store field) | `© 2026 Pollis Inc.` |

---

## 2. Age rating

Position (from `docs/mobile-compliance-answers.md` §4): Pollis is an **unmoderated, E2EE
communication app**. The operator cannot read content and therefore cannot moderate it. Answer
every questionnaire truthfully on that basis and accept whatever tier results — do **not** claim
moderation the product cannot perform.

**App Store Connect:**
- All app-supplied content categories (violence, sexual content, profanity, horror, gambling,
  alcohol/drugs, contests): **None** — the app ships no such content of its own.
- Unrestricted web access: **No** (there is no in-app browser).
- Made for Kids: **No.**
- User-generated content / communication features: **Yes — users can communicate and share
  content, and it is not moderated** (E2EE). Declare the safety controls that exist: block user,
  and safety-number verification.
- **Actual result (set 2026-10-02):** the honest answers above computed **4+** — Apple's revised
  questionnaire records messaging/UGC as descriptors without raising the tier. The owner set
  `ageRatingOverrideV2 = THIRTEEN_PLUS` (**13+**, the minimum the owner will accept), since an
  unmoderated chat app at 4+ is the profile App Review bounces. Comparable apps: Telegram and
  Discord 17+, Signal and WhatsApp 12+/13+. The questionnaire answers stay honest; the override
  only raises the tier, never lowers it.

**Google Play (IARC questionnaire):**
- Users interact: **Yes.** Users can exchange content that is not moderated: **Yes.**
- Shares location: **No.** Digital purchases: **No** (nothing is sold in-app today).
- No app-supplied violence/sexual/gambling content.
- Expected result: IARC typically emits **Everyone / PEGI 3 with the "Users Interact"
  interactive element** for messengers answered this way (that is what Signal and WhatsApp
  carry); some regions may compute Teen. Accept the computed set.

---

## 3. App Privacy nutrition label (App Store Connect → App Privacy)

Must match `mobile/PrivacyInfo.xcprivacy` / `app.json` `privacyManifests` exactly — Apple
cross-checks the manifest against the label. Declared there: Email Address, User ID, Name; no
tracking.

**Do you collect data from this app? → Yes.**

| Label item | Answer | Detail |
|---|---|---|
| Contact Info → Email Address | **Collected** | Linked to identity: **Yes**. Used for tracking: **No**. Purpose: **App Functionality** (sign-in identifier, OTP delivery). |
| Contact Info → Name | **Collected** | Optional display name. Linked: **Yes**. Tracking: **No**. Purpose: **App Functionality**. |
| Identifiers → User ID | **Collected** | Username/handle + app-generated account and device ids (device ids are covered here, matching the manifest — no separate Device ID declaration). Linked: **Yes**. Tracking: **No**. Purpose: **App Functionality**. |
| Everything else (location, contacts, messages*, photos*, health, financial, browsing/search history, purchases, diagnostics, advertising data, "Other") | **Not collected** | No analytics/crash/ads SDK exists in the app. |

\* **Judgment call, stated openly:** Apple defines "collected" as transmitted off-device *and
accessible to the developer*. Message content and attachments are E2EE ciphertext the developer
cannot access, so they are **not declared** — the same posture Signal takes for message bodies.
Keep this consistent with the privacy manifest (which also omits them). If App Review pushes
back, the fallback is to declare Messages/Photos as collected, linked, App-Functionality-only,
and note E2EE in the review notes.

**Tracking section:** "Do you or your third-party partners use data for tracking?" → **No.**
(`NSPrivacyTracking=false`, no tracking domains, no ATT prompt needed.)

**Also required by App Review (separate from the label):** in-app **account deletion** — shipped
on mobile under Account → Security (see §8.1), which satisfies Apple 5.1.1(v) and Play's
account-deletion policy.

---

## 4. Play Data safety form (Play Console → App content → Data safety)

Full reasoning in `docs/mobile-compliance-answers.md` §3. Form answers:

- Does your app collect or share required user data types? → **Collects: Yes. Shares: No.**
  (Turso, Cloudflare, Resend, Expo/APNs/FCM, and the LiveKit host are service providers acting
  on the developer's behalf — that is "collection", not "sharing", under Play's definitions.)
- Is all user data encrypted in transit? → **Yes** (TLS everywhere; message content additionally
  E2EE).
- Do you provide a way for users to request data deletion? → **Yes** — in-app account deletion
  (Account → Security on mobile) plus
  `https://pollis.com/privacy.html#deletion`.

Per-type declarations (each: **collected**, **not shared**, **not processed ephemerally**,
**required** unless noted, purpose **App functionality** — plus **Account management** for email
and user IDs; none used for ads/marketing):

| Play data type | Collected | Notes |
|---|---|---|
| Personal info → Email address | Yes | Required sign-in identifier. |
| Personal info → User IDs | Yes | Username + account/device ids. |
| Personal info → Name | Yes (optional) | Display name; user can decline (leave empty). |
| Messages → In-app messages | Yes | Transmitted as **E2EE ciphertext**; developer cannot read. Play counts "transmitted off device" as collected, so declare it — do not claim it is not transmitted. |
| Photos and videos / Files and docs | Yes | Only media the user deliberately sends; E2EE blobs. |
| Device or other IDs | Yes | Push token + app-generated device id (content-free push). |
| Location, Contacts, Calendar, Financial info, Health & fitness, Web browsing history, Search history, Installed apps, Audio (as a collected category), App activity/diagnostics (analytics) | **No** | No such collection; no analytics/crash SDK. |

---

## 5. Export compliance (encryption)

Engineering reading, not legal advice. The facts, the store state and the open decisions are in
`docs/mobile-compliance-answers.md` §2, which is the source of truth. Pollis Inc. is the exporter of record.

- **Does the app use encryption? YES.** It uses standard, published algorithms only:
  - MLS (RFC 9420): X-Wing (ML-KEM-768 + X25519), ChaCha20-Poly1305, SHA-384/HKDF, ML-DSA-44;
  - AES-256-GCM for attachments, plus Ed25519;
  - TLS 1.3 with hybrid X25519MLKEM768, and HTTP/3 over QUIC;
  - SQLCipher at rest (CommonCrypto on iOS, RustCrypto on Android; no OpenSSL).

  Nothing is proprietary or non-standard.
- **Apple's `ITSAppUsesNonExemptEncryption`: `NO` (false)**, set in `mobile/app.json`. Every
  build records it, and there is no Encryption Documentation on the record. The key asks about
  Apple's *documentation* exemption, not the EAR. Standard algorithms, no proprietary crypto and
  no French distribution need no uploaded documentation. It flips to `true` plus an
  `ITSEncryptionExportComplianceCode` only when France is added (mobile-compliance-answers §2.4).
- **Classification:** mass-market software using standard crypto, self-classified as
  **ECCN 5D992.c** under the **Cryptography Note (Note 3 to Category 5, Part 2)**: generally
  available to the public, installed by the user without supplier support, standard crypto.
  Exportable under **License Exception ENC, EAR §740.17(b)(1)**. Note 4 ("crypto is ancillary to
  the primary function") does **not** fit a messenger whose core feature is encryption. No CCATS
  and no encryption registration are needed for this route.
- **US BIS annual self-classification report: Needs Dan's decision** (mobile-compliance-answers
  §2.5 item 1). BIS's 2021 rule (86 FR 16482) narrowed which mass-market items need it. If it is
  filed, it is the CSV of Supplement No. 8 to EAR Part 742 (product name, ECCN 5D992.c,
  authorization type, item description, manufacturer). It goes to **`crypt@bis.doc.gov`** and
  **`enc@nsa.gov`** by **February 1**, and covers items first exported in the prior calendar year.
- **France:** France additionally requires a **declaration to ANSSI** for supplying or importing
  means of cryptology (Law 2004-575 Arts. 29–30 / décret 2007-663). App Store Connect asks
  whether the app will be available in France and whether the declaration has been made. iOS
  excludes France until the declaration is filed. Play production is available in France; that
  is open as mobile-compliance-answers §2.5 item 2.
- Keep the self-classification record (and any ANSSI receipt) to hand for Apple/Google if asked.

---

## 6. Google Play — new personal developer account requirements

**Account (2026-10-02):** the Play developer account is a personal developer account under
**`dan@pollis.com`**. The upload keystore (`~/.pollis/pollis-upload.jks`) is not tied to any
account; Play App Signing enrolls it at the first upload.

Personal (non-organization) Play developer accounts created after 13 Nov 2023 must, before
production access is granted:

- Run a **closed test with at least 12 testers** (Google reduced this from the original 20
  during 2025) who have been **opted in continuously for the last 14 days** before applying for
  production.
- Complete identity/device verification on the account.

Practical plan: create the closed track, enroll 12+ real humans (email-list track), keep them
opted in for 14+ days of actual use, then apply for production and answer Google's
"about your test" questionnaire. Verify the current numbers in the Play Console at submission
time — Google has changed them once already.

Apple has no equivalent gate; TestFlight is optional but recommended before review.

---

## 7. Screenshots

### Required sizes

**App Store (per-locale, up to 10 each):**

| Device class | Size (portrait) | Required? |
|---|---|---|
| iPhone 6.9" (16/17 Pro Max class) | **1320 × 2868** (or 1290 × 2796) | **Yes** — the one mandatory iPhone set; Apple scales it down for smaller devices. |
| iPhone 6.5" (legacy 6.5"/6.7" devices) | 1242 × 2688 or 1284 × 2778 | Optional if the 6.9" set is provided; upload only if you want pixel-perfect framing on older phones. |
| iPad 13" | **2064 × 2752** (or 2048 × 2732) | **Yes — required while `mobile/app.json` keeps `ios.supportsTablet: true`.** (Alternative: set `supportsTablet: false` and skip iPad entirely; the app is phone-designed, so consider this seriously.) |

PNG or JPEG, no alpha. The app is portrait-locked on iPhone, so shoot portrait.

**Google Play:**

| Asset | Spec | Required? |
|---|---|---|
| Phone screenshots | 2–8, JPEG/24-bit PNG, 16:9 or 9:16, each side 320–3840 px (use 1080 × 1920 or larger) | **Yes** (min 2) |
| 7" tablet screenshots | up to 8, same constraints (≈1200 × 1920) | Required for the "designed for tablets" listing quality; skip only if not targeting tablets |
| 10" tablet screenshots | up to 8, same constraints (≈1600 × 2560) | Same as above |
| Feature graphic | **1024 × 500** JPEG/PNG | **Yes** |
| App icon | 512 × 512 32-bit PNG | **Yes** (also in the console, independent of the binary) |

### Shot list (5 screens)

Capture on a real device or simulator in the dark amber theme; no synthetic device frames
needed (both stores accept raw screens). Use obviously-fake conversation data — no real emails,
names, or codes.

1. **Groups tab** — the channel/group list. Caption: "Groups and channels, end-to-end
   encrypted."
2. **A channel conversation** — messages with reactions and the composer. Caption: "The server can't read your messages."
3. **Direct messages** — a DM thread. Caption: "Private DMs. No phone number required."
4. **Security screen** — device list + safety-number/key verification (the E2EE proof point;
   `mobile/app/self/security.tsx`). Caption: "Verify who you're talking to."
5. **Sign-in flow** — the email → one-time-code screen. Caption: "Sign in with an email and a
   one-time code. Only your devices can read your keys."

For iPad/tablet shots, reuse screens 1, 2, and 4 (iPad rotates freely per `app.json`, so
landscape is acceptable there).

---

## 8. Pre-submission blockers (recap)

Re-checked 2026-08-22 against the actual signed build. Four of the six are done;
do not re-litigate them from this list's old wording.

1. ~~**Mobile in-app account deletion UI**~~ — **DONE.** Account → Security carries the
   typed-DELETE full-screen confirm → `delete_account` + best-effort `wipe_local_data`
   → sign-out (App Store 5.1.1(v)).
2. ~~**`ITSAppUsesNonExemptEncryption`**~~ — **DONE.** `app.json` sets it `false` (France
   excluded); `true` was refused at upload (ITMS-90592) without an Encryption Documentation
   code. See §5 and mobile-compliance-answers §2.1.
3. **BIS annual report + ANSSI France declaration** — still outstanding. File (or restrict
   France) before release (§5). Operational, not code.
4. ~~**SystemBootTime / required-reason APIs**~~ — **DONE, and verified in the binary**
   rather than assumed. CocoaPods' privacy-manifest aggregation merges every pod's
   manifest into the app's at build time; the shipped `Pollis.app/PrivacyInfo.xcprivacy`
   declares:

   | API category | Reasons |
   |---|---|
   | FileTimestamp | `C617.1`, `0A2A.1`, `3B52.1` |
   | UserDefaults | `CA92.1` |
   | DiskSpace | `E174.1`, `85F4.1` |
   | SystemBootTime | `35F9.1` |

   plus `NSPrivacyTracking: false` and 3 collected-data types. Re-verify after any
   dependency change with:
   ```bash
   unzip -q build/export/Pollis.ipa -d /tmp/ipa
   plutil -p /tmp/ipa/Payload/Pollis.app/PrivacyInfo.xcprivacy
   ```
   ITMS-91053 is an automatic rejection, so check the binary, never the intent.
5. **Play closed-testing gate** — 12 testers / 14 days before production (§6). Android only.
6. ~~**EAS credentials**~~ — **DONE (#707).** EAS holds the APNs key (`DZB37YSPU7`) and the
   FCM v1 service account; `projectId` + `owner` are in `app.json`.

So the iOS-side remainder is **§3 (export paperwork)** and **screenshots (§7)** — everything
else on this list is satisfied.

---

## 9. App Review sign-in

Both stores require a working login for review, and Pollis signs in with an emailed one-time
code that a reviewer cannot receive. The DS therefore honours **`APP_REVIEW_LOGIN`**
(`<email>:<6 digits>`, Doppler `prd_prod`, synced like every DS secret): for that one address
the code is fixed and no email is sent. Throttle, expiry, single-use and the 6-guess lockout
are unchanged, and the fixed code signs in no other address (`pollis-delivery/src/otp.rs`
`ReviewLogin`, with tests). Read the live value with
`doppler secrets get APP_REVIEW_LOGIN -p pollis -c prd_prod --plain` — never commit it.

A new device on an account that already has an identity must enroll (sibling approval or
Secret Key). Apple and Google review on different devices, and a re-review may be on yet
another, so the review notes carry the account's **Secret Key** too. Generate it once by
signing in on a device you own, keeping the emergency kit, and leave that account free of any
real data.

**Review notes (both stores) — fill in the bracketed values:**

> Sign-in: tap "Continue", enter `[review email]`, then enter the code `[code]`. No email is
> sent to that address; the code is fixed for review.
> If the app asks to approve this new device, choose "Use my Secret Key instead" and enter
> `[Secret Key]`.
> Pollis is end-to-end encrypted messaging. To try it: create a group, open its channel, and
> send a message; or open Account → Security to see devices and account deletion, or a direct message's info → "You & <name>" for its safety number.
> To report or block: long-press any message from another person → Report, or open a person's
> profile → Report / Block User. Reports go to support@pollis.com and are reviewed within 24
> hours; abusive accounts are suspended.
> Voice/video calls are not part of the mobile app.

App Store Connect: App Review Information → Sign-in required → username = the review email,
password = the code, and the notes above. Play Console: App content → App access → "All or
some functionality is restricted" → add the same instructions.

Changing the code: update Doppler and run `delivery-deploy-prod` with `force_restart: true`
(a secret-only change does not restart the container), then update both stores' review notes.

## 10. App Review — Guideline 2.1 "Information Needed" (answered 2026-10)

Apple asked a new developer account for a screen recording plus five answers, to go in the
Resolution Center reply AND in App Review Information → Notes. Keep these current; they are
reused on every submission.

**1. Screen recording** (physical iPhone, latest iOS, starting from launch). Record from a
TestFlight build, in this order: launch → Sign in (email + code; the terms line is visible) →
PIN → Secret Key screen → create a group (optionally with #General) → send a message → a
second account's message: long-press → Report → pick a reason → Report and block → their
profile shows Unblock → Account → Security → Delete account (show the confirm screen; cancel or
complete on a throwaway account). There is no paid content.

**2. Purpose and audience.** Pollis is an end-to-end encrypted group messenger, organised like
Slack (groups with channels, plus direct messages), for people and small teams who want group
chat where the service operator cannot read their messages. It uses the MLS standard (RFC
9420) with post-quantum signatures, so messages and attachments are encrypted on the device and our servers store them only as ciphertext. The value: team-style chat with the privacy
of Signal, with public source code, no ads, tracking or data sale.

**3. Setup and main features.** Sign in with the review account below (email + fixed code; no
email is sent). If asked to approve a new device, choose "Use my Secret Key instead" and enter the key
in the notes. Then: Groups → Create Group → open a channel → send a message; DMs → New
message; Account → search, Preferences / Security (devices, export, account
deletion); a DM's info → "You & <name>" (safety numbers). Report: long-press another person's message → Report, or their profile → Report;
Block from the same places. Nothing else (sample files, hardware) is needed.

**4. External services** (none sees the content of messages sent in Pollis):
- Our own Discord relay (on Cloudflare Workers) with Discord's API — used only when a group admin moves a Discord server into Pollis, or a member connects their Discord account: it reads the server's messages from Discord and encrypts them for the group.
- Turso (libSQL) — database for account metadata and encrypted message envelopes.
- Our own Delivery Service (pollis-delivery, on Cloudflare Containers) — the server the
  app talks to for all account and message data; routes encrypted messages, checks device signatures, and issues the short-lived links the app uses to fetch encrypted attachments from R2.
- Cloudflare R2 — storage for encrypted attachments.
- Resend — sends the one-time sign-in codes by email.
- LiveKit — realtime "new message" signalling (data only; no audio or video on mobile).
- Expo Push Service with Apple Push Notification service and Firebase Cloud Messaging —
  content-free "New message" notifications.
No AI services, no payment processors, no analytics or advertising SDKs.

**5. Regional differences.** None. The app works the same in every region where it is
offered. (Encryption export compliance is declared in App Store Connect.)

**6. Regulated industry / third-party material.** Not applicable: Pollis is not in a regulated
industry and includes no protected third-party content. It uses standard encryption, declared
via ITSAppUsesNonExemptEncryption = NO (mass-market 5D992.c; the app is not offered in France), the answer `docs/mobile-compliance-answers.md` §2.1 records.

