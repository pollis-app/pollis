import React, { useState } from "react";
import { useTranslation } from "react-i18next";
import { FormLead } from "../ui/FormLead";
import { FormActions, type FormCancel } from "../ui/FormActions";
import { Button } from "../ui/Button";
import { Switch } from "../ui/Switch";
import { RadioList } from "../ui/RadioList";
import { TextInput } from "../ui/TextInput";
import {
  backfillToForm,
  canApply,
  formToBackfill,
  groupByCategory,
  initialSelection,
  toggleSelection,
  type BackfillChoice,
  type BackfillForm,
} from "../../utils/discordBridge";
import type { DiscordBridgeApplyInput, DiscordBridgePreview } from "../../types";

interface DiscordPreviewFormProps {
  preview: DiscordBridgePreview;
  /** Forwarding already runs: the action saves changes, and Cancel goes back to the summary. */
  editing: boolean;
  isPending: boolean;
  error: string | null;
  onApply: (input: DiscordBridgeApplyInput) => void;
  cancel?: FormCancel;
}

/**
 * The Discord server's channels and the history choice (#1180): a switch per channel under its
 * Discord category, marked when it will be a new Pollis channel or is private on Discord; the
 * history as a radio list; the visibility notice; then "Start forwarding".
 */
export const DiscordPreviewForm: React.FC<DiscordPreviewFormProps> = ({
  preview,
  editing,
  isPending,
  error,
  onApply,
  cancel,
}) => {
  const { t } = useTranslation("channels");
  const [selection, setSelection] = useState<string[]>(() => initialSelection(preview.channels));
  const [history, setHistory] = useState<BackfillForm>(() => backfillToForm(preview.backfill));
  const groups = groupByCategory(preview.channels);
  const ready = canApply(selection, history);

  const submit = () => {
    const backfill = formToBackfill(history);
    if (!ready || !backfill || isPending) {
      return;
    }
    onApply({ channels: selection, backfill });
  };

  return (
    <div className="flex flex-col gap-8" data-testid="discord-preview-form">
      <FormLead title={<bdi data-testid="discord-guild-name">{preview.guild?.name ?? ""}</bdi>}>
        {t("discord.preview.channelsLead")}
      </FormLead>

      {preview.channels.length === 0 ? (
        <p data-testid="discord-no-channels" className="text-body text-muted">
          {t("discord.preview.noChannels")}
        </p>
      ) : (
        <div className="flex flex-col gap-6" data-testid="discord-channels">
          {groups.map((group) => (
            <section key={group.category ?? ""} className="flex flex-col gap-3">
              <h3 className="text-secondary text-muted">
                {group.category ? <bdi>{group.category}</bdi> : t("discord.preview.noCategory")}
              </h3>
              {group.channels.map((channel) => {
                const on = selection.includes(channel.discordChannelId);
                return (
                  <div
                    key={channel.discordChannelId}
                    className="flex flex-col gap-1"
                    data-testid={`discord-channel-${channel.discordChannelId}`}
                  >
                    <div className="flex flex-wrap items-center gap-2">
                      <Switch
                        id={`discord-channel-${channel.discordChannelId}`}
                        label={t("discord.channelName", { name: channel.name })}
                        checked={on}
                        disabled={isPending}
                        onChange={(next) =>
                          setSelection((sel) => toggleSelection(preview.channels, sel, channel.discordChannelId, next))
                        }
                        data-testid={`discord-channel-toggle-${channel.discordChannelId}`}
                      />
                      {channel.pollisChannelId === null && (
                        <span
                          data-testid={`discord-channel-new-${channel.discordChannelId}`}
                          className="rounded-full bg-surface-high px-2 text-meta text-dim"
                        >
                          {t("discord.preview.newChannel")}
                        </span>
                      )}
                    </div>
                    {channel.privateOnDiscord && (
                      <p
                        data-testid={`discord-channel-private-${channel.discordChannelId}`}
                        className="ms-12 text-secondary text-warning"
                      >
                        {t("discord.preview.privateWarning")}
                      </p>
                    )}
                  </div>
                );
              })}
            </section>
          ))}
        </div>
      )}

      <section className="flex flex-col gap-3">
        <h3 className="text-secondary text-muted">{t("discord.preview.historyLabel")}</h3>
        <RadioList
          aria-label={t("discord.preview.historyLabel")}
          data-testid="discord-history"
          value={history.choice}
          onChange={(choice) => setHistory((h) => ({ ...h, choice: choice as BackfillChoice }))}
          options={[
            { value: "all", label: t("discord.preview.historyAll") },
            { value: "since", label: t("discord.preview.historySince") },
            { value: "none", label: t("discord.preview.historyNone") },
          ]}
        />
        {history.choice === "since" && (
          <TextInput
            type="date"
            label={t("discord.preview.dateLabel")}
            value={history.date}
            onChange={(date) => setHistory((h) => ({ ...h, date }))}
            disabled={isPending}
            data-testid="discord-history-date"
          />
        )}
      </section>

      <div className="flex flex-col gap-2">
        <p data-testid="discord-visibility-notice" className="text-body text-dim">
          {t("discord.preview.visibility")}
        </p>
        <p data-testid="discord-speed" className="text-secondary text-muted">
          {t("discord.preview.speed")}
        </p>
      </div>

      {error && (
        <p data-testid="discord-apply-error" role="alert" className="text-secondary text-danger">
          {error}
        </p>
      )}

      <FormActions cancel={cancel}>
        <Button
          data-testid="discord-apply"
          onClick={submit}
          disabled={!ready || isPending}
          isLoading={isPending}
          loadingText={editing ? t("discord.preview.saving") : t("discord.preview.submitting")}
        >
          {editing ? t("discord.preview.saveChanges") : t("discord.preview.submit")}
        </Button>
      </FormActions>
    </div>
  );
};
