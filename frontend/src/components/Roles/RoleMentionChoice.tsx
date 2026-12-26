import React from "react";
import { useTranslation } from "react-i18next";
import { RadioList } from "../ui/RadioList";

interface RoleMentionChoiceProps {
  value: boolean;
  onChange: (mentionable: boolean) => void;
  disabled?: boolean;
  testId: string;
  /** Omitted where a section heading already names the choice. */
  showLabel?: boolean;
}

/**
 * Who may mention a role (#294), as New role and a role's page ask it: a pick-one radio list, the
 * labelled `RadioList` New channel uses for who can see a channel.
 */
export const RoleMentionChoice: React.FC<RoleMentionChoiceProps> = ({ value, onChange, disabled = false, testId, showLabel = true }) => {
  const { t } = useTranslation("channels");
  return (
    <div className="flex flex-col gap-2">
      {showLabel && (
        <p className="text-secondary font-sans font-medium text-fg">{t("roles.mention.label")}</p>
      )}
      <RadioList
        aria-label={t("roles.mention.label")}
        data-testid={testId}
        value={value ? "anyone" : "admins"}
        onChange={(v) => onChange(v === "anyone")}
        options={[
          { value: "anyone", label: t("roles.mention.anyone"), detail: t("roles.mention.anyoneDetail"), disabled },
          { value: "admins", label: t("roles.mention.admins"), detail: t("roles.mention.adminsDetail"), disabled },
        ]}
      />
    </div>
  );
};
