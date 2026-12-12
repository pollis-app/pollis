import React from "react";
import { useTranslation } from "react-i18next";
import { NavRow } from "../ui/NavRow";
import { SectionHeader } from "../ui/SectionHeader";
import type { MoveSource, MoveStatus } from "../../types/discordMove";

interface MoveSourceListProps {
  sources: MoveSource[];
  status: MoveStatus;
  onOpen: (source: MoveSource) => void;
}

/**
 * Bring in history's sources (#1180): one row each, the same whatever the source. Discord runs
 * here; the file sources open the import page. A group moves from one Discord server only, so the
 * Discord row is gone once it has moved.
 */
export const MoveSourceList: React.FC<MoveSourceListProps> = ({ sources, status, onOpen }) => {
  const { t } = useTranslation("import");
  const shown = sources.filter((s) => !(s.id === "discord" && status.state === "finished"));
  return (
    <section className="flex flex-col gap-3" data-testid="move-sources">
      <SectionHeader>{t("move.sourcesTitle")}</SectionHeader>
      <ul className="flex flex-col gap-3">
        {shown.map((s) => (
          <li key={s.id} className="flex flex-col gap-1">
            <NavRow data-testid={`move-source-${s.id}`} onClick={() => onOpen(s)}>
              {t(`sourceName.${s.id}`)}
            </NavRow>
            <p className="px-4 text-secondary text-muted">
              {s.kind === "live" ? t("move.source.discordDetail") : t("move.source.fileDetail")}
            </p>
          </li>
        ))}
      </ul>
    </section>
  );
};
