import { joinList } from "../../i18n/list";
import { useEffect, useLayoutEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { View, Pressable, Platform, ScrollView, type TextInput } from "react-native";
import { Text } from "../Text";
import { useTranslation } from "react-i18next";
import { Icon } from "../icons";
import { Field, PressInPressable } from "../ui";
import { BotBadge } from "../BotBadge";
import { UserAvatar, avatarPoints } from "../UserAvatar";
import { fonts, layout, semantic, type as ty, r, typeSize } from "../../theme/tokens";
import {
  applyMention,
  mentionQueryAt,
  rankMentionCandidates,
  type MentionCandidate,
} from "../../lib/mentions";
import {
  applyShortcode,
  completedShortcodeAt,
  customShortcodeEntries,
  rankShortcodeEntries,
  resolveShortcode,
  shortcodeQueryAt,
  standardShortcodeEntries,
  type ShortcodeEntry,
} from "../../lib/emojiShortcodes";
import {
  applyCommand,
  commandKey,
  commandQueryAt,
  commandsForChannel,
  pendingRequestCommand,
  rankCommands,
  type GroupCommand,
} from "../../lib/slashCommands";
import { CustomEmojiImage } from "../emoji/CustomEmojiImage";
import { EmojiPickerSheet } from "../emoji/EmojiPickerSheet";
import type { CustomEmoji } from "../../hooks/queries/useEmoji";
import type { PickedAttachment } from "../../lib/attachments";
import { ComposerAttachmentPreview } from "./ComposerAttachmentPreview";
import { useOpenDraftMediaViewer } from "../../hooks/useOpenMediaViewer";
import {
  acceptChange,
  markCleared,
  newSubmitGate,
  rearm,
  takeSubmit,
  type SubmitGate,
} from "../../lib/composerSubmit";

/** Bottom composer bar. `/…`, `@…` and `:…` open suggestions; shortcodes are substituted HERE, before send, so the wire format is unchanged. */
export function Composer({
  draft,
  onChangeDraft,
  onSend,
  sendPending = false,
  editable,
  mentionCandidates,
  commands,
  channelId = null,
  commandNotice = null,
  attachNotice = null,
  customEmoji,
  onAttach,
  pendingAttachments,
  onRemoveAttachment,
  onChangeAttachment,
  canSendEmptyText = false,
  focusRequest = 0,
  placeholder,
  linkPreview,
}: {
  draft: string;
  onChangeDraft: (text: string) => void;
  /**
   * Sends `text`, the field's text at the tap (#2099). Returns true when it cleared the
   * composer, so the field's late reports of that text are ignored.
   */
  onSend: (text: string) => boolean;
  /** Holds the send button while a send is out. Chat sets it only for a command request (#2018): messages queue (#1636). */
  sendPending?: boolean;
  editable: boolean;
  mentionCandidates?: MentionCandidate[];
  /** #2018: every command of the group's Apps; the list offers those granted `channelId`. */
  commands?: GroupCommand[];
  channelId?: string | null;
  /** Why the last send was held back (a shared command name, a request that failed). */
  commandNotice?: string | null;
  /** Why a picked file was left out (over the size limit). */
  attachNotice?: string | null;
  customEmoji?: CustomEmoji[];
  onAttach?: () => void;
  pendingAttachments?: PickedAttachment[];
  onRemoveAttachment?: (id: string) => void;
  /** Marks a pending attachment sensitive, or records its cover's blurhash (#1568). */
  onChangeAttachment?: (id: string, patch: Partial<PickedAttachment>) => void;
  canSendEmptyText?: boolean;
  focusRequest?: number;
  placeholder?: string;
  // The draft's link preview card (#1987), above the field.
  linkPreview?: ReactNode;
}) {
  const { t } = useTranslation("common");
  const openDraft = useOpenDraftMediaViewer();
  const [caret, setCaret] = useState(0);
  // iOS keeps a multiline field's grown height when `value` resets: cap an empty field at its measured one-line height.
  const [emptyHeight, setEmptyHeight] = useState<number | null>(null);
  const [pickerOpen, setPickerOpen] = useState(false);
  const inputRef = useRef<TextInput>(null);
  // #2099: one submit per draft, and a late native report never refills the cleared field.
  const gateRef = useRef<SubmitGate | null>(null);
  if (gateRef.current === null) {
    gateRef.current = newSubmitGate(draft);
  }
  const gate = gateRef.current;
  useLayoutEffect(() => {
    rearm(gate, draft);
  });
  const submit = () => {
    const text = takeSubmit(gate, canSendEmptyText);
    if (text === null) {
      return;
    }
    if (onSend(text)) {
      markCleared(gate, text, Date.now());
    }
  };
  useEffect(() => {
    if (focusRequest > 0) {
      inputRef.current?.focus();
    }
  }, [focusRequest]);

  // `/command` autocomplete (#2018): only the message's first word.
  const commandQuery =
    commands && commands.length > 0 ? commandQueryAt(draft, Math.min(caret, draft.length)) : null;
  const commandSuggestions = commandQuery
    ? rankCommands(commandsForChannel(commands ?? [], channelId), commandQuery.query)
    : [];
  const requestCommand = commands ? pendingRequestCommand(draft, commands, channelId) : null;

  const acceptCommand = (picked: GroupCommand) => {
    const next = applyCommand(draft, Math.min(caret, draft.length), picked);
    if (next.text === draft) {
      return;
    }
    onChangeDraft(next.text);
    setCaret(next.caret);
  };

  const mentionQuery =
    mentionCandidates && mentionCandidates.length > 0
      ? mentionQueryAt(draft, Math.min(caret, draft.length))
      : null;
  const suggestions = mentionQuery
    ? rankMentionCandidates(mentionCandidates ?? [], mentionQuery.query)
    : [];

  const acceptMention = (candidate: MentionCandidate) => {
    const next = applyMention(draft, Math.min(caret, draft.length), candidate.username);
    if (next.text === draft) {
      return;
    }
    onChangeDraft(next.text);
    // RN moves the native caret to the end after a programmatic change.
    setCaret(next.caret);
  };

  // ~1600 rows: built once per mount, not per keystroke.
  const shortcodeEntries = useMemo(
    () => [...customShortcodeEntries(customEmoji ?? []), ...standardShortcodeEntries()],
    [customEmoji],
  );

  const emojiQuery = mentionQuery || commandQuery
    ? null
    : shortcodeQueryAt(draft, Math.min(caret, draft.length));
  const emojiSuggestions = emojiQuery
    ? rankShortcodeEntries(shortcodeEntries, emojiQuery.query)
    : [];

  const acceptEmoji = (entry: ShortcodeEntry) => {
    if (!emojiQuery) {
      return;
    }
    const next = applyShortcode(
      draft,
      emojiQuery.start,
      emojiQuery.end,
      entry.insertText,
      true,
    );
    onChangeDraft(next.text);
    setCaret(next.caret);
  };

  // The ':' closing a known shortcode is swallowed for the emoji (single-character insertions at the end only).
  const handleChangeText = (next: string) => {
    if (!acceptChange(gate, next, Date.now())) {
      return;
    }
    if (next.length === draft.length + 1 && next.endsWith(":")) {
      const closed = completedShortcodeAt(next, next.length);
      const entry = closed ? resolveShortcode(shortcodeEntries, closed.name) : undefined;
      if (closed && entry) {
        const applied = applyShortcode(
          next,
          closed.start,
          closed.end,
          entry.insertText,
          false,
        );
        onChangeDraft(applied.text);
        setCaret(applied.caret);
        return;
      }
    }
    onChangeDraft(next);
  };

  const insertEmoji = (insert: string) => {
    const at = Math.min(caret, draft.length);
    onChangeDraft(draft.slice(0, at) + insert + draft.slice(at));
    setCaret(at + insert.length);
    setPickerOpen(false);
  };

  const sendDisabled = (!draft.trim() && !canSendEmptyText) || sendPending;
  const hint = placeholder ?? t("composer.placeholder");

  return (
    <View>
      {commandSuggestions.length > 0 ? (
        <View testID="list-command-suggestions" style={suggestionBox()}>
          <ScrollView keyboardShouldPersistTaps="always">
            {commandSuggestions.map((c, i) => (
              <Pressable
                key={commandKey(c)}
                testID={`row-command-${c.command}-${c.botUsername}`}
                accessibilityRole="button"
                accessibilityLabel={
                  c.needsTarget
                    ? joinList(`/${c.command}`, c.description, c.appName, t("mobile:bots.badge"))
                    : joinList(`/${c.command}`, c.description)
                }
                onPress={() => acceptCommand(c)}
                style={({ pressed }) => suggestionRow(pressed, i)}
              >
                <View style={{ flex: 1, minWidth: 0 }}>
                  <Text numberOfLines={1} style={[ty.body, { color: semantic.text }]}>
                    /{c.command}
                    {c.argHint ? <Text style={{ color: semantic.muted }}>{` ${c.argHint}`}</Text> : null}
                  </Text>
                  <Text numberOfLines={1} style={[ty.meta, { color: semantic.muted }]}>
                    {c.description}
                  </Text>
                </View>
                {c.needsTarget ? (
                  <View testID={`tag-command-app-${c.command}-${c.botUsername}`} style={{ flexDirection: "row", alignItems: "center", gap: 6 }}>
                    <Text numberOfLines={1} style={[ty.meta, { color: semantic.muted }]}>
                      {c.appName}
                    </Text>
                    <BotBadge testID={`badge-command-bot-${c.command}-${c.botUsername}`} />
                  </View>
                ) : null}
              </Pressable>
            ))}
          </ScrollView>
        </View>
      ) : null}
      {commandNotice || requestCommand ? (
        <Text
          testID={commandNotice ? "text-command-notice" : "text-command-request-hint"}
          accessibilityLiveRegion={commandNotice ? "polite" : undefined}
          style={[
            ty.meta,
            { marginHorizontal: 16, marginBottom: 6, color: commandNotice ? semantic.danger : semantic.muted },
          ]}
        >
          {commandNotice ?? t("composer.commandRequestHint", { app: requestCommand!.appName })}
        </Text>
      ) : null}
      {attachNotice ? (
        <Text
          testID="text-attachment-notice"
          accessibilityLiveRegion="polite"
          style={[ty.meta, { marginHorizontal: 16, marginBottom: 6, color: semantic.danger }]}
        >
          {attachNotice}
        </Text>
      ) : null}
      {suggestions.length > 0 ? (
        <View
          testID="list-mention-suggestions"
          style={suggestionBox()}
        >
          <ScrollView keyboardShouldPersistTaps="always">
            {suggestions.map((candidate, i) => (
              <Pressable
                key={candidate.userId}
                testID={`row-mention-${candidate.username}`}
                accessibilityRole="button"
                accessibilityLabel={
                  candidate.roleMembers !== undefined
                    ? t("channels:roles.picker.option", { name: candidate.username, count: candidate.roleMembers })
                    : candidate.isBot
                    ? `${t("mobile:chat.mentionLabel", { name: candidate.username })} (${t("mobile:bots.badge")})`
                    : t("mobile:chat.mentionLabel", { name: candidate.username })
                }
                onPress={() => acceptMention(candidate)}
                style={({ pressed }) => suggestionRow(pressed, i)}
              >
                {candidate.roleMembers !== undefined ? (
                  // A role (#294): the people glyph in the avatar's column, so the names line up.
                  <View style={{ width: avatarPoints("sm"), alignItems: "center" }}>
                    <Icon.users size={20} color={semantic.dim} />
                  </View>
                ) : (
                  <UserAvatar
                    userId={candidate.userId}
                    avatarKey={candidate.avatarUrl}
                    aliasKey={candidate.aliasAvatarUrl}
                    label={candidate.username}
                    size="sm"
                    on="raised"
                  />
                )}
                {candidate.roleMembers !== undefined ? (
                  // A role reads `@mods · 2 people`, as on desktop, so it is never taken for a person.
                  <Text
                    testID={`text-mention-role-count-${candidate.username}`}
                    numberOfLines={1}
                    style={[ty.body, { color: semantic.text, flexShrink: 1 }]}
                  >
                    {t("channels:roles.picker.option", { name: candidate.username, count: candidate.roleMembers })}
                  </Text>
                ) : (
                  <Text style={[ty.body, { color: semantic.text }]}>
                    @{candidate.username}
                  </Text>
                )}
                {candidate.displayName ? (
                  <Text
                    testID={`text-mention-alias-${candidate.username}`}
                    numberOfLines={1}
                    style={[ty.body, { color: semantic.muted, flexShrink: 1 }]}
                  >
                    {candidate.displayName}
                  </Text>
                ) : null}
                {candidate.isBot ? (
                  <BotBadge testID={`badge-mention-bot-${candidate.username}`} />
                ) : null}
              </Pressable>
            ))}
          </ScrollView>
        </View>
      ) : null}
      {emojiSuggestions.length > 0 ? (
        <View
          testID="list-emoji-suggestions"
          style={suggestionBox()}
        >
          <ScrollView keyboardShouldPersistTaps="always">
            {emojiSuggestions.map((entry, i) => (
              <Pressable
                key={`${entry.custom ? "c" : "s"}:${entry.shortcode}`}
                testID={`row-emoji-${entry.shortcode}`}
                accessibilityRole="button"
                accessibilityLabel={t("mobile:chat.emojiSuggestionLabel", {
                  shortcode: entry.shortcode,
                })}
                onPress={() => acceptEmoji(entry)}
                style={({ pressed }) => suggestionRow(pressed, i)}
              >
                {entry.custom && entry.contentHash ? (
                  <CustomEmojiImage
                    shortcode={entry.shortcode}
                    contentHash={entry.contentHash}
                    size={22}
                  />
                ) : (
                  <Text style={{ fontSize: 20 }}>{entry.char}</Text>
                )}
                <Text style={[ty.body, { color: semantic.text }]}>
                  :{entry.shortcode}:
                </Text>
                <Text
                  numberOfLines={1}
                  style={[ty.meta, { flexShrink: 1 }]}
                >
                  {entry.label}
                </Text>
              </Pressable>
            ))}
          </ScrollView>
        </View>
      ) : null}
      {linkPreview}
      {pendingAttachments && pendingAttachments.length > 0 ? (
        <ScrollView
          testID="strip-attachments"
          horizontal
          showsHorizontalScrollIndicator={false}
          keyboardShouldPersistTaps="handled"
          style={{
            flexGrow: 0,
            borderTopWidth: 1,
            borderTopColor: semantic.hairSoft,
          }}
          contentContainerStyle={{
            gap: 8,
            paddingHorizontal: 12,
            paddingTop: 8,
            paddingBottom: 2,
          }}
        >
          {pendingAttachments.map((att, index) => (
            <ComposerAttachmentPreview
              key={att.id}
              attachment={att}
              index={index}
              onRemove={(id) => onRemoveAttachment?.(id)}
              onChange={onChangeAttachment}
              onOpen={(picked) => openDraft(pendingAttachments, picked.id)}
            />
          ))}
        </ScrollView>
      ) : null}
      <View
        style={{
          flexDirection: "row",
          alignItems: "flex-end",
          gap: 8,
          paddingTop: 8,
          paddingBottom: 8,
          paddingStart: 8,
          paddingEnd: 12,
          borderTopWidth: pendingAttachments && pendingAttachments.length > 0 ? 0 : 1,
          borderTopColor: semantic.hairSoft,
          backgroundColor: semantic.bg,
        }}
      >
        {/* Touch-down (#1529). Send stays on release. */}
        <PressInPressable
          pressIn
          testID="btn-attach"
          accessibilityRole="button"
          accessibilityLabel={t("composer.addAttachment")}
          onPress={onAttach}
          disabled={!onAttach}
          accessibilityState={{ disabled: !onAttach }}
          style={({ pressed }) => ({
            width: layout.touchMin,
            height: layout.touchMin,
            borderRadius: layout.touchMin / 2,
            alignItems: "center",
            justifyContent: "center",
            backgroundColor: pressed && onAttach ? semantic.high : semantic.raised,
          })}
        >
          <Icon.plus size={22} color={onAttach ? semantic.accent : semantic.dim} />
        </PressInPressable>
        <View style={{ flex: 1, minWidth: 0 }}>
          <Field
            ref={inputRef}
            testID="input-composer"
            accessibilityLabel={t("composer.inputLabel")}
            // The visible hint is an overlay screen readers skip.
            accessibilityHint={hint}
            value={draft}
            onChangeText={handleChangeText}
            onSelectionChange={(e) => setCaret(e.nativeEvent.selection.end)}
            // Return inserts a newline (#1247); only the send button sends.
            multiline
            autoCapitalize="sentences"
            editable={editable}
            containerStyle={{
              alignItems: "flex-end",
              borderRadius: layout.touchMin / 2,
              paddingVertical: 0,
              paddingStart: FIELD_PAD_START,
              paddingEnd: FIELD_PAD_END,
              gap: FIELD_GAP,
            }}
            onLayout={(e) => {
              if (emptyHeight === null && draft === "") {
                setEmptyHeight(e.nativeEvent.layout.height);
              }
            }}
            style={{
              maxHeight:
                Platform.OS === "ios" && draft === "" && emptyHeight !== null
                  ? emptyHeight
                  : layout.composerInputMax,
              paddingTop: 11,
              paddingBottom: 11,
              textAlignVertical: "center",
            }}
            trailing={
              <PressInPressable
                pressIn
                testID="btn-composer-emoji"
                accessibilityRole="button"
                accessibilityLabel={t("emoji:picker.triggerLabel")}
                onPress={() => setPickerOpen(true)}
                disabled={!editable}
                hitSlop={4}
                style={{
                  width: EMOJI_BUTTON_WIDTH,
                  height: 42,
                  alignItems: "center",
                  justifyContent: "center",
                }}
              >
                <Icon.smile size={22} color={semantic.dim} />
              </PressInPressable>
            }
          />
          {draft === "" ? (
            // Drawn here so it is always ONE line (a multiline input sizes to its placeholder).
            <View
              pointerEvents="none"
              accessibilityElementsHidden
              importantForAccessibility="no-hide-descendants"
              style={{
                position: "absolute",
                top: 0,
                bottom: 0,
                start: FIELD_PAD_START,
                end: FIELD_PAD_END + FIELD_GAP + EMOJI_BUTTON_WIDTH,
                justifyContent: "center",
              }}
            >
              <Text
                testID="composer-placeholder"
                numberOfLines={1}
                ellipsizeMode="tail"
                style={{
                  fontFamily: fonts.regular,
                  fontSize: typeSize.body,
                  color: semantic.muted,
                }}
              >
                {hint}
              </Text>
            </View>
          ) : null}
        </View>
        {/* With nothing to send it is announced disabled and leaves the focus order. */}
        <Pressable
          onPress={submit}
          disabled={sendDisabled}
          focusable={!sendDisabled}
          testID="btn-send"
          accessibilityRole="button"
          accessibilityLabel={t("composer.send")}
          accessibilityState={{ disabled: sendDisabled }}
          style={{
            width: layout.touchMin,
            height: layout.touchMin,
            borderRadius: layout.touchMin / 2,
            alignItems: "center",
            justifyContent: "center",
            backgroundColor: semantic.accent,
          }}
        >
          <Icon.arrowUp size={22} color={semantic.onAccent} />
        </Pressable>
      </View>
      {pickerOpen ? (
        <EmojiPickerSheet
          title={t("emoji:picker.triggerLabel")}
          onSelect={insertEmoji}
          onClose={() => setPickerOpen(false)}
        />
      ) : null}
    </View>
  );
}

const FIELD_PAD_START = 16;
const FIELD_PAD_END = 4;
const FIELD_GAP = 4;
const EMOJI_BUTTON_WIDTH = 36;

function suggestionBox() {
  return {
    marginHorizontal: 12,
    marginBottom: 6,
    borderRadius: r.lg,
    backgroundColor: semantic.raised,
    maxHeight: 240,
    overflow: "hidden" as const,
  };
}

function suggestionRow(pressed: boolean, index: number) {
  return {
    flexDirection: "row" as const,
    alignItems: "center" as const,
    gap: 12,
    minHeight: layout.touchMin,
    paddingHorizontal: 14,
    paddingVertical: 6,
    borderTopWidth: index > 0 ? 1 : 0,
    borderTopColor: semantic.hairSoft,
    backgroundColor: pressed ? semantic.high : "transparent",
  };
}
