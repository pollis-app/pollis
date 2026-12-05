import React, { useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import type { AdminGrants, PairingAppView } from "../../types";
import { NO_NARROWING, applyNarrowing, grantCeiling, type GrantNarrowing } from "../../utils/botApps";
import { PageColumn } from "../ui/PageColumn";
import { FormLead } from "../ui/FormLead";
import { FormActions } from "../ui/FormActions";
import { Button } from "../ui/Button";
import { TextInput } from "../ui/TextInput";
import { AppSummary } from "./AppSummary";
import { AppMark } from "./AppMark";
import { AppCapabilities } from "./AppCapabilities";
import { GrantControls } from "./GrantControls";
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
 * asks for in plain language and the switches to narrow it. Adding the bot approves exactly this
 * App with what is left on: there is no second approval. Busy from submit until it lands.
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
      <FormLead title={t("bots.create.reviewTitle")}>{t("bots.create.reviewLead")}</FormLead>
      <AppSummary
        testId="add-bot-app-summary"
        manifest={app.manifest}
        appHash={app.developerKey ? null : app.appHash}
        developerKey={app.developerKey}
        source={preview.deviceName ? t("bots.create.fromMachine", { machine: preview.deviceName }) : null}
        marks={
          app.developerKey ? (
            <AppMark label={t("bots.app.marks.development")} data-testid="add-bot-development-mark" />
          ) : null
        }
      />
      <AppCapabilities testId="add-bot-app-can" manifest={app.manifest} grants={grants} />
      <GrantControls
        testId="add-bot-app-grants"
        ceiling={ceiling}
        narrowing={narrowing}
        onChange={setNarrowing}
        disabled={pending}
      />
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
