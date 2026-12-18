import React, { useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { FormLead } from "../ui/FormLead";
import { FormActions } from "../ui/FormActions";
import { Button } from "../ui/Button";
import { Switch } from "../ui/Switch";
import { Select } from "../ui/Select";
import { SETTINGS_SECTION_HEADING } from "../ui/SettingsSection";
import type { MoveMappingEntry, MovePreview, MovePreviewChannel } from "../../types/discordMove";
import { initialChoices, mappingFrom, NEW_CHANNEL, type ChannelChoice } from "../../utils/discordMove";

interface MoveReviewProps {
  preview: MovePreview;
  /** The group's text channels a Discord channel may merge into. */
  pollisChannels: { id: string; name: string }[];
  isPending: boolean;
  error: string | null;
  onSubmit: (mapping: MoveMappingEntry[]) => void;
  cancel: { onClick: () => void; disabled?: boolean; label: string };
}

/**
 * The review step (#1180, #2545): a table of every Discord channel, under its category, with its
 * switch on the left and where it goes on the right; the count sits under the server's name.
 * Matches by slug merge, the rest are created, a private one as a secret channel. The admin may change
 * any of it, except that a channel private on Discord is only ever created, as a secret channel
 * (#2555), or skipped: merging it would show it to people who could not see it there.
 */
export const MoveReview: React.FC<MoveReviewProps> = ({ preview, pollisChannels, isPending, error, onSubmit, cancel }) => {
  const { t } = useTranslation("import");
  const [choices, setChoices] = useState<Record<string, ChannelChoice>>(() => initialChoices(preview.channels));
  const included = preview.channels.filter((c) => choices[c.discord_id]?.include).length;

  // Discord's order, under its categories.
  const sections = useMemo(() => {
    const out: { category: string | null; channels: MovePreviewChannel[] }[] = [];
    for (const c of preview.channels) {
      const last = out[out.length - 1];
      if (last && last.category === c.category) {
        last.channels.push(c);
      } else {
        out.push({ category: c.category, channels: [c] });
      }
    }
    return out;
  }, [preview.channels]);

  const set = (id: string, next: Partial<ChannelChoice>) =>
    setChoices((prev) => ({ ...prev, [id]: { ...prev[id], ...next } }));

  return (
    <div className="flex flex-col gap-8" data-testid="move-review">
      <FormLead title={t("move.review.title")}>{t("move.review.lead")}</FormLead>
      <div className="flex flex-col gap-1">
        <p className="text-secondary text-fg" data-testid="move-review-server">
          {t("move.review.from", { server: preview.server.name })}
        </p>
        <p className="text-secondary text-muted" data-testid="move-review-count" aria-live="polite">
          {included > 0 ? t("move.review.count", { count: included }) : t("move.review.nothingSelected")}
        </p>
      </div>
      <table className="w-full table-fixed border-collapse" data-testid="move-review-table">
        <colgroup>
          <col className="w-[55%]" />
          <col className="w-[45%]" />
        </colgroup>
        <thead>
          <tr>
            <th scope="col" className={`${SETTINGS_SECTION_HEADING} text-start pe-4`}>
              {t("move.review.columnChannel")}
            </th>
            <th scope="col" className={`${SETTINGS_SECTION_HEADING} text-start`}>
              {t("move.review.target")}
            </th>
          </tr>
        </thead>
        {sections.map((section, i) => (
          <tbody key={`${section.category ?? ""}:${i}`}>
            <tr>
              <th
                scope="colgroup"
                colSpan={2}
                className="pt-5 pb-1 text-start text-secondary font-medium text-muted"
                data-testid={`move-review-category-${i}`}
              >
                {section.category ?? t("move.review.noCategory")}
              </th>
            </tr>
            {section.channels.map((c) => {
              const choice = choices[c.discord_id];
              return (
                <tr key={c.discord_id} className="align-top" data-testid={`move-channel-${c.discord_id}`}>
                  <td className="pt-4 pb-2 pe-4 break-words">
                    <Switch
                      id={`move-channel-switch-${c.discord_id}`}
                      label={t("move.review.include", { name: c.name })}
                      description={c.private ? t("move.review.private") : undefined}
                      checked={choice.include}
                      disabled={isPending}
                      onChange={(on) => set(c.discord_id, { include: on })}
                      data-testid={`move-channel-include-${c.discord_id}`}
                    />
                  </td>
                  <td className="py-2">
                    {choice.include && c.private ? (
                      <p className="py-1.5 text-body text-fg" data-testid={`move-channel-target-${c.discord_id}`}>
                        {t("move.review.targetNewSecret", { slug: c.slug })}
                      </p>
                    ) : choice.include ? (
                      <Select
                        label={t("move.review.targetFor", { name: c.name })}
                        hideLabel
                        value={choice.target}
                        disabled={isPending}
                        onChange={(target) => set(c.discord_id, { target })}
                        data-testid={`move-channel-target-${c.discord_id}`}
                        options={[
                          { value: NEW_CHANNEL, label: t("move.review.targetNew", { slug: c.slug }) },
                          ...pollisChannels.map((p) => ({ value: p.id, label: t("move.review.targetExisting", { name: p.name }) })),
                        ]}
                      />
                    ) : (
                      <p className="py-1.5 text-body text-muted" data-testid={`move-channel-skipped-${c.discord_id}`}>
                        {t("move.review.skipped")}
                      </p>
                    )}
                  </td>
                </tr>
              );
            })}
          </tbody>
        ))}
      </table>
      <div className="flex flex-col gap-3">
        {preview.retention_warning && (
          <p className="text-secondary text-warning" role="note" data-testid="move-retention-warning">
            {t("move.review.retention")}
          </p>
        )}
        {error && (
          <p className="text-secondary text-danger" role="alert" data-testid="move-review-error">
            {error}
          </p>
        )}
        <FormActions cancel={{ onClick: cancel.onClick, disabled: cancel.disabled || isPending, label: cancel.label, testId: "move-review-cancel" }}>
          <Button
            data-testid="move-review-submit"
            disabled={included === 0 || isPending}
            isLoading={isPending}
            loadingText={t("move.review.submitting")}
            onClick={() => {
              if (!isPending && included > 0) {
                onSubmit(mappingFrom(preview.channels, choices));
              }
            }}
          >
            {t("move.review.submit")}
          </Button>
        </FormActions>
      </div>
    </div>
  );
};
