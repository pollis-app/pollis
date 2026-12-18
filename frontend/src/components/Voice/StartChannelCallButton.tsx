// The channel header's "Start a call" (#2557): only while the channel has no call, so it never
// doubles the call bar's Join.

import React from "react";
import { observer } from "mobx-react-lite";
import { useTranslation } from "react-i18next";
import { useNavigate } from "@tanstack/react-router";
import { Phone } from "lucide-react";

import { useChannelCall, type ChannelCallProps } from "../../hooks/useChannelCall";
import { joinChannelCall } from "../../voice/channelCall";
import { IconButton } from "../ui/IconButton";

export const StartChannelCallButton: React.FC<ChannelCallProps> = observer(({ groupId, channelId, channelName }) => {
  const { t } = useTranslation("voice");
  const navigate = useNavigate();
  const { inThisCall, count } = useChannelCall(channelId);
  if (inThisCall || count > 0) {
    return null;
  }
  return (
    <IconButton
      data-testid="channel-start-call"
      onClick={() => {
        joinChannelCall(groupId, channelId);
        navigate({ to: "/groups/$groupId/voice/$channelId", params: { groupId, channelId } });
      }}
      aria-label={t("channelCall.start")}
      title={`${t("channelCall.start")}: ${channelName}`}
      className="flex-shrink-0"
    >
      <Phone size={14} aria-hidden="true" />
    </IconButton>
  );
});
