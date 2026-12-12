import React, { useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { FormLead } from "../ui/FormLead";
import { FormActions } from "../ui/FormActions";
import { Button } from "../ui/Button";
import { Switch } from "../ui/Switch";
import { Select } from "../ui/Select";
import { SectionHeader } from "../ui/SectionHeader";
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
 * The review step (#1180): every Discord channel, by category, with where it goes. Matches by
 * slug merge, the rest are created, private channels start off. The admin may change any of it.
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
      <p className="text-secondary text-muted" data-testid="move-review-server">
        {t("move.review.from", { server: preview.server.name })}
      </p>
      {sections.map((section, i) => (
        <section key={`${section.category ?? ""}:${i}`} className="flex flex-col gap-4">
          <SectionHeader>{section.category ?? t("move.review.noCategory")}</SectionHeader>
          {section.channels.map((c) => {
            const choice = choices[c.discord_id];
            return (
              <div key={c.discord_id} className="flex flex-col gap-2" data-testid={`move-channel-${c.discord_id}`}>
                <Switch
                  label={t("move.review.include", { name: c.name })}
                  description={c.private ? t("move.review.private") : undefined}
                  checked={choice.include}
                  disabled={isPending}
                  onChange={(on) => set(c.discord_id, { include: on })}
                  data-testid={`move-channel-include-${c.discord_id}`}
                />
                {choice.include && (
                  <div className="ps-12">
                    <Select
                      label={t("move.review.target")}
                      value={choice.target}
                      disabled={isPending}
                      onChange={(target) => set(c.discord_id, { target })}
                      data-testid={`move-channel-target-${c.discord_id}`}
                      options={[
                        { value: NEW_CHANNEL, label: t("move.review.targetNew", { slug: c.slug }) },
                        ...pollisChannels.map((p) => ({ value: p.id, label: t("move.review.targetExisting", { name: p.name }) })),
                      ]}
                    />
                  </div>
                )}
              </div>
            );
          })}
        </section>
      ))}
      <div className="flex flex-col gap-3">
        {preview.retention_warning && (
          <p className="text-secondary text-warning" role="note" data-testid="move-retention-warning">
            {t("move.review.retention")}
          </p>
        )}
        <p className="text-secondary text-muted" data-testid="move-review-count">
          {included > 0 ? t("move.review.count", { count: included }) : t("move.review.nothingSelected")}
        </p>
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
