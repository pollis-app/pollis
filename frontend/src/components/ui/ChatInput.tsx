import React, { useState, useRef, useCallback, useEffect, useImperativeHandle, useLayoutEffect, useMemo } from "react";
import { isImeKey } from "../../utils/imeKey";
import { useTranslation } from "react-i18next";
import {
  dialogOpen,
  readFile,
  stat,
  readClipboardFiles,
  readClipboardImage,
  stageAttachment,
  discardStagedAttachment,
  openFilePreview,
  closeFilePreview,
  noteAttachmentRefused,
  invoke,
} from "../../bridge";
import { ChevronRight, Plus, X, Film, Music, Eye, EyeOff } from "lucide-react";
import { EmojiPickerButton } from "../Emoji/EmojiPickerButton";
import { getFileIcon, mimeFromName } from "../../utils/fileIcon";
import { blurhashFromUrl, captureVideoPoster, type CapturedPoster } from "../../utils/imageProcessing";
import { SensitiveCover } from "../Media/SensitiveCover";
import { observer } from "mobx-react-lite";
import { dropTargetStore } from "../../stores/dropTargetStore";
import { getDraft, setDraft } from "../../utils/drafts";
import { createOsPasteReader, pastedFiles, type OsPasteDeps } from "../../utils/clipboardPaste";
import {
  mentionsAll,
  mentionQueryAt,
  applyMention,
  rankMentionCandidates,
  type MentionCandidate,
} from "../../utils/mentions";
import { scanText } from "../../../../design/messageFormat";
import { splitByAttachmentLimit } from "../../../../design/attachmentLimit";
import { useMentionCandidates } from "../../hooks/queries/useMentionCandidates";
import { useCommandCandidates } from "../../hooks/queries/useCommandCandidates";
import {
  applyCommand,
  BOT_REQUESTS_UNAVAILABLE,
  classifyCommandSend,
  commandQueryAt,
  commandsForChannel,
  pendingRequestCommand,
  rankCommands,
  type GroupCommand,
} from "../../utils/slashCommands";
import { useSkin } from "../../hooks/queries/usePreferences";
import { useLinkPreviewsEnabled } from "../../hooks/queries/useLinkPreviews";
import { useLinkPreviewDraft } from "../../hooks/useLinkPreviewDraft";
import type { LinkPreviewDraft } from "../../utils/linkPreview";
import { ComposerLinkPreview } from "./ComposerLinkPreview";
import {
  applyShortcode,
  completedShortcodeAt,
  rankShortcodeEntries,
  resolveShortcode,
  shortcodeQueryAt,
  type ShortcodeEntry,
} from "../Emoji/emojiShortcodeQuery";
import { useShortcodeEntries } from "../Emoji/useShortcodeEntries";
import { RichTextInput, type RichTextInputHandle } from "./RichTextInput";
import { MentionSuggestList } from "./MentionSuggestList";
import { CommandSuggestList } from "./CommandSuggestList";
import { EmojiSuggestList } from "./EmojiSuggestList";
import { probeRender } from "../../utils/renderProbe";
import { usePressActivation } from "../../hooks/usePressActivation";
import { IconButton } from "./IconButton";
import { Button } from "./Button";
import { WindowLayer } from "./WindowLayer";

/** Where a queued attachment's bytes are: a user's own file (never delete) or bytes staged in backend memory (no temp file). */
type AttachmentSource =
  | { kind: "path"; path: string }
  | { kind: "staged"; id: string };

export interface Attachment {
  id: string;
  source: AttachmentSource | null;
  name: string;
  size: number;      // bytes (0 if unknown)
  mimeType: string;
  preview?: string;  // blob URL for image/video poster previews
  type: "image" | "video" | "audio" | "file";
  loading?: boolean; // true while source/preview is still being prepared
  // Marked sensitive (#1568): sent with `sens`, so receivers see it blurred.
  sensitive?: boolean;
  blurhash?: string;
  /** A video's captured frame (#1837), handed to the core as its poster. */
  posterFrame?: Blob;
}

function stagedIdOf(attachment: Attachment): string | null {
  return attachment.source?.kind === "staged" ? attachment.source.id : null;
}

export interface ChatInputHandle {
  addFiles: (files: File[]) => void;
  focus: () => void;
  /** Put a failed draft back (#1497), only into an empty input / tray. */
  restore: (text: string, attachments: Attachment[]) => void;
  send: () => void;
}

interface ChatInputProps {
  /** `linkPreview`: the draft's finished preview (#1987), only when `linkPreviews` is on. */
  onSend: (message: string, attachments: Attachment[], linkPreview: LinkPreviewDraft | null) => void;
  placeholder?: string;
  disabled?: boolean;
  autoFocus?: boolean;
  className?: string;
  maxAttachments?: number;
  // Every keystroke; drives the typing indicator.
  onValueChange?: (value: string) => void;
  // Draft store key (`utils/drafts.ts`); pass null while the room id loads, re-syncs on change.
  draftKey?: string | null;
  // A standalone `@all` notifies everyone here (group channels only).
  canNotifyAll?: boolean;
  // ArrowUp on an empty/first line; return true to claim it.
  onHistoryUp?: () => boolean;
  // Builds a sender-generated link preview for the draft's first https link (#1987).
  linkPreviews?: boolean;
}

function typeFromMime(mime: string): Attachment["type"] {
  if (mime.startsWith("image/")) { return "image"; }
  if (mime.startsWith("video/")) { return "video"; }
  if (mime.startsWith("audio/")) { return "audio"; }
  return "file";
}

// Card size (#1568).
const PREVIEW_SIZE = 120;

// Over the picture: a solid raised chip, so the icon reads on any image.
const TOOLBAR_BUTTON = "bg-surface-high text-fg hover:bg-surface-raised";

const AttachmentPreview: React.FC<{
  attachment: Attachment;
  onRemove: (id: string) => void;
  onToggleSensitive: (id: string) => void;
  onExpand: (url: string, type: "image" | "video") => void;
}> = ({ attachment, onRemove, onToggleSensitive, onExpand }) => {
  const { t } = useTranslation("common");
  const hasVisualPreview = attachment.type === "image" || attachment.type === "video";
  const sensitive = attachment.sensitive === true;
  const canExpand = hasVisualPreview && !!attachment.preview && !attachment.loading && !sensitive;
  // Free to undo, so it acts on pointer-down (#1529).
  const expandPress = usePressActivation<HTMLDivElement>(
    canExpand ? () => onExpand(attachment.preview!, attachment.type as "image" | "video") : undefined,
    "press",
  );

  return (
    <div
      className="relative flex-shrink-0"
      style={{ width: PREVIEW_SIZE }}
      data-testid="composer-attachment"
      data-sensitive={sensitive ? "true" : "false"}
    >
      <div
        className="relative flex items-center justify-center overflow-hidden bg-surface-high rounded-panel"
        style={{
          width: PREVIEW_SIZE,
          height: PREVIEW_SIZE,
          cursor: canExpand ? "zoom-in" : "default",
        }}
        {...expandPress}
      >
        {sensitive ? (
          <SensitiveCover blurhash={attachment.blurhash} />
        ) : attachment.loading ? (
          <span className="text-body font-mono text-muted" style={{ animation: "pulse 1.5s ease-in-out infinite" }}>…</span>
        ) : attachment.preview ? (
          <img src={attachment.preview} alt={attachment.name} className="w-full h-full object-cover rounded-panel" />
        ) : attachment.type === "video" ? (
          <Film size={32} className="text-dim" />
        ) : attachment.type === "audio" ? (
          <Music size={32} className="text-dim" />
        ) : (() => {
          const Icon = getFileIcon(attachment.name);
          return <Icon size={32} className="text-dim" />;
        })()}
      </div>
      <div
        className="mt-0.5 text-secondary font-mono truncate text-muted"
        style={{ maxWidth: PREVIEW_SIZE }}
        title={attachment.name}
      >
        {attachment.name}
      </div>
      {/* The eye shows the current state. Pictures and videos only. */}
      <div className="absolute flex items-center gap-1" style={{ top: 4, insetInlineEnd: 4 }}>
        {hasVisualPreview && (
          <IconButton
            data-testid="attachment-sensitive-toggle"
            onClick={() => onToggleSensitive(attachment.id)}
            aria-pressed={sensitive}
            aria-label={t(sensitive ? "composer.unmarkSensitive" : "composer.markSensitive", { name: attachment.name })}
            title={t(sensitive ? "composer.unmarkSensitive" : "composer.markSensitive", { name: attachment.name })}
            className={TOOLBAR_BUTTON}
          >
            {sensitive ? <EyeOff className="w-3.5 h-3.5" /> : <Eye className="w-3.5 h-3.5" />}
          </IconButton>
        )}
        <IconButton
          onClick={() => onRemove(attachment.id)}
          aria-label={t("composer.removeAttachment", { name: attachment.name })}
          className={TOOLBAR_BUTTON}
        >
          <X className="w-3.5 h-3.5" />
        </IconButton>
      </div>
    </div>
  );
};

const ChatInputInner: React.ForwardRefRenderFunction<ChatInputHandle, ChatInputProps> = ({
  onSend,
  placeholder,
  disabled = false,
  autoFocus = false,
  className = "",
  maxAttachments = 10,
  onValueChange,
  draftKey = null,
  canNotifyAll = false,
  onHistoryUp,
  linkPreviews = false,
}, ref) => {
  probeRender("ChatInput");
  const { t } = useTranslation("common");
  const resolvedPlaceholder = placeholder ?? t("composer.placeholder");
  const [message, setMessage] = useState(() => getDraft(draftKey));
  // Re-sync on draftKey change during render, so no stale frame shows.
  const [prevDraftKey, setPrevDraftKey] = useState(draftKey);
  if (draftKey !== prevDraftKey) {
    setPrevDraftKey(draftKey);
    setMessage(getDraft(draftKey));
  }
  const [attachments, setAttachments] = useState<Attachment[]>([]);
  // Files the composer refused for their size, named until the next edit or attach.
  const [attachNotice, setAttachNotice] = useState<string | null>(null);
  const [isFocused, setIsFocused] = useState(false);
  const [expandedPreview, setExpandedPreview] = useState<{ url: string; type: "image" | "video" } | null>(null);
  const inputRef = useRef<RichTextInputHandle>(null);

  // Splice at the caret; only the input knows where it was (contentEditable loses it on blur).
  const insertAtCursor = useCallback((text: string) => {
    inputRef.current?.insertText(text);
  }, []);

  useEffect(() => {
    if (!expandedPreview) { return; }
    const handler = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.stopImmediatePropagation();
        setExpandedPreview(null);
      }
    };
    window.addEventListener("keydown", handler, { capture: true });
    return () => window.removeEventListener("keydown", handler, { capture: true });
  }, [expandedPreview]);

  const prevExpandedPreviewRef = useRef(expandedPreview);
  useEffect(() => {
    if (prevExpandedPreviewRef.current && !expandedPreview) {
      inputRef.current?.focus();
    }
    prevExpandedPreviewRef.current = expandedPreview;
  }, [expandedPreview]);

  // Refocus on any attachment count change (not on mount).
  const prevAttachmentLengthRef = useRef(attachments.length);
  useEffect(() => {
    if (prevAttachmentLengthRef.current !== attachments.length) {
      inputRef.current?.focus();
    }
    prevAttachmentLengthRef.current = attachments.length;
  }, [attachments.length]);

  /** Drops files over the limit, says so and logs it. Runs before any file is read. */
  const withinLimit = useCallback(<T extends { name: string; size: number | null }>(files: T[]): T[] => {
    const { fits, tooLarge } = splitByAttachmentLimit(files, (f) => f.size);
    setAttachNotice(
      tooLarge.length > 0
        ? tooLarge.map((f) => t("composer.attachmentTooLarge", { name: f.name })).join(" ")
        : null,
    );
    for (const f of tooLarge) {
      void noteAttachmentRefused(f.size ?? 0);
    }
    return fits;
  }, [t]);

  const handlePaths = useCallback(async (paths: string[]) => {
    const existingPaths = new Set(
      attachments
        .map((a) => (a.source?.kind === "path" ? a.source.path : null))
        .filter((p): p is string => p !== null),
    );
    const newPaths = paths.filter((p) => !existingPaths.has(p));
    const remaining = maxAttachments - attachments.length;
    const candidates = newPaths.slice(0, remaining);
    if (candidates.length === 0) { return; }

    const checks = await Promise.all(
      candidates.map(async (path) => {
        const name = path.split(/[\\/]/).pop() ?? path;
        try {
          const info = await stat(path);
          return info.isDirectory ? null : { path, name, size: info.size };
        } catch {
          return { path, name, size: null };
        }
      })
    );
    const toProcess = withinLimit(checks.filter((f) => f !== null));
    if (toProcess.length === 0) { return; }

    type PathStub = Attachment & { source: { kind: "path"; path: string } };
    const stubs: PathStub[] = toProcess.map(({ path, name, size }) => {
      const mime = mimeFromName(name);
      const type = typeFromMime(mime);
      return {
        id: `${Date.now()}-${Math.random()}`,
        source: { kind: "path", path },
        name,
        size: size ?? 0,
        mimeType: mime,
        type,
        loading: type === "image" || type === "video",
      };
    });
    setAttachments((prev) => [...prev, ...stubs]);

    await Promise.all([
      ...stubs
        .filter((s) => s.type === "image")
        .map(async (stub) => {
          let preview: string | undefined;
          try {
            const bytes = await readFile(stub.source.path);
            preview = URL.createObjectURL(new Blob([bytes], { type: stub.mimeType }));
          } catch {
          }
          setAttachments((prev) =>
            prev.map((a) => a.id === stub.id ? { ...a, preview, loading: false } : a)
          );
        }),
      // Streamed from disk, never read into the webview. Not convertFileSrc: it percent-encodes
      // Linux paths WebKit can't serve.
      ...stubs
        .filter((s) => s.type === "video")
        .map(async (stub) => {
          let poster: CapturedPoster | null = null;
          try {
            const file = await openFilePreview(stub.source.path);
            poster = await captureVideoPoster(file.url).finally(() => closeFilePreview(file.id));
          } catch {
          }
          setAttachments((prev) =>
            prev.map((a) => a.id === stub.id
              ? { ...a, preview: poster?.url, posterFrame: poster?.blob, loading: false }
              : a)
          );
        }),
    ]);
  }, [attachments, maxAttachments, withinLimit]);

  const handlePickFiles = useCallback(async () => {
    if (attachments.length >= maxAttachments) { return; }
    try {
      const result = await dialogOpen({
        multiple: true,
        directory: false,
        title: t("composer.filePickerTitle"),
      }).catch((err) => { console.error("[ChatInput] open dialog failed:", err); return null; });
      if (!result) { return; }
      await handlePaths(Array.isArray(result) ? result : [result]);
    } finally {
      // The native dialog steals focus and the webview doesn't restore it.
      inputRef.current?.focus();
    }
  }, [attachments.length, maxAttachments, handlePaths, t]);

  const attachBrowserFile = useCallback(async (file: File) => {
    const id = `${Date.now()}-${Math.random()}`;
    const mime = file.type || mimeFromName(file.name);
    const type = typeFromMime(mime);
    const isImg = type === "image";
    const isVid = type === "video";

    const preview = isImg ? URL.createObjectURL(file) : undefined;

    setAttachments((prev) => [
      ...prev,
      {
        id,
        source: null,
        name: file.name,
        size: file.size,
        mimeType: mime,
        preview,
        type,
        loading: true,
      },
    ]);

    let videoPoster: CapturedPoster | null = null;
    if (isVid) {
      const blobSrc = URL.createObjectURL(file);
      videoPoster = await captureVideoPoster(blobSrc).catch(() => null);
      URL.revokeObjectURL(blobSrc);
    }

    const staged = await stageAttachment(
      new Uint8Array(await file.arrayBuffer()),
    ).catch((err) => {
      console.error("[ChatInput] stageAttachment failed:", err);
      return null;
    });

    if (!staged) {
      if (preview) { URL.revokeObjectURL(preview); }
      if (videoPoster) { URL.revokeObjectURL(videoPoster.url); }
      setAttachments((prev) => prev.filter((a) => a.id !== id));
      return;
    }

    setAttachments((prev) => {
      // Removed while in flight: release the bytes.
      if (!prev.some((a) => a.id === id)) {
        void discardStagedAttachment(staged.id);
        return prev;
      }
      return prev.map((a) => a.id === id
        ? {
            ...a,
            source: { kind: "staged", id: staged.id } as const,
            preview: preview ?? videoPoster?.url,
            posterFrame: videoPoster?.blob,
            loading: false,
          }
        : a);
    });
  }, []);

  // One paste or drop, checked together: file by file, a small one cleared the big one's notice
  // and each saw the same free slots.
  const handleBrowserFiles = useCallback((files: File[]) => {
    // De-dupe by name+size: pasted files have no path.
    const candidates = files
      .filter((file) => !attachments.some((a) => a.name === file.name && a.size === file.size))
      .slice(0, maxAttachments - attachments.length);
    if (candidates.length === 0) { return; }
    for (const file of withinLimit(candidates)) {
      void attachBrowserFile(file);
    }
  }, [attachments, maxAttachments, withinLimit, attachBrowserFile]);

  // Rebuilt every render, since `handleSend` reads the latest state.
  const sendRef = useRef<() => void>(() => {});
  useImperativeHandle(ref, () => ({
    addFiles: handleBrowserFiles,
    focus: () => { inputRef.current?.focus(); },
    restore: (text: string, restored: Attachment[]) => {
      setMessage((current) => {
        if (current.trim()) {
          return current;
        }
        setDraft(draftKey, text);
        return text;
      });
      setAttachments((current) => (current.length > 0 ? current : restored));
    },
    send: () => { sendRef.current(); },
  }), [handleBrowserFiles, draftKey]);

  // AppShell shows the drag overlay only where a file can be received.
  useEffect(() => {
    const { register, unregister } = dropTargetStore;
    register();
    return unregister;
  }, []);

  useEffect(() => {
    const handler = (e: Event) => {
      const paths: string[] = (e as CustomEvent<{ paths: string[] }>).detail.paths;
      handlePaths(paths);
    };
    window.addEventListener("pollis:pathdrop", handler);
    return () => window.removeEventListener("pollis:pathdrop", handler);
  }, [handlePaths]);

  const hasLoadingAttachments = attachments.some((a) => a.loading);

  // As the core decides (#2142): `@all` in a code block notifies no one.
  const willNotifyEveryone = canNotifyAll && mentionsAll(scanText(message));

  // @mention autocomplete (#843): candidates from this conversation's roster only.
  const skin = useSkin();
  // Link previews (#1987): never in the Terminal look, nor with the device setting off.
  const linkPreviewsEnabled = useLinkPreviewsEnabled();
  const linkPreview = useLinkPreviewDraft(
    message,
    linkPreviews && skin === "modern" && linkPreviewsEnabled,
    draftKey,
  );
  const mentionCandidates = useMentionCandidates();
  // Async `selectionchange` caret; the ArrowUp hand-off reads the selection directly.
  const [caret, setCaret] = useState(0);
  const [activeIndex, setActiveIndex] = useState(0);
  const [mentionDismissed, setMentionDismissed] = useState(false);
  const pendingCaretRef = useRef<number | null>(null);

  const mentionQuery = mentionDismissed ? null : mentionQueryAt(message, caret);
  const suggestions = mentionQuery
    ? rankMentionCandidates(mentionCandidates, mentionQuery.query)
    : [];

  // Terminal ghost: prefix match, only with the caret at line end.
  const ghostTarget =
    skin === "terminal" && mentionQuery && caret === message.length
      ? suggestions.find((c) =>
          c.username.toLowerCase().startsWith(mentionQuery.query),
        )
      : undefined;
  const ghostText = ghostTarget
    ? ghostTarget.username.slice(mentionQuery!.query.length)
    : "";

  const showSuggestList = skin === "modern" && suggestions.length > 0;

  // /command autocomplete (#2018): the group's Apps' commands granted this channel.
  const commandCandidates = useCommandCandidates();
  const [commandDismissed, setCommandDismissed] = useState(false);
  const commandQuery =
    commandDismissed || commandCandidates.all.length === 0 ? null : commandQueryAt(message, caret);
  const commandSuggestions = commandQuery
    ? rankCommands(commandsForChannel(commandCandidates.all, commandCandidates.channelId), commandQuery.query)
    : [];
  const commandGhostTarget =
    skin === "terminal" && commandQuery && caret === message.length
      ? commandSuggestions.find((c) => c.command.startsWith(commandQuery.query))
      : undefined;
  const commandGhostText = commandGhostTarget
    ? commandGhostTarget.command.slice(commandQuery!.query.length)
    : "";
  const showCommandList = skin === "modern" && commandSuggestions.length > 0;
  // A `request` command goes privately to its bot; the composer says so before send.
  const requestCommand = pendingRequestCommand(message, commandCandidates.all, commandCandidates.channelId);
  const [commandNotice, setCommandNotice] = useState<string | null>(null);
  const [requestSending, setRequestSending] = useState(false);

  // :shortcode: autocomplete. Mentions and commands take precedence for Enter/Tab/Esc.
  const [emojiDismissed, setEmojiDismissed] = useState(false);
  const emojiQuery =
    emojiDismissed || mentionQuery || commandQuery ? null : shortcodeQueryAt(message, caret);
  // Loaded on focus, so `:tada:` resolves on the first try without joining the startup chunk (#874).
  const shortcodeEntries = useShortcodeEntries(isFocused || emojiQuery !== null);
  const emojiSuggestions = emojiQuery
    ? rankShortcodeEntries(shortcodeEntries, emojiQuery.query)
    : [];

  const emojiGhostTarget =
    skin === "terminal" && emojiQuery && caret === message.length
      ? emojiSuggestions.find((e) => e.shortcode.startsWith(emojiQuery.query))
      : undefined;
  const emojiGhostText = emojiGhostTarget
    ? `${emojiGhostTarget.shortcode.slice(emojiQuery!.query.length)}:`
    : "";

  const showEmojiList = skin === "modern" && emojiSuggestions.length > 0;

  const activeListLength = showCommandList
    ? commandSuggestions.length
    : showSuggestList
      ? suggestions.length
      : emojiSuggestions.length;

  useEffect(() => {
    setActiveIndex((prev) => (prev < activeListLength ? prev : 0));
  }, [activeListLength]);

  useEffect(() => {
    const pending = pendingCaretRef.current;
    if (pending === null || !inputRef.current) {
      return;
    }
    pendingCaretRef.current = null;
    // Passive effect: runs after RichTextInput's layout effect rebuilt the projection.
    inputRef.current.setSelection(pending);
    setCaret(pending);
  }, [message]);

  // An accepted completion: new text and caret, saved as the draft, list reset to the top.
  const commitCompletion = (next: { text: string; caret: number }) => {
    pendingCaretRef.current = next.caret;
    setMessage(next.text);
    setDraft(draftKey, next.text);
    onValueChange?.(next.text);
    setActiveIndex(0);
  };

  const acceptMention = useCallback((candidate: MentionCandidate) => {
    const next = applyMention(message, caret, candidate.username);
    if (next.text === message) {
      return;
    }
    commitCompletion(next);
  }, [message, caret, draftKey, onValueChange]);

  const acceptCommand = useCallback((picked: GroupCommand) => {
    const next = applyCommand(message, caret, picked);
    if (next.text === message) {
      return;
    }
    commitCompletion(next);
  }, [message, caret, draftKey, onValueChange]);

  // List/ghost accept adds a trailing space; typing the closing ':' does not.
  const acceptEmoji = useCallback((entry: ShortcodeEntry) => {
    const query = shortcodeQueryAt(message, caret);
    if (!query) {
      return;
    }
    const next = applyShortcode(message, query.start, query.end, entry.insertText, true);
    commitCompletion(next);
  }, [message, caret, draftKey, onValueChange]);

  const clearAfterSend = () => {
    setMessage("");
    setDraft(draftKey, "");
    onValueChange?.("");
  };

  // A `request: true` command is never posted (#2018): it goes to the bot sealed, and on
  // failure the text stays in the composer with the reason.
  const sendRequestCommand = (command: GroupCommand, args: string) => {
    if (requestSending || !commandCandidates.groupId || !commandCandidates.channelId) {
      return;
    }
    setRequestSending(true);
    setCommandNotice(null);
    invoke("send_command_request", {
      groupId: commandCandidates.groupId,
      channelId: commandCandidates.channelId,
      botUserId: command.botUserId,
      command: command.command,
      args,
    })
      .then(() => {
        clearAfterSend();
      })
      .catch((err: unknown) => {
        const text = err instanceof Error ? err.message : String(err);
        setCommandNotice(
          text.startsWith(BOT_REQUESTS_UNAVAILABLE)
            ? t("composer.commandRequestUnavailable")
            : t("composer.commandRequestFailed"),
        );
      })
      .finally(() => {
        setRequestSending(false);
      });
  };

  // #2099: one submit per rendered draft. Two submits before React renders the cleared input
  // (an Enter and a click in one task, or `send()` called twice) would both read this `message`.
  const submittedRef = useRef(false);
  useLayoutEffect(() => {
    submittedRef.current = false;
  });

  const handleSend = () => {
    if (submittedRef.current) { return; }
    if (!message.trim() && attachments.length === 0) { return; }
    if (hasLoadingAttachments || requestSending) { return; }
    const routed = classifyCommandSend(message.trim(), commandCandidates.all, commandCandidates.channelId);
    if (routed.kind === "ambiguous") {
      setCommandNotice(t("composer.commandAmbiguous", { command: routed.name }));
      setCommandDismissed(false);
      return;
    }
    if (routed.kind === "request") {
      sendRequestCommand(routed.command, routed.args);
      return;
    }
    // Never waits for a fetch still running: the message goes without it.
    submittedRef.current = true;
    onSend(message.trim(), attachments, linkPreview.takeForSend(message.trim()));
    clearAfterSend();
    // Don't revoke previews: optimistic stubs may still reference them.
    setAttachments([]);
    setAttachNotice(null);
    inputRef.current?.focus();
  };
  sendRef.current = handleSend;

  const handleKeyDown = (e: React.KeyboardEvent) => {
    // #2099: a key of an input method's composition is the IME's, never ours.
    if (isImeKey(e)) {
      return;
    }
    // Before Enter-sends: Enter accepts a suggestion.
    if (showCommandList) {
      if (e.key === "ArrowDown") {
        e.preventDefault();
        setActiveIndex((i) => (i + 1) % commandSuggestions.length);
        return;
      }
      if (e.key === "ArrowUp") {
        e.preventDefault();
        setActiveIndex((i) => (i - 1 + commandSuggestions.length) % commandSuggestions.length);
        return;
      }
      if (e.key === "Enter" || e.key === "Tab") {
        e.preventDefault();
        acceptCommand(commandSuggestions[activeIndex]);
        return;
      }
      if (e.key === "Escape") {
        e.preventDefault();
        e.stopPropagation();
        setCommandDismissed(true);
        return;
      }
    }

    if (commandGhostTarget) {
      if (e.key === "Tab") {
        e.preventDefault();
        acceptCommand(commandGhostTarget);
        return;
      }
      if (e.key === "Escape") {
        e.preventDefault();
        e.stopPropagation();
        setCommandDismissed(true);
        return;
      }
    }

    if (showSuggestList) {
      if (e.key === "ArrowDown") {
        e.preventDefault();
        setActiveIndex((i) => (i + 1) % suggestions.length);
        return;
      }
      if (e.key === "ArrowUp") {
        e.preventDefault();
        setActiveIndex((i) => (i - 1 + suggestions.length) % suggestions.length);
        return;
      }
      if (e.key === "Enter" || e.key === "Tab") {
        e.preventDefault();
        acceptMention(suggestions[activeIndex]);
        return;
      }
      if (e.key === "Escape") {
        e.preventDefault();
        e.stopPropagation();
        setMentionDismissed(true);
        return;
      }
    }

    if (ghostTarget) {
      if (e.key === "Tab") {
        e.preventDefault();
        acceptMention(ghostTarget);
        return;
      }
      if (e.key === "Escape") {
        e.preventDefault();
        e.stopPropagation();
        setMentionDismissed(true);
        return;
      }
    }

    if (showEmojiList) {
      if (e.key === "ArrowDown") {
        e.preventDefault();
        setActiveIndex((i) => (i + 1) % emojiSuggestions.length);
        return;
      }
      if (e.key === "ArrowUp") {
        e.preventDefault();
        setActiveIndex((i) => (i - 1 + emojiSuggestions.length) % emojiSuggestions.length);
        return;
      }
      if (e.key === "Enter" || e.key === "Tab") {
        e.preventDefault();
        acceptEmoji(emojiSuggestions[activeIndex]);
        return;
      }
      if (e.key === "Escape") {
        e.preventDefault();
        e.stopPropagation();
        setEmojiDismissed(true);
        return;
      }
    }

    if (emojiGhostTarget) {
      if (e.key === "Tab") {
        e.preventDefault();
        acceptEmoji(emojiGhostTarget);
        return;
      }
      if (e.key === "Escape") {
        e.preventDefault();
        e.stopPropagation();
        setEmojiDismissed(true);
        return;
      }
    }

    // Hand off to the log on the first logical line. Read the selection synchronously: `selectionchange` is async.
    if (e.key === "ArrowUp" && onHistoryUp) {
      const selection = inputRef.current?.selection() ?? { start: 0, end: 0 };
      const collapsed = selection.start === selection.end;
      const onFirstLine = !message.slice(0, selection.start).includes("\n");
      if (collapsed && (message === "" || onFirstLine)) {
        if (onHistoryUp()) {
          e.preventDefault();
          inputRef.current?.blur();
          return;
        }
      }
    }

    if (e.key === "Enter" && !e.shiftKey) {
      e.preventDefault();
      handleSend();
    }
  };

  // True when the paste was a file and the text path must not run.
  // WebKit hides OS file-manager copies, and WebKitGTK hides clipboard images and
  // Steam's mistyped uri-list (#1794): read them through the bounded Rust commands.
  const osPasteDepsRef = useRef<OsPasteDeps | null>(null);
  osPasteDepsRef.current = {
    readFiles: readClipboardFiles,
    readImage: readClipboardImage,
    onPaths: (paths) => { void handlePaths(paths); },
    onFile: (file) => { handleBrowserFiles([file]); },
  };
  const readOsPaste = useMemo(() => createOsPasteReader(() => osPasteDepsRef.current!), []);

  const handlePaste = useCallback((e: React.ClipboardEvent): boolean => {
    const files = pastedFiles(e.clipboardData.items);
    if (files.length > 0) {
      handleBrowserFiles(files);
      return true;
    }
    void readOsPaste();
    return false;
  }, [handleBrowserFiles, readOsPaste]);

  const toggleSensitive = useCallback((id: string) => {
    setAttachments((prev) => prev.map((a) => (a.id === id ? { ...a, sensitive: !a.sensitive } : a)));
  }, []);

  // Blurhash for a marked attachment's cover, computed once.
  const blurhashAttemptedRef = useRef(new Set<string>());
  useEffect(() => {
    for (const att of attachments) {
      if (!att.sensitive || att.blurhash || !att.preview || blurhashAttemptedRef.current.has(att.id)) {
        continue;
      }
      blurhashAttemptedRef.current.add(att.id);
      void blurhashFromUrl(att.preview).then((meta) => {
        if (!meta) {
          return;
        }
        setAttachments((prev) => prev.map((a) => (a.id === att.id ? { ...a, blurhash: meta.hash } : a)));
      });
    }
  }, [attachments]);

  const removeAttachment = useCallback((id: string) => {
    setAttachments((prev) => {
      const att = prev.find((a) => a.id === id);
      if (att?.preview) { URL.revokeObjectURL(att.preview); }
      const stagedId = att ? stagedIdOf(att) : null;
      if (stagedId) { void discardStagedAttachment(stagedId); }
      return prev.filter((a) => a.id !== id);
    });
  }, []);

  // Release whatever is still staged on unmount; via a ref so it runs only then.
  const attachmentsRef = useRef(attachments);
  attachmentsRef.current = attachments;
  useEffect(() => {
    return () => {
      for (const att of attachmentsRef.current) {
        const stagedId = stagedIdOf(att);
        if (stagedId) { void discardStagedAttachment(stagedId); }
      }
    };
  }, []);

  return (
    <div
      className={`relative border-t border-line bg-bg ${className}`}
    >
      {/* Anchored with `absolute`, never a portal. */}
      {showCommandList && commandQuery && (
        <CommandSuggestList
          commands={commandSuggestions}
          activeIndex={activeIndex}
          query={commandQuery.query}
          onSelect={acceptCommand}
          onHover={setActiveIndex}
        />
      )}

      {showSuggestList && mentionQuery && (
        <MentionSuggestList
          candidates={suggestions}
          activeIndex={activeIndex}
          query={mentionQuery.query}
          onSelect={acceptMention}
          onHover={setActiveIndex}
        />
      )}

      {showEmojiList && emojiQuery && (
        <EmojiSuggestList
          entries={emojiSuggestions}
          activeIndex={activeIndex}
          query={emojiQuery.query}
          onSelect={acceptEmoji}
          onHover={setActiveIndex}
        />
      )}

      {attachments.length > 0 && (
        <div
          className="px-2 py-2 flex items-start gap-2 flex-wrap border-b border-line"
        >
          {attachments.map((att) => (
            <AttachmentPreview
              key={att.id}
              attachment={att}
              onRemove={removeAttachment}
              onToggleSensitive={toggleSensitive}
              onExpand={(url, type) => setExpandedPreview({ url, type })}
            />
          ))}
        </div>
      )}

      {attachNotice && (
        <div
          data-testid="attachment-notice"
          role="alert"
          className="px-3 py-1 text-secondary border-b border-line text-danger"
        >
          {attachNotice}
        </div>
      )}

      <ComposerLinkPreview state={linkPreview.state} onRemove={linkPreview.remove} />

      {/* @all hint — appears live while the message contains a standalone
          @all in a group channel, telling the sender the send will ping
          everyone. Not a modal: an inline row in the composer. */}
      {willNotifyEveryone && (
        <div
          className="px-3 py-1 flex items-center gap-1.5 text-secondary font-mono text-accent border-b border-line"
        >
          <span style={{ fontWeight: 600 }}>@all</span>
          <span className="text-muted">
            {t("composer.allMentionHint")}
          </span>
        </div>
      )}

      {/* A request command stays private (#2018); a refused send says why. Inline rows, not modals. */}
      {(commandNotice || requestCommand) && (
        <div
          data-testid={commandNotice ? "command-notice" : "command-request-hint"}
          role={commandNotice ? "alert" : undefined}
          className={`px-3 py-1 text-secondary border-b border-line ${commandNotice ? "text-danger" : "text-muted"}`}
        >
          {commandNotice ?? t("composer.commandRequestHint", { app: requestCommand!.appName })}
        </div>
      )}

      {/* Single-line height is `--composer-h`, shared with the Close bars so borders align. */}
      <div className="flex items-start gap-1 px-2 py-1 min-h-composer">
        <button
          onClick={handlePickFiles}
          disabled={disabled || attachments.length >= maxAttachments}
          aria-label={t("composer.addAttachment")}
          className="pt-2 pb-1.5 px-1.5 flex-shrink-0 transition-colors text-muted enabled:hover:text-accent"
          style={{ opacity: disabled ? 0.4 : 1 }}
        >
          <Plus className="w-4 h-4" />
        </button>

        {/* align="left": AppShell clips the content region's left edge. */}
        <EmojiPickerButton
          onSelect={insertAtCursor}
          placement="up"
          align="left"
          className="h-8 flex items-center"
        />

        <div className="relative flex-1 min-w-0">
          <RichTextInput
            ref={inputRef}
            testId="message-input"
            value={message}
            onChange={(next, nextCaret) => {
              setMentionDismissed(false);
              setEmojiDismissed(false);
              setCommandDismissed(false);
              setCommandNotice(null);
              setAttachNotice(null);
              // Slack-style direct substitution on typing the closing ':' (single-char inserts only).
              if (next.length === message.length + 1 && next[nextCaret - 1] === ":") {
                const closed = completedShortcodeAt(next, nextCaret);
                const entry = closed
                  ? resolveShortcode(shortcodeEntries, closed.name)
                  : undefined;
                if (closed && entry) {
                  const applied = applyShortcode(
                    next,
                    closed.start,
                    closed.end,
                    entry.insertText,
                    false,
                  );
                  pendingCaretRef.current = applied.caret;
                  setMessage(applied.text);
                  setDraft(draftKey, applied.text);
                  onValueChange?.(applied.text);
                  return;
                }
              }
              setMessage(next);
              setDraft(draftKey, next);
              onValueChange?.(next);
              setCaret(nextCaret);
            }}
            onSelectionChange={(nextCaret) => {
              setCaret(nextCaret);
            }}
            onFocus={() => setIsFocused(true)}
            onBlur={() => setIsFocused(false)}
            onKeyDown={handleKeyDown}
            onPaste={handlePaste}
            placeholder={resolvedPlaceholder}
            disabled={disabled}
            autoFocus={autoFocus}
            ghost={commandGhostText || ghostText || emojiGhostText}
            ghostTestId={commandGhostText ? "command-ghost" : ghostText ? "mention-ghost" : "emoji-ghost"}
            ghostClassName={isFocused ? "text-bg opacity-60" : "text-muted"}
            className={`chat-input-textarea w-full px-2 py-1 rounded-control font-mono text-body transition-colors border-0 whitespace-pre-wrap break-words overflow-y-auto${isFocused ? " is-focused" : ""}`}
            style={{
              lineHeight: "1.5rem",
              minHeight: "1.5rem",
              maxHeight: "9rem",
              // Focus is the `active` tint, never a solid accent fill (#1965).
              background: isFocused ? "var(--c-active)" : "var(--c-hover)",
              color: "var(--c-text)",
              outline: "none",
              opacity: disabled ? 0.5 : 1,
            }}
            ariaLabel={t("composer.inputLabel")}
          />
        </div>

        <button
          onClick={handleSend}
          disabled={disabled || (!message.trim() && attachments.length === 0) || hasLoadingAttachments || requestSending}
          aria-busy={requestSending || undefined}
          data-testid="message-send-button"
          aria-label={t("composer.send")}
          className="pt-2 pb-1.5 px-1.5 flex-shrink-0 transition-colors text-muted enabled:hover:text-accent"
          style={{
            opacity: disabled || (!message.trim() && !attachments.length) ? 0.3 : 1,
          }}
        >
          <ChevronRight className="w-4 h-4 rtl-mirror" />
        </button>
      </div>

      {expandedPreview && (
        <WindowLayer>
          <div
            style={{
              position: "fixed",
              inset: 0,
              zIndex: 9999,
              background: "rgba(0,0,0,0.92)",
              display: "flex",
              flexDirection: "column",
              alignItems: "center",
              justifyContent: "center",
              cursor: "zoom-out",
            }}
            onClick={() => setExpandedPreview(null)}
          >
            {expandedPreview.type === "video" ? (
              <video
                autoFocus
                src={expandedPreview.url}
                controls
                className="rounded-panel"
                style={{ maxWidth: "90vw", maxHeight: "85vh", cursor: "default" }}
                onClick={(e) => e.stopPropagation()}
              />
            ) : (
              <img
                src={expandedPreview.url}
                alt={t("composer.previewAlt")}
                className="rounded-panel"
                style={{ maxWidth: "90vw", maxHeight: "85vh", objectFit: "contain", cursor: "default" }}
                onClick={(e) => e.stopPropagation()}
              />
            )}
            <div className="mt-3">
              <Button variant="ghost" size="sm" onClick={() => setExpandedPreview(null)}>
                {/* The bracketed key is Terminal's (#1965); Modern names the action. */}
                {skin === "terminal" ? `[${t("keys.escape")}]` : t("actions.close")}
              </Button>
            </div>
          </div>
        </WindowLayer>
      )}
    </div>
  );
};

export const ChatInput = observer(React.forwardRef(ChatInputInner));
