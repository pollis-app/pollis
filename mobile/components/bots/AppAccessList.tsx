import { useTranslation } from "react-i18next";
import { View } from "react-native";
import { Group, ListRow, Field } from "../ui";
import { ToggleRow } from "../self/ToggleRow";
import { LabeledField, Hint } from "../groups/FormBits";
import { Icon } from "../icons";
import { semantic, space } from "../../theme/tokens";
import {
  accessGroups,
  channelOn,
  draftHistory,
  egressOn,
  parseHistoryInput,
  type AccessGroup,
  type AdminGrants,
  type AppManifest,
  type GrantDraft,
  type GrantOptions,
} from "../../lib/botApps";

const GLYPHS: Record<AccessGroup["id"], keyof typeof Icon> = {
  reads: "hash",
  wakes: "bell",
  can: "send",
  internet: "globe",
  storage: "server",
};

/**
 * What an App can do (#2389), in grouped lists with one item per row and every channel listed
 * once: the channels it reads, how far back, what wakes it, what it may do, the internet hosts it
 * may contact (or none outside Pollis) and its storage. With `options` and `onChange` the channels,
 * history and hosts are the admin's controls, which can only take away from what the App asks for.
 */
export function AppAccessList({
  manifest,
  grants,
  options,
  draft,
  onChange,
  disabled,
  testID,
}: {
  manifest: AppManifest;
  grants: AdminGrants;
  options?: GrantOptions;
  draft?: GrantDraft;
  onChange?: (draft: GrantDraft) => void;
  disabled?: boolean;
  testID: string;
}) {
  const { t } = useTranslation("channels");
  const groups = accessGroups((key, opts) => t(key, opts) as string, manifest, grants);
  const editing = options && draft && onChange ? { options, draft, onChange } : null;

  const staticGroup = (g: AccessGroup) => {
    const Glyph = Icon[GLYPHS[g.id]];
    return (
      <Group key={g.id} title={g.title} testID={`${testID}-${g.id}`}>
        {g.items.map((item, i) => (
          <ListRow
            key={`${g.id}-${i}`}
            testID={`${testID}-${g.id}-${i}`}
            glyph={<Glyph size={18} color={semantic.dim} />}
            name={item}
            minHeight={44}
          />
        ))}
      </Group>
    );
  };

  if (!editing) {
    return <View testID={testID} style={{ gap: space.lg }}>{groups.map(staticGroup)}</View>;
  }

  const { options: opts, draft: d, onChange: change } = editing;
  const history = draftHistory(opts, d);
  const readsGroup = groups.find((g) => g.id === "reads");
  const historyLine = readsGroup?.items.find((_, i) => i === readsGroup.items.length - 1);
  return (
    <View testID={testID} style={{ gap: space.lg }}>
      {opts.channels.length === 0 ? (
        <Hint>{t("bots.app.access.noChannels")}</Hint>
      ) : (
        <Group title={t("bots.app.access.reads")} testID={`${testID}-reads`}>
          {opts.channels.map((c) => {
            const on = channelOn(opts, d, c.id);
            return (
              <ToggleRow
                key={c.id}
                testID={`${testID}-toggle-channel-${c.name}`}
                label={`#${c.name}`}
                on={on}
                disabled={disabled}
                onToggle={() => change({ ...d, channels: { ...d.channels, [c.id]: !on } })}
              />
            );
          })}
        </Group>
      )}
      {opts.maxHistory > 0 ? (
        <LabeledField label={t("bots.app.access.history", { max: opts.maxHistory })}>
          <Field
            testID={`${testID}-history`}
            accessibilityLabel={t("bots.app.access.history", { max: opts.maxHistory })}
            keyboardType="number-pad"
            editable={!disabled}
            value={String(history)}
            onChangeText={(text) => {
              const n = parseHistoryInput(text);
              if (n !== null) {
                change({ ...d, history: n });
              }
            }}
          />
        </LabeledField>
      ) : historyLine ? (
        <Hint>{historyLine}</Hint>
      ) : null}
      {groups.filter((g) => g.id === "wakes" || g.id === "can").map(staticGroup)}
      {opts.egress.length > 0 ? (
        <>
          <Group title={t("bots.app.access.contacts")} testID={`${testID}-internet`}>
            {opts.egress.map((host) => {
              const on = egressOn(opts, d, host);
              return (
                <ToggleRow
                  key={host}
                  testID={`${testID}-toggle-egress-${host}`}
                  label={host}
                  on={on}
                  disabled={disabled}
                  onToggle={() => change({ ...d, egress: { ...d.egress, [host]: !on } })}
                />
              );
            })}
          </Group>
          {opts.egress.every((host) => !egressOn(opts, d, host)) ? (
            <View testID={`${testID}-no-internet`}>
              <Hint>{t("bots.app.marks.noEgress")}</Hint>
            </View>
          ) : null}
        </>
      ) : (
        groups.filter((g) => g.id === "internet").map(staticGroup)
      )}
      {groups.filter((g) => g.id === "storage").map(staticGroup)}
    </View>
  );
}
