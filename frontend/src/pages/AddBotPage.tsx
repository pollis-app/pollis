import React, { useState } from "react";
import { useTranslation } from "react-i18next";
import { useParams } from "@tanstack/react-router";
import { useFinishFlow } from "../hooks/useFinishFlow";
import { PageShell } from "../components/Layout/PageShell";
import { EmptyState } from "../components/ui/EmptyState";
import { BotPairingForm } from "../components/Bots/BotPairingForm";
import { PairingAppReview } from "../components/Bots/PairingAppReview";
import { useBotGroup, useCreateBot, usePreviewBotPairing } from "../hooks/queries/useBots";
import type { PairingAppView } from "../types";

/**
 * Add a bot (#1182, #2383): the person running the bot's App types the code it printed on its
 * first run; the page then shows that App, and adding the bot approves it in the same step.
 */
export const AddBotPage: React.FC = () => {
  const { t } = useTranslation("channels");
  const { finish } = useFinishFlow();
  const { groupId } = useParams({ from: "/groups/$groupId/bots/new" });
  const { group, isAdmin, isLoading } = useBotGroup(groupId);
  const previewPairing = usePreviewBotPairing();
  const createBot = useCreateBot();
  const [review, setReview] = useState<{ code: string; preview: PairingAppView } | null>(null);

  if (isLoading || !group) {
    return null;
  }

  const toBots = () => finish({ to: "/groups/$groupId/bots", params: { groupId } });

  return (
    <PageShell title={t("bots.create.pageTitle", { group: group.name })} scrollable>
      {!isAdmin ? (
        <EmptyState testId="bots-admin-only">{t("bots.adminOnly")}</EmptyState>
      ) : review ? (
        <PairingAppReview
          key={review.code}
          preview={review.preview}
          onBack={() => setReview(null)}
          onAdd={async (displayName, grants) => {
            const bot = await createBot.mutateAsync({
              groupId,
              code: review.code,
              displayName,
              appHash: review.preview.app.appHash,
              manifestHash: review.preview.app.manifestHash,
              grants,
            });
            finish({ to: "/groups/$groupId/bots/$botId", params: { groupId, botId: bot.userId } });
          }}
        />
      ) : (
        <BotPairingForm
          testId="add-bot-page"
          leadTitle={t("bots.create.leadTitle")}
          lead={t("bots.create.lead")}
          submitLabel={t("bots.create.continue")}
          submittingLabel={t("bots.create.checking")}
          failedLabel={t("bots.create.failed")}
          onSubmit={async (code) => {
            const preview = await previewPairing.mutateAsync({ groupId, code });
            setReview({ code, preview });
          }}
          cancel={{ testId: "add-bot-cancel", onClick: toBots }}
        />
      )}
    </PageShell>
  );
};
