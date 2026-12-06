import React, { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import type { AdminGrants, AppManifest } from "../../types";
import { appAccess, type GrantNarrowing } from "../../utils/botApps";
import { Checkbox } from "../ui/Checkbox";
import { Switch } from "../ui/Switch";
import { TextInput } from "../ui/TextInput";
import { actionLineText, channelLabel, formatBytes, historyText, triggerLineText } from "./appText";

interface AppAccessProps {
  manifest: AppManifest;
  /** What it gets now: the narrowed grants (or the approved ones). */
  grants: AdminGrants;
  /** The most an approval may grant; every control only takes away from it. */
  ceiling: AdminGrants;
  /** With both, the channels, history and hosts are controls; without, plain lines. */
  narrowing?: GrantNarrowing;
  onChange?: (n: GrantNarrowing) => void;
  disabled?: boolean;
  testId: string;
}

function toggle(list: ReadonlyArray<string>, item: string, drop: boolean): string[] {
  const rest = list.filter((x) => x !== item);
  return drop ? [...rest, item] : rest;
}

const Facts: React.FC<{ label: string; testId: string; children: React.ReactNode }> = ({ label, testId, children }) => (
  <div className="flex flex-col gap-2" data-testid={testId}>
    <h3 className="text-secondary font-medium text-fg">{label}</h3>
    {children}
  </div>
);

const Lines: React.FC<{ items: ReadonlyArray<string>; testId?: string }> = ({ items, testId }) => (
  <ul className="flex flex-col gap-1" data-testid={testId}>
    {items.map((item) => (
      <li key={item} className="text-body text-dim">
        {item}
      </li>
    ))}
  </ul>
);

/**
 * What an App can do (#2389), one item per line and every channel listed once: the channels it
 * reads (switches to drop them while approving or editing), how far back, what wakes it, what it
 * may do, the internet hosts it may contact (or none outside Pollis) and its storage. Nothing here
 * can grant more than `ceiling`; events and actions stay as the manifest gives them.
 */
export const AppAccess: React.FC<AppAccessProps> = ({
  manifest,
  grants,
  ceiling,
  narrowing,
  onChange,
  disabled,
  testId,
}) => {
  const { t } = useTranslation("channels");
  const access = appAccess(manifest, grants);
  const editing = narrowing !== undefined && onChange !== undefined;
  const history = narrowing?.history ?? ceiling.history;
  const [historyInput, setHistoryInput] = useState(String(history));

  // A new ceiling (a widening turned on or off) can move the shown value.
  useEffect(() => {
    setHistoryInput(String(history));
  }, [history]);

  const setHistory = (text: string) => {
    setHistoryInput(text);
    const n = Number.parseInt(text, 10);
    if (Number.isNaN(n) || !narrowing || !onChange) {
      return;
    }
    onChange({ ...narrowing, history: Math.max(0, Math.min(ceiling.history, n)) });
  };

  return (
    <div className="flex flex-col gap-6" data-testid={testId}>
      <Facts label={t("bots.app.access.reads")} testId={`${testId}-reads`}>
        {editing ? (
          ceiling.channels.length === 0 ? (
            <p className="text-body text-dim">{t("bots.app.access.noChannels")}</p>
          ) : (
            <fieldset className="flex flex-col gap-2" disabled={disabled}>
              <legend className="sr-only">{t("bots.app.access.reads")}</legend>
              {ceiling.channels.map((c) => (
                <Checkbox
                  key={c.id}
                  data-testid={`${testId}-channel-${c.id}`}
                  label={`#${c.name}`}
                  checked={!narrowing.droppedChannelIds.includes(c.id)}
                  disabled={disabled}
                  onChange={(on) =>
                    onChange({ ...narrowing, droppedChannelIds: toggle(narrowing.droppedChannelIds, c.id, !on) })
                  }
                />
              ))}
            </fieldset>
          )
        ) : access.channels.length === 0 ? (
          <p className="text-body text-dim">{t("bots.app.access.readsNothing")}</p>
        ) : (
          <Lines testId={`${testId}-channels`} items={access.channels.map((c) => channelLabel(t, c))} />
        )}
        {editing && ceiling.history > 0 ? (
          <TextInput
            type="number"
            data-testid={`${testId}-history`}
            label={t("bots.app.access.history", { max: ceiling.history })}
            value={historyInput}
            disabled={disabled}
            onChange={setHistory}
          />
        ) : (
          <p data-testid={`${testId}-history-line`} className="text-body text-dim">
            {historyText(t, access.history)}
          </p>
        )}
        {access.edited && <p className="text-body text-dim">{t("bots.app.access.edited")}</p>}
      </Facts>

      {access.triggers.length > 0 && (
        <Facts label={t("bots.app.access.wakes")} testId={`${testId}-wakes`}>
          <Lines items={access.triggers.map((k) => triggerLineText(t, k))} />
        </Facts>
      )}

      <Facts label={t("bots.app.access.can")} testId={`${testId}-can`}>
        {access.actions.length === 0 ? (
          <p className="text-body text-dim">{t("bots.app.access.canNothing")}</p>
        ) : (
          <Lines items={access.actions.map((k) => actionLineText(t, k))} />
        )}
      </Facts>

      {editing && ceiling.egress.length > 0 ? (
        <Facts label={t("bots.app.access.contacts")} testId={`${testId}-internet`}>
          <fieldset className="flex flex-col gap-2" disabled={disabled}>
            <legend className="sr-only">{t("bots.app.access.contacts")}</legend>
            {ceiling.egress.map((host) => (
              <Switch
                key={host}
                id={`${testId}-egress-${host}`}
                data-testid={`${testId}-egress-${host}`}
                label={host}
                checked={!narrowing.droppedEgress.includes(host)}
                disabled={disabled}
                onChange={(on) => onChange({ ...narrowing, droppedEgress: toggle(narrowing.droppedEgress, host, !on) })}
              />
            ))}
          </fieldset>
          {access.egress.length === 0 && (
            <p data-testid={`${testId}-no-internet`} className="text-body text-dim">
              {t("bots.app.marks.noEgress")}
            </p>
          )}
        </Facts>
      ) : access.egress.length > 0 ? (
        <Facts label={t("bots.app.access.contacts")} testId={`${testId}-internet`}>
          <Lines testId={`${testId}-contacts`} items={access.egress} />
        </Facts>
      ) : (
        <Facts label={t("bots.app.access.internet")} testId={`${testId}-internet`}>
          <p data-testid={`${testId}-no-internet`} className="text-body text-dim">
            {t("bots.app.marks.noEgress")}
          </p>
        </Facts>
      )}

      {access.quota > 0 && (
        <Facts label={t("bots.app.access.storage")} testId={`${testId}-storage`}>
          <p className="text-body text-dim">{t("bots.app.access.keeps", { size: formatBytes(access.quota) })}</p>
        </Facts>
      )}
    </div>
  );
};
