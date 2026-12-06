import React from "react";
import { useTranslation } from "react-i18next";
import { FormLead } from "../ui/FormLead";
import { activeLocale } from "../../utils/format";
import type { DiscordBackfill, DiscordBridgePreview } from "../../types";

interface DiscordConfiguredSummaryProps {
  guildName: string;
  /** The relay's current view; null while it loads or when it can't be reached. */
  preview: DiscordBridgePreview | null;
}

/** What forwarding does now (#1180): the server, its forwarded channels and the history choice. */
export const DiscordConfiguredSummary: React.FC<DiscordConfiguredSummaryProps> = ({ guildName, preview }) => {
  const { t } = useTranslation("channels");
  const forwarded = preview?.channels.filter((c) => c.selected) ?? [];
  const backfill: DiscordBackfill | null = preview?.backfill ?? null;
  let history = t("discord.configured.historyAll");
  if (backfill?.mode === "none") {
    history = t("discord.configured.historyNone");
  } else if (backfill?.mode === "since") {
    const date = new Date(backfill.sinceMs).toLocaleDateString(activeLocale(), { dateStyle: "medium" });
    history = t("discord.configured.historySince", { date });
  }
  return (
    <div className="flex flex-col gap-6" data-testid="discord-configured">
      <FormLead title={t("discord.configured.leadTitle", { name: guildName })}>
        {t("discord.configured.lead")}
      </FormLead>
      {preview && (
        <section className="flex flex-col gap-2">
          <h3 className="text-secondary text-muted">{t("discord.configured.channelsHeading")}</h3>
          <ul className="flex flex-col gap-1">
            {forwarded.map((c) => (
              <li key={c.discordChannelId} data-testid={`discord-forwarded-${c.discordChannelId}`} className="text-body text-fg">
                <bdi>{t("discord.channelName", { name: c.name })}</bdi>
              </li>
            ))}
          </ul>
          <p data-testid="discord-history-summary" className="text-secondary text-dim">
            {history}
          </p>
        </section>
      )}
    </div>
  );
};

