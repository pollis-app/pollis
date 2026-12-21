import React from "react";
import { useTranslation } from "react-i18next";
import { RadioList } from "../ui/RadioList";

interface TagMentionChoiceProps {
  value: boolean;
  onChange: (mentionable: boolean) => void;
  disabled?: boolean;
  testId: string;
  /** Omitted where a section heading already names the choice. */
  showLabel?: boolean;
}

/**
 * Who may mention a tag (#294), as New tag and a tag's page ask it: a pick-one radio list, the
 * labelled `RadioList` New channel uses for who can see a channel.
 */
export const TagMentionChoice: React.FC<TagMentionChoiceProps> = ({ value, onChange, disabled = false, testId, showLabel = true }) => {
  const { t } = useTranslation("channels");
  return (
    <div className="flex flex-col gap-2">
      {showLabel && (
        <p className="text-secondary font-sans font-medium text-fg">{t("tags.mention.label")}</p>
      )}
      <RadioList
        aria-label={t("tags.mention.label")}
        data-testid={testId}
        value={value ? "anyone" : "admins"}
        onChange={(v) => onChange(v === "anyone")}
        options={[
          { value: "anyone", label: t("tags.mention.anyone"), detail: t("tags.mention.anyoneDetail"), disabled },
          { value: "admins", label: t("tags.mention.admins"), detail: t("tags.mention.adminsDetail"), disabled },
        ]}
      />
    </div>
  );
};
