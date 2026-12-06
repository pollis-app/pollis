import React, { useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import type { AdminGrants, PairingAppView } from "../../types";
import { NO_NARROWING, applyNarrowing, grantCeiling, keyFingerprint, type GrantNarrowing } from "../../utils/botApps";
import { PageColumn } from "../ui/PageColumn";
import { SettingsSection } from "../ui/SettingsSection";
import { FormActions } from "../ui/FormActions";
import { Button } from "../ui/Button";
import { TextInput } from "../ui/TextInput";
import { AppSummary } from "./AppSummary";
import { AppMark } from "./AppMark";
import { AppAccess } from "./AppAccess";
import { AppTrustNote } from "./AppTrustNote";
import { botErrorText } from "./botErrorText";

interface PairingAppReviewProps {
  preview: PairingAppView;
  /** Adds the bot and approves the App with these grants; rejects with the core's error. */
  onAdd: (displayName: string, grants: AdminGrants) => Promise<void>;
  /** Back to typing a code. */
  onBack: () => void;
}

/**
 * The second step of Add a bot (#2383): the App the host filed with its pairing request, what it
 * asks for in plain language and the switches to narrow it, in the settings sections the bot page
 * uses (#2389). Adding the bot approves exactly this App with what is left on: there is no second
 * approval. A developer's test build says so in plain words. Busy from submit until it lands.
 */
export const PairingAppReview: React.FC<PairingAppReviewProps> = ({ preview, onAdd, onBack }) => {
  const { t } = useTranslation("channels");
  const { app } = preview;
  const [name, setName] = useState(app.manifest.name);
  const [narrowing, setNarrowing] = useState<GrantNarrowing>(NO_NARROWING);
  const [pending, setPending] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const ceiling = useMemo(
    () => grantCeiling(app.suggestedGrants, [], new Set(), app.manifest, preview.channels),
    [app, preview.channels],
  );
  const grants = applyNarrowing(ceiling, narrowing);
  const ready = name.trim().length > 0 && !pending;

  const submit = async (e: React.FormEvent<HTMLFormElement>) => {
    e.preventDefault();
    if (!ready) {
      return;
    }
    setPending(true);
    setError(null);
    try {
      await onAdd(name.trim(), grants);
    } catch (err) {
      setError(botErrorText(err, t, t("bots.create.failed")));
      setPending(false);
    }
  };

  return (
    <PageColumn as="form" onSubmit={submit} data-testid="add-bot-review">
      <SettingsSection
        titleTestId="add-bot-review-title"
        title={t("bots.create.reviewHeading", { app: app.manifest.name })}
        description={t("bots.create.reviewIntro", { app: app.manifest.name })}
      >
        <AppTrustNote testId="add-bot-trust" />
        {app.developerKey && (
          <p data-testid="add-bot-developer-note" className="text-body leading-relaxed text-dim">
            {t("bots.create.developerNote", { key: keyFingerprint(app.developerKey) })}
          </p>
        )}
        <AppSummary
          testId="add-bot-app-summary"
          manifest={app.manifest}
          appHash={app.developerKey ? null : app.appHash}
          developerKey={app.developerKey}
          source={app.source}
          marks={
            app.developerKey ? (
              <AppMark label={t("bots.app.marks.development")} data-testid="add-bot-development-mark" />
            ) : null
          }
        />
      </SettingsSection>
      <SettingsSection title={t("bots.app.access.heading")} description={t("bots.app.access.editHint")}>
        <AppAccess
          testId="add-bot-app-grants"
          manifest={app.manifest}
          grants={grants}
          ceiling={ceiling}
          narrowing={narrowing}
          onChange={setNarrowing}
          disabled={pending}
        />
      </SettingsSection>
      <TextInput
        data-testid="bot-name"
        label={t("bots.create.nameLabel")}
        value={name}
        onChange={setName}
        disabled={pending}
      />
      {error && (
        <p data-testid="bot-pair-error" role="alert" className="text-secondary text-danger">
          {error}
        </p>
      )}
      <FormActions cancel={{ testId: "add-bot-back", label: t("bots.create.back"), onClick: onBack, disabled: pending }}>
        <Button
          type="submit"
          data-testid="bot-pair-submit"
          disabled={!ready}
          isLoading={pending}
          loadingText={t("bots.create.submitting")}
        >
          {t("bots.create.submit")}
        </Button>
      </FormActions>
    </PageColumn>
  );
};
