import React, { useState, useEffect, useRef, useMemo, useCallback } from "react";
import { useTranslation } from "react-i18next";
import { useNavigate } from "@tanstack/react-router";
import { Hash, Search, ArrowUp, ArrowDown, Volume2, Settings as SettingsIcon, Link as LinkIcon } from "lucide-react";
import { PresenceAvatar } from "./ui/PresenceAvatar";
import { useUserGroupsWithChannels, useAllGroupMembers, type GroupMemberWithGroup } from "../hooks/queries/useGroups";
import { useDMConversations } from "../hooks/queries/useMessages";
import { observer } from "mobx-react-lite";
import { appStore } from "../stores/appStore";
import type { GroupWithChannels } from "../services/api";
import { warmVoiceChannel } from "../utils/voiceWarmup";
import { parseMessagePermalink } from "../utils/urlRouting";
import { useMessagePermalink } from "../hooks/useMessagePermalink";
import { useGlobalShortcut, useShortcutLabel } from "../keyboard";
import { usePressActivator } from "../hooks/usePressActivation";
import { EmptyState } from "./ui/EmptyState";
import { Kbd } from "./ui/Kbd";
import { useSkin } from "../hooks/queries/usePreferences";
import { scrollBehavior } from "../utils/motion";

type SearchResultItem =
  | {
      type: "channel";
      id: string;
      name: string;
      breadcrumb: string;
      groupId: string;
      channelId: string;
    }
  | {
      type: "voice";
      id: string;
      name: string;
      breadcrumb: string;
      groupId: string;
      channelId: string;
    }
  | {
      // One entry per person: opens their DM if accepted, else their profile.
      type: "person";
      id: string;
      name: string;
      breadcrumb: string;
      userId: string;
      avatarKey?: string | null;
      conversationId?: string;
    }
  | {
      type: "page";
      id: string;
      name: string;
      breadcrumb: string;
      path: string;
      keywords: string;
    }
  | {
      // Hand-off to full-text search (#850); Cmd+K stays a local navigator.
      type: "messages";
      id: string;
      name: string;
      breadcrumb: string;
      query: string;
    };

interface SearchPanelProps {
  isOpen: boolean;
  onClose: () => void;
}

/** Text channels (`kind` "channel") or voice channels (`kind` "voice") across the user's groups. */
function buildChannelResults(
  groups: GroupWithChannels[] | undefined,
  kind: "channel" | "voice",
): SearchResultItem[] {
  if (!groups) {
    return [];
  }
  const results: SearchResultItem[] = [];
  for (const group of groups) {
    const groupSlug = group.slug || group.name.toLowerCase().replace(/\s+/g, "-");
    for (const channel of group.channels) {
      if ((channel.channel_type === "voice") !== (kind === "voice")) {
        continue;
      }
      const channelSlug = channel.slug || channel.name.toLowerCase().replace(/\s+/g, "-");
      results.push({
        type: kind,
        id: `${kind}-${channel.id}`,
        name: channel.name,
        breadcrumb: kind === "voice" ? `/g/${groupSlug}/voice/${channelSlug}` : `/g/${groupSlug}/${channelSlug}`,
        groupId: group.id,
        channelId: channel.id,
      });
    }
  }
  return results;
}

/** One entry per reachable user, with `conversationId` when a DM exists. */
function buildPersonResults(
  groupMembers: GroupMemberWithGroup[],
  dmConversations: Array<{ id: string; user2_id?: string; user2_identifier: string; user2_avatar_url?: string }> | undefined,
  currentUserId: string | null,
): SearchResultItem[] {
  // user_id → DM, to attach to group-member rows without duplicates.
  const dmByUserId = new Map<string, { conversationId: string; identifier: string; avatarKey?: string | null }>();
  if (dmConversations) {
    for (const c of dmConversations) {
      if (c.user2_id) {
        dmByUserId.set(c.user2_id, {
          conversationId: c.id,
          identifier: c.user2_identifier,
          avatarKey: c.user2_avatar_url ?? null,
        });
      }
    }
  }

  const seen = new Set<string>();
  const out: SearchResultItem[] = [];

  for (const m of groupMembers) {
    if (!m.user_id || m.user_id === currentUserId || seen.has(m.user_id)) {
      continue;
    }
    seen.add(m.user_id);
    const dm = dmByUserId.get(m.user_id);
    const username = m.username || m.display_name || dm?.identifier || m.user_id;
    out.push({
      type: "person",
      id: `person-${m.user_id}`,
      name: `@${username}`,
      breadcrumb: dm ? `/dm/${username}` : `/user/${username}`,
      userId: m.user_id,
      avatarKey: m.avatar_url ?? dm?.avatarKey ?? null,
      conversationId: dm?.conversationId,
    });
  }

  // DM partners with no shared group.
  for (const [userId, dm] of dmByUserId) {
    if (userId === currentUserId || seen.has(userId)) {
      continue;
    }
    seen.add(userId);
    out.push({
      type: "person",
      id: `person-${userId}`,
      name: `@${dm.identifier}`,
      breadcrumb: `/dm/${dm.identifier}`,
      userId,
      avatarKey: dm.avatarKey,
      conversationId: dm.conversationId,
    });
  }

  return out;
}

/** `nameKey`/`keywordsKey` are keys, resolved at render so matching uses the visible language. */
interface PageResultSpec {
  id: string;
  nameKey: string;
  keywordsKey: string;
  breadcrumb: string;
  path: string;
}

const PAGE_RESULTS: PageResultSpec[] = [
  { id: "page-settings", nameKey: "pages.userName", keywordsKey: "pages.userKeywords", breadcrumb: "/user", path: "/user" },
  { id: "page-settings-hub", nameKey: "pages.settingsName", keywordsKey: "pages.settingsKeywords", breadcrumb: "/settings", path: "/settings" },
  { id: "page-preferences", nameKey: "pages.preferencesName", keywordsKey: "pages.preferencesKeywords", breadcrumb: "/preferences", path: "/preferences" },
  { id: "page-language", nameKey: "pages.languageName", keywordsKey: "pages.languageKeywords", breadcrumb: "/preferences/language", path: "/preferences/language" },
  { id: "page-voice-settings", nameKey: "pages.voiceName", keywordsKey: "pages.voiceKeywords", breadcrumb: "/settings/voice", path: "/voice-settings" },
  { id: "page-connected-accounts", nameKey: "pages.connectedAccountsName", keywordsKey: "pages.connectedAccountsKeywords", breadcrumb: "/connected-accounts", path: "/connected-accounts" },
  { id: "page-security", nameKey: "pages.securityName", keywordsKey: "pages.securityKeywords", breadcrumb: "/security", path: "/security" },
  { id: "page-security-events", nameKey: "pages.securityEventsName", keywordsKey: "pages.securityEventsKeywords", breadcrumb: "/security/events", path: "/security/events" },
  { id: "page-copy-history", nameKey: "pages.copyHistoryName", keywordsKey: "pages.copyHistoryKeywords", breadcrumb: "/security/copy-history", path: "/security/copy-history" },
  { id: "page-shortcuts", nameKey: "pages.shortcutsName", keywordsKey: "pages.shortcutsKeywords", breadcrumb: "/shortcuts", path: "/shortcuts" },
  { id: "page-diagnostics", nameKey: "pages.diagnosticsName", keywordsKey: "pages.diagnosticsKeywords", breadcrumb: "/diagnostics", path: "/diagnostics" },
  { id: "page-open-source", nameKey: "pages.openSourceName", keywordsKey: "pages.openSourceKeywords", breadcrumb: "/open-source", path: "/open-source" },
  { id: "page-update", nameKey: "pages.updateName", keywordsKey: "pages.updateKeywords", breadcrumb: "/update", path: "/update" },
  { id: "page-invites", nameKey: "pages.invitesName", keywordsKey: "pages.invitesKeywords", breadcrumb: "/invites", path: "/invites" },
  { id: "page-join", nameKey: "pages.joinName", keywordsKey: "pages.joinKeywords", breadcrumb: "/join", path: "/join" },
  { id: "page-join-requests", nameKey: "pages.joinRequestsName", keywordsKey: "pages.joinRequestsKeywords", breadcrumb: "/join-requests", path: "/join-requests" },
  { id: "page-dm-requests", nameKey: "pages.dmRequestsName", keywordsKey: "pages.dmRequestsKeywords", breadcrumb: "/dms/requests", path: "/dms/requests" },
  { id: "page-dm-blocked", nameKey: "pages.dmBlockedName", keywordsKey: "pages.dmBlockedKeywords", breadcrumb: "/dms/blocked", path: "/dms/blocked" },
  { id: "page-dm-new", nameKey: "pages.dmNewName", keywordsKey: "pages.dmNewKeywords", breadcrumb: "/dms/new", path: "/dms/new" },
  { id: "page-groups", nameKey: "pages.groupsName", keywordsKey: "pages.groupsKeywords", breadcrumb: "/groups", path: "/groups" },
  { id: "page-groups-new", nameKey: "pages.groupsNewName", keywordsKey: "pages.groupsNewKeywords", breadcrumb: "/groups/new", path: "/groups/new" },
  { id: "page-groups-search", nameKey: "pages.groupsSearchName", keywordsKey: "pages.groupsSearchKeywords", breadcrumb: "/groups/search", path: "/groups/search" },
  { id: "page-groups-import", nameKey: "pages.groupsImportName", keywordsKey: "pages.groupsImportKeywords", breadcrumb: "/groups/import", path: "/groups/import" },
  { id: "page-saved", nameKey: "pages.savedName", keywordsKey: "pages.savedKeywords", breadcrumb: "/saved", path: "/saved" },
  { id: "page-search", nameKey: "pages.searchName", keywordsKey: "pages.searchKeywords", breadcrumb: "/search", path: "/search" },
  { id: "page-vault", nameKey: "pages.vaultName", keywordsKey: "pages.vaultKeywords", breadcrumb: "/vault", path: "/vault" },
  { id: "page-arcade", nameKey: "pages.arcadeName", keywordsKey: "pages.arcadeKeywords", breadcrumb: "/arcade", path: "/arcade" },
];

function filterResults(
  items: SearchResultItem[],
  query: string
): SearchResultItem[] {
  const trimmed = query.trim().toLowerCase();
  if (!trimmed) {
    return items;
  }
  return items.filter((item) => {
    const nameMatch = item.name.toLowerCase().includes(trimmed);
    const breadcrumbMatch = item.breadcrumb.toLowerCase().includes(trimmed);
    const keywordMatch = item.type === "page" && item.keywords.toLowerCase().includes(trimmed);
    return nameMatch || breadcrumbMatch || keywordMatch;
  });
}

export const SearchPanel: React.FC<SearchPanelProps> = observer(({ isOpen, onClose }) => {
  const { t } = useTranslation("search");
  // Bracketed forms are Terminal's (#1965).
  const isTerminal = useSkin() === "terminal";
  const [query, setQuery] = useState("");
  const [selectedIndex, setSelectedIndex] = useState(0);
  const press = usePressActivator();
  // A pasted permalink (#854) takes over the panel.
  const [permalinkStatus, setPermalinkStatus] = useState<
    "checking" | "found" | "missing"
  >("checking");
  const { openPermalink } = useMessagePermalink();
  const permalink = useMemo(() => parseMessagePermalink(query), [query]);
  const inputRef = useRef<HTMLInputElement>(null);
  const resultsRef = useRef<HTMLDivElement>(null);
  const itemRefs = useRef<(HTMLDivElement | null)[]>([]);
  const navigate = useNavigate();

  const { data: groupsWithChannels } = useUserGroupsWithChannels();
  const { data: dmConversations } = useDMConversations();
  // Gated on `isOpen` (#874): one query per group.
  const { members: allGroupMembers } = useAllGroupMembers(isOpen);
  const activeVoiceChannelId =
    appStore.voiceState.kind === 'idle' ? null : appStore.voiceState.channelId;
  const currentUserId = appStore.currentUser?.id ?? null;

  const pageResults = useMemo<SearchResultItem[]>(
    () =>
      PAGE_RESULTS.map((page) => ({
        type: "page" as const,
        id: page.id,
        name: t(page.nameKey),
        breadcrumb: page.breadcrumb,
        path: page.path,
        keywords: t(page.keywordsKey),
      })),
    [t]
  );

  const allItems = useMemo(() => {
    const channels = buildChannelResults(groupsWithChannels, "channel");
    const voiceChannels = buildChannelResults(groupsWithChannels, "voice");
    const people = buildPersonResults(allGroupMembers, dmConversations, currentUserId);
    const combined: SearchResultItem[] = [...channels, ...voiceChannels, ...people, ...pageResults];
    if (activeVoiceChannelId) {
      const activeIdx = combined.findIndex(
        (i) => i.type === "voice" && i.channelId === activeVoiceChannelId
      );
      if (activeIdx > 0) {
        const [active] = combined.splice(activeIdx, 1);
        combined.unshift(active);
      }
    }
    return combined;
  }, [groupsWithChannels, dmConversations, allGroupMembers, activeVoiceChannelId, currentUserId, pageResults]);

  // Local DB only: a server lookup would make permalinks leak.
  useEffect(() => {
    if (!permalink) {
      return;
    }
    let cancelled = false;
    setPermalinkStatus("checking");
    void (async () => {
      const jumped = await openPermalink(
        permalink.conversationId,
        permalink.messageId,
      );
      if (cancelled) {
        return;
      }
      if (jumped) {
        setPermalinkStatus("found");
        onClose();
      } else {
        setPermalinkStatus("missing");
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [permalink, openPermalink, onClose]);

  // The message-search row goes LAST: Enter means "best-matching place".
  const filteredItems = useMemo(() => {
    const matches = filterResults(allItems, query);
    const trimmed = query.trim();
    if (trimmed.length < 2) {
      return matches;
    }
    const handoff: SearchResultItem = {
      type: "messages",
      id: "search-messages-handoff",
      name: t("panel.searchMessagesFor", { query: trimmed }),
      breadcrumb: "/search",
      query: trimmed,
    };
    return [...matches, handoff];
  }, [allItems, query, t]);

  useEffect(() => {
    setSelectedIndex(0);
  }, [filteredItems.length, query]);

  useEffect(() => {
    if (isOpen) {
      setQuery("");
      setSelectedIndex(0);
      requestAnimationFrame(() => {
        inputRef.current?.focus();
      });
    }
  }, [isOpen]);

  useEffect(() => {
    itemRefs.current[selectedIndex]?.scrollIntoView({
      behavior: scrollBehavior(),
      block: "nearest",
    });
  }, [selectedIndex]);

  // Warm LiveKit for a highlighted voice channel (#176).
  useEffect(() => {
    const item = filteredItems[selectedIndex];
    if (item && item.type === "voice") {
      warmVoiceChannel(item.channelId);
    }
  }, [selectedIndex, filteredItems]);

  const handleSelect = useCallback(
    (item: SearchResultItem) => {
      onClose();
      if (item.type === "channel") {
        navigate({
          to: "/groups/$groupId/channels/$channelId",
          params: { groupId: item.groupId, channelId: item.channelId },
        });
      } else if (item.type === "voice") {
        navigate({
          to: "/groups/$groupId/voice/$channelId",
          params: { groupId: item.groupId, channelId: item.channelId },
        });
      } else if (item.type === "messages") {
        navigate({ to: "/search", search: { q: item.query } });
      } else if (item.type === "person") {
        if (item.conversationId) {
          navigate({
            to: "/dms/$conversationId",
            params: { conversationId: item.conversationId },
          });
        } else {
          navigate({
            to: "/user/$userId",
            params: { userId: item.userId },
          });
        }
      } else {
        navigate({ to: item.path });
      }
    },
    [onClose, navigate]
  );

  // Shared by arrows, Tab and search.next/prev, so wrapping is identical.
  const selectNext = useCallback(() => {
    setSelectedIndex((prev) => (prev < filteredItems.length - 1 ? prev + 1 : 0));
  }, [filteredItems.length]);

  const selectPrev = useCallback(() => {
    setSelectedIndex((prev) => (prev > 0 ? prev - 1 : filteredItems.length - 1));
  }, [filteredItems.length]);

  // Live only while open, ahead of app.toggleSearch, so mod+k moves the selection.
  useGlobalShortcut("search.next", selectNext, {
    enabled: isOpen,
    priority: 10,
  });
  useGlobalShortcut("search.prev", selectPrev, {
    enabled: isOpen,
    priority: 10,
  });

  const nextLabel = useShortcutLabel("search.next");
  const prevLabel = useShortcutLabel("search.prev");

  const handleKeyDown = useCallback(
    (e: React.KeyboardEvent) => {
      switch (e.key) {
        case "ArrowDown": {
          e.preventDefault();
          selectNext();
          break;
        }
        case "ArrowUp": {
          e.preventDefault();
          selectPrev();
          break;
        }
        case "Enter": {
          e.preventDefault();
          // A permalink resolves itself; Enter must not navigate elsewhere.
          if (permalink) {
            break;
          }
          const item = filteredItems[selectedIndex];
          if (item) {
            handleSelect(item);
          }
          break;
        }
        case "Escape": {
          e.preventDefault();
          e.stopPropagation();
          onClose();
          break;
        }
        case "Tab": {
          e.preventDefault();
          if (e.shiftKey) {
            selectPrev();
          } else {
            selectNext();
          }
          break;
        }
      }
    },
    [filteredItems, selectedIndex, handleSelect, onClose, selectNext, selectPrev]
  );

  if (!isOpen) {
    return null;
  }

  return (
    <div
      data-testid="search-panel-overlay"
      style={{
        position: "fixed",
        inset: 0,
        zIndex: 9999,
        background: "rgba(0, 0, 0, 0.80)",
        display: "flex",
        flexDirection: "column",
        alignItems: "center",
        paddingTop: "10vh",
        // The window's own corner (`#root` in index.css), so the backdrop never paints past it.
        borderRadius: "10px",
        overflow: "hidden",
      }}
      onClick={(e) => {
        if (e.target === e.currentTarget) {
          onClose();
        }
      }}
    >
      <div
        data-testid="search-panel"
        className="bg-surface border border-line rounded-panel"
        style={{
          width: "100%",
          maxWidth: 560,
          maxHeight: "70vh",
          display: "flex",
          flexDirection: "column",
          overflow: "hidden",
          boxShadow: "0 25px 50px -12px rgba(0, 0, 0, 0.5)",
        }}
        onKeyDown={handleKeyDown}
      >
        <div
          className="border-b border-line"
          style={{
            display: "flex",
            alignItems: "center",
            gap: "0.75rem",
            padding: "0.875rem 1rem",
          }}
        >
          <Search
            className="flex-shrink-0 text-muted"
            size={16}
          />
          <input
            ref={inputRef}
            data-testid="search-panel-input"
            type="text"
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            placeholder={t("panel.placeholder")}
            autoComplete="off"
            autoCorrect="off"
            autoCapitalize="off"
            spellCheck={false}
            className="flex-1 font-mono text-body text-fg border-0"
            style={{
              background: "transparent",
              outline: "none",
            }}
          />
          <span className="text-muted">
            <Kbd>{t("common:keys.escape")}</Kbd>
          </span>
        </div>

        <div
          className="flex items-center gap-1 px-4 py-1.5 text-secondary font-mono flex-shrink-0 border-b border-line text-muted"
        >
          <ArrowUp className="w-3 h-3" />
          <ArrowDown className="w-3 h-3" />
          <span className="text-line-strong">/</span>
          <span>{prevLabel}</span>
          <span>{nextLabel}</span>
          <span>{t("panel.hintNavigate")}</span>
          <span className="mx-1 text-line-strong">
            &bull;
          </span>
          <span>{t("panel.hintSelect")}</span>
          <span className="mx-1 text-line-strong">
            &bull;
          </span>
          <span>{t("panel.hintClose")}</span>
        </div>

        <div
          ref={resultsRef}
          data-testid="search-panel-results"
          className="overflow-y-auto"
          style={{ flex: 1 }}
        >
          {permalink ? (
            // Missing must not hint at whether the message exists.
            <div
              data-testid="search-panel-permalink"
              className="flex items-center gap-3 px-4 py-3 font-mono text-secondary text-muted"
            >
              <LinkIcon size={14} className="flex-shrink-0" />
              {permalinkStatus === "missing" ? (
                <span data-testid="permalink-unresolved">
                  {t("panel.permalinkMissing")}
                </span>
              ) : (
                <span data-testid="permalink-resolving">{t("panel.permalinkResolving")}</span>
              )}
            </div>
          ) : filteredItems.length === 0 ? (
            <EmptyState background={false} testId="search-panel-empty">
              {query.trim()
                ? t("panel.noMatches")
                : t("panel.emptyHint")}
            </EmptyState>
          ) : (
            filteredItems.map((item, index) => {
              const isSelected = index === selectedIndex;
              return (
                <div
                  key={item.id}
                  ref={(el) => {
                    itemRefs.current[index] = el;
                  }}
                  data-testid="search-panel-result-item"
                  data-item-id={item.id}
                  className={`flex items-center gap-3 px-4 py-2.5 cursor-pointer transition-colors ${isSelected ? "bg-active" : ""}`}
                  style={{
                    borderInlineStart: `3px solid ${isSelected ? "var(--c-accent)" : "transparent"}`,
                  }}
                  // Pointer-down (#1529), except voice (auto-join is visible).
                  {...press<HTMLDivElement>(() => handleSelect(item), item.type === "voice" ? "click" : "press")}
                  onMouseEnter={() => setSelectedIndex(index)}
                >
                  <div
                    className={`flex-shrink-0 w-5 h-5 flex items-center justify-center ${isSelected ? "text-accent" : "text-dim"}`}
                  >
                    {item.type === "messages" ? (
                      <Search size={14} />
                    ) : item.type === "channel" ? (
                      <Hash size={14} />
                    ) : item.type === "voice" ? (
                      <Volume2 size={14} />
                    ) : item.type === "person" ? (
                      <PresenceAvatar
                        userId={item.userId}
                        avatarKey={item.avatarKey ?? null}
                        size={20}
                        alt={item.name}
                      />
                    ) : (
                      <SettingsIcon size={14} />
                    )}
                  </div>

                  <div className="flex-1 min-w-0">
                    <div
                      className={`font-sans text-body truncate flex items-center gap-2 ${isSelected ? "text-accent" : "text-fg"}`}
                    >
                      <span>{item.name}</span>
                      {item.type === "voice" && item.channelId === activeVoiceChannelId && (
                        <span className="font-mono text-secondary text-accent">{t(isTerminal ? "panel.liveTerminal" : "panel.live")}</span>
                      )}
                    </div>
                    <div
                      className="font-mono text-secondary truncate text-muted"
                    >
                      {item.breadcrumb}
                    </div>
                  </div>
                </div>
              );
            })
          )}
        </div>
      </div>
    </div>
  );
});
