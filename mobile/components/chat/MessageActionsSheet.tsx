import { useEffect, useRef, useState } from "react";
import { View, Pressable, ScrollView, useWindowDimensions } from "react-native";
import { Text } from "../Text";
import { useTranslation } from "react-i18next";
import { Icon } from "../icons";
import { Group, ListRow } from "../ui";
import { fonts, layout, semantic, type as ty, r, typeSize } from "../../theme/tokens";
import { SheetOverlay } from "./SheetOverlay";
import { MessageBodyInline } from "./MessageBody";
import type { Message } from "../../hooks/queries";

const QUICK_EMOJI = ["👍", "❤️", "😂", "🎉", "🔥", "🙏"];

// #897: copy feedback comes from the clipboard call's boolean, never assumed.
type CopyState = "idle" | "copied" | "failed";
const COPY_FEEDBACK_MS = 2000;

const GLYPH = 22;

function copyColor(state: CopyState) {
  return state === "idle" ? semantic.text : semantic.accent;
}

/** Long-press action sheet for a message; copy keeps the sheet open so the outcome shows. */
export function MessageActionsSheet({
  target,
  quoteName,
  quoteTime,
  forwardedNote = [],
  isOwn,
  pending = false,
  isSaved,
  isPinned,
  onReact,
  onOpenPicker,
  onReply,
  onReplyInThread,
  onToggleSave,
  onTogglePin,
  onCopyText,
  onCopyLink,
  onEdit,
  onDelete,
  onReport,
  onClaim,
  onClose,
}: {
  target: Message;
  quoteName: string;
  quoteTime: string;
  /** A forwarded message (#1180): who forwarded it and when, then the source handle; one line each. */
  forwardedNote?: string[];
  isOwn: boolean;
  /** Still being sent (#2141): reply, copy, edit and delete only, until it is delivered. */
  pending?: boolean;
  isSaved: boolean;
  isPinned: boolean;
  onReact: (emoji: string) => void;
  onOpenPicker: () => void;
  onReply: () => void;
  onReplyInThread: () => void;
  onToggleSave: () => void;
  /** Omitted where the surface has no pins. */
  onTogglePin?: () => void;
  onCopyText: () => Promise<boolean>;
  onCopyLink: () => Promise<boolean>;
  onEdit: () => void;
  onDelete: () => void;
  onReport?: () => void;
  /** "Claim your messages" (#2465): only on a forwarded Discord message the viewer may claim. */
  onClaim?: () => void;
  onClose: () => void;
}) {
  const { t } = useTranslation("chat");
  const { height } = useWindowDimensions();
  const [textCopy, setTextCopy] = useState<CopyState>("idle");
  const [linkCopy, setLinkCopy] = useState<CopyState>("idle");
  const timersRef = useRef<ReturnType<typeof setTimeout>[]>([]);

  useEffect(() => {
    const timers = timersRef.current;
    return () => {
      for (const timer of timers) {
        clearTimeout(timer);
      }
    };
  }, []);

  const runCopy = (
    action: () => Promise<boolean>,
    set: (s: CopyState) => void,
  ) => {
    void action()
      .catch(() => false)
      .then((ok) => {
        set(ok ? "copied" : "failed");
        timersRef.current.push(
          setTimeout(() => set("idle"), COPY_FEEDBACK_MS),
        );
      });
  };

  const textCopyLabel =
    textCopy === "copied"
      ? t("mobile:chat.copied")
      : textCopy === "failed"
        ? t("mobile:chat.copyFailed")
        : t("mobile:chat.copyText");
  const linkCopyLabel =
    linkCopy === "copied"
      ? t("actions.copyLinkCopied")
      : linkCopy === "failed"
        ? t("actions.copyLinkFailed")
        : t("actions.copyLink");

  return (
    <SheetOverlay
      title={t("mobile:chat.messageSheetTitle")}
      onClose={onClose}
      closeTestID="btn-action-cancel"
    >
      <ScrollView
        style={{ maxHeight: height * 0.72 }}
        contentContainerStyle={{ gap: 12 }}
        bounces={false}
      >
        {/* The quoted message: the fill separates it, no border. */}
        <View
          accessible
          style={{
            paddingVertical: 10,
            paddingHorizontal: 12,
            borderRadius: r.md,
            backgroundColor: semantic.panel,
            gap: 2,
          }}
        >
          <Text style={[ty.section, { fontFamily: fonts.bold, color: semantic.dim }]}>
            {`${quoteName} · ${quoteTime}`}
          </Text>
          {target.content ? (
            <Text
              numberOfLines={3}
              style={{
                fontFamily: fonts.regular,
                fontSize: typeSize.button,
                lineHeight: 21,
                color: semantic.text,
              }}
            >
              <MessageBodyInline text={target.content} emojiSize={16} linkify={false} />
            </Text>
          ) : null}
          {forwardedNote.map((line, i) => (
            <Text
              key={i}
              testID={i === 0 ? "text-forwarded-via" : `text-forwarded-note-${i}`}
              style={[ty.meta, { color: semantic.muted }]}
            >
              {line}
            </Text>
          ))}
        </View>

        {pending ? null : (
          <View
            style={{
              flexDirection: "row",
              justifyContent: "space-between",
              gap: 6,
            }}
          >
            {QUICK_EMOJI.map((emoji, ei) => (
              <Pressable
                key={emoji}
                testID={`btn-react-${ei}`}
                accessibilityRole="button"
                accessibilityLabel={t("mobile:chat.reactWith", { emoji })}
                onPress={() => onReact(emoji)}
                style={({ pressed }) => ({
                  width: layout.touchMin + 4,
                  height: layout.touchMin + 4,
                  borderRadius: (layout.touchMin + 4) / 2,
                  alignItems: "center",
                  justifyContent: "center",
                  backgroundColor: pressed ? semantic.accentSoft : semantic.high,
                })}
              >
                <Text style={{ fontSize: 24 }}>{emoji}</Text>
              </Pressable>
            ))}
          </View>
        )}

        <Group surface="high">
          <ListRow
            testID="btn-reply"
            glyph={<Icon.reply size={GLYPH} color={semantic.text} />}
            name={t("actions.reply")}
            onPress={onReply}
          />
          {pending ? null : (
            <>
              <ListRow
                testID="btn-reply-thread"
                glyph={<Icon.thread size={GLYPH} color={semantic.text} />}
                name={t("actions.replyInThread")}
                onPress={onReplyInThread}
              />
              <ListRow
                testID="btn-react-more"
                glyph={<Icon.smilePlus size={GLYPH} color={semantic.text} />}
                name={t("reactions.add")}
                onPress={onOpenPicker}
              />
            </>
          )}
          <ListRow
            testID="btn-copy-text"
            glyph={<Icon.copy size={GLYPH} color={copyColor(textCopy)} />}
            name={textCopyLabel}
            nameStyle={{ color: copyColor(textCopy) }}
            onPress={() => runCopy(onCopyText, setTextCopy)}
          />
          {pending ? null : (
            <>
              <ListRow
                testID="btn-copy-link"
                glyph={<Icon.link size={GLYPH} color={copyColor(linkCopy)} />}
                name={linkCopyLabel}
                nameStyle={{ color: copyColor(linkCopy) }}
                onPress={() => runCopy(onCopyLink, setLinkCopy)}
              />
              <ListRow
                testID="btn-save"
                glyph={
                  <Icon.bookmark
                    size={GLYPH}
                    color={isSaved ? semantic.accent : semantic.text}
                  />
                }
                name={isSaved ? t("actions.removeBookmark") : t("actions.save")}
                onPress={onToggleSave}
              />
              {onTogglePin ? (
                <ListRow
                  testID="btn-pin"
                  glyph={
                    isPinned ? (
                      <Icon.pinOff size={GLYPH} color={semantic.text} />
                    ) : (
                      <Icon.pin size={GLYPH} color={semantic.text} />
                    )
                  }
                  name={isPinned ? t("actions.unpin") : t("actions.pin")}
                  onPress={onTogglePin}
                />
              ) : null}
            </>
          )}
        </Group>

        {onClaim && !pending ? (
          <Group surface="high">
            <ListRow
              testID="btn-claim-discord"
              glyph={<Icon.userCheck size={GLYPH} color={semantic.text} />}
              name={t("discordClaim.action")}
              onPress={onClaim}
            />
          </Group>
        ) : null}

        {isOwn ? (
          <Group surface="high">
            <ListRow
              testID="btn-edit"
              glyph={<Icon.pencil size={GLYPH} color={semantic.text} />}
              name={t("actions.edit")}
              onPress={onEdit}
            />
            <ListRow
              testID="btn-delete"
              glyph={<Icon.trash size={GLYPH} color={semantic.danger} />}
              name={t("actions.delete")}
              nameStyle={{ fontFamily: fonts.semibold, color: semantic.danger }}
              onPress={onDelete}
            />
          </Group>
        ) : null}

        {!isOwn && onReport ? (
          <Group surface="high">
            <ListRow
              testID="btn-report"
              glyph={<Icon.flag size={GLYPH} color={semantic.danger} />}
              name={t("actions.report")}
              nameStyle={{ fontFamily: fonts.semibold, color: semantic.danger }}
              onPress={onReport}
            />
          </Group>
        ) : null}
      </ScrollView>
    </SheetOverlay>
  );
}
