import React from "react";
import { useTranslation } from "react-i18next";
import { NavRow } from "../ui/NavRow";
import { SettingsSection } from "../ui/SettingsSection";
import type { MoveSource, MoveStatus } from "../../types/discordMove";

interface MoveSourceListProps {
  sources: MoveSource[];
  status: MoveStatus;
  onOpen: (source: MoveSource) => void;
}

/**
 * Bring in history's sources (#1180, #2545): Discord in its own section with what it does, then
 * the file sources together under "Or from an export on this device". Discord runs here; the file
 * sources open the import page. A group moves from one Discord server only, so the Discord
 * section is gone once it has moved.
 */
export const MoveSourceList: React.FC<MoveSourceListProps> = ({ sources, status, onOpen }) => {
  const { t } = useTranslation("import");
  const discord = sources.find((s) => s.id === "discord" && status.state !== "finished");
  const files = sources.filter((s) => s.kind === "file" && s.id !== "discord");
  return (
    <div className="flex flex-col" data-testid="move-sources">
      {discord && (
        <SettingsSection
          testId="move-sources-discord"
          title={t("move.source.discordTitle")}
          description={t("move.source.discordDetail")}
        >
          <NavRow data-testid="move-source-discord" onClick={() => onOpen(discord)}>
            {t("move.source.discordRow")}
          </NavRow>
        </SettingsSection>
      )}
      {files.length > 0 && (
        <SettingsSection
          testId="move-sources-files"
          titleTestId="move-sources-files-title"
          title={discord ? t("move.source.filesTitle") : t("move.source.filesTitleAlone")}
        >
          <ul className="flex flex-col gap-2">
            {files.map((s) => (
              <li key={s.id}>
                <NavRow data-testid={`move-source-${s.id}`} onClick={() => onOpen(s)}>
                  {t(`sourceName.${s.id}`)}
                </NavRow>
              </li>
            ))}
          </ul>
        </SettingsSection>
      )}
    </div>
  );
};
