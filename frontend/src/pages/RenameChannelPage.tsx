import React from "react";
import { useTranslation } from "react-i18next";
import { useParams } from "@tanstack/react-router";
import { useFinishFlow } from "../hooks/useFinishFlow";
import { PageShell } from "../components/Layout/PageShell";
import { RenameEntity } from "./RenameEntity";

export const RenameChannelPage: React.FC = () => {
  const { t } = useTranslation("channels");
  const { finish } = useFinishFlow();
  const { groupId, channelId } = useParams({ from: "/groups/$groupId/channels/$channelId/rename" });

  return (
    <PageShell title={t("renameChannel.pageTitle")}>
      <RenameEntity
        kind="channel"
        groupId={groupId}
        channelId={channelId}
        onSuccess={() => {
          finish({ to: "/groups/$groupId/channels/$channelId", params: { groupId, channelId } });
        }}
      />
    </PageShell>
  );
};
