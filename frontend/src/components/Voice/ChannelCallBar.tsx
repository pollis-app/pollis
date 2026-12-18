// A channel's call, above its messages (#2557): who is in it, and Join / Return / Leave.
// Every channel can host a call on desktop; opening the channel never joins it.

import React from "react";
import { observer } from "mobx-react-lite";
import { useTranslation } from "react-i18next";
import { useNavigate } from "@tanstack/react-router";
import { LogOut, Phone, PhoneCall } from "lucide-react";

import { useCallRoster } from "../../hooks/useCallRoster";
import { useChannelCall, type ChannelCallProps } from "../../hooks/useChannelCall";
import { joinChannelCall } from "../../voice/channelCall";
import { voiceSession } from "../../voice";
import { Avatar } from "../ui/Avatar";
import { IconButton } from "../ui/IconButton";
import { PillButton } from "../ui/PillButton";

/** At most this many faces; the count says the rest. */
const MAX_FACES = 5;

/** Shown while the channel's call is running, or while this device is in it. */
export const ChannelCallBar: React.FC<ChannelCallProps> = observer(({ groupId, channelId, channelName }) => {
  const { t } = useTranslation("voice");
  const navigate = useNavigate();
  const { inThisCall, count } = useChannelCall(channelId);
  const people = useCallRoster(channelId, groupId, count > 0);
  if (!inThisCall && count === 0) {
    return null;
  }
  const faces = people.slice(0, MAX_FACES);
  const openStage = () => navigate({ to: "/groups/$groupId/voice/$channelId", params: { groupId, channelId } });

  return (
    <div
      role="region"
      aria-label={t("channelCall.label")}
      data-testid="channel-call-bar"
      data-in-call={inThisCall ? "true" : "false"}
      className="flex items-center gap-2 px-4 py-1.5 flex-shrink-0 border-b border-line bg-surface text-secondary"
    >
      <PhoneCall size={14} aria-hidden="true" className="shrink-0 text-accent" />
      <span className="shrink-0 text-dim" data-testid="channel-call-count">
        {t("channels:group.inCall", { count: Math.max(count, people.length) })}
      </span>
      <ul className="flex min-w-0 flex-1 items-center gap-1.5" aria-label={t("sidebar.membersLabel")}>
        {faces.map((p) => (
          <li
            key={p.userId}
            data-testid={`channel-call-member-${p.userId}`}
            className="flex min-w-0 items-center gap-1 text-dim"
          >
            <Avatar avatarKey={p.avatarKey} size={16} alt="" />
            <bdi className="truncate max-w-[8rem]">{p.name}</bdi>
          </li>
        ))}
      </ul>
      {inThisCall ? (
        <>
          <PillButton
            data-testid="channel-call-return"
            accent="var(--c-accent)"
            onClick={openStage}
            title={t("bar.returnToCall")}
            aria-label={t("bar.returnToCall")}
          >
            <PhoneCall size={12} aria-hidden="true" />
            {t("bar.returnToCall")}
          </PillButton>
          <IconButton
            destructive
            data-testid="channel-call-leave"
            onClick={() => voiceSession.leave()}
            aria-label={t("controls.leaveChannel")}
            title={t("controls.leaveChannel")}
            className="flex-shrink-0"
          >
            <LogOut size={14} aria-hidden="true" className="rtl-unmirror" />
          </IconButton>
        </>
      ) : (
        <PillButton
          data-testid="channel-call-join"
          accent="var(--c-accent)"
          onClick={() => {
            joinChannelCall(groupId, channelId);
            openStage();
          }}
          title={t("channelCall.joinIn", { name: channelName })}
          aria-label={t("channelCall.joinIn", { name: channelName })}
        >
          <Phone size={12} aria-hidden="true" />
          {t("stage.joinVoice")}
        </PillButton>
      )}
    </div>
  );
});
