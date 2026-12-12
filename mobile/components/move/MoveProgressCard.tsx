import { useState } from "react";
import { View } from "react-native";
import { useTranslation } from "react-i18next";
import { Text } from "../Text";
import { Card, Group, ListRow } from "../ui";
import { Icon } from "../icons";
import { Hint, ErrorText } from "../groups/FormBits";
import { ProgressBar } from "../auth/ProgressBar";
import { FinishMoveSheet, UndoMoveSheet } from "./MoveConfirmSheets";
import { semantic, type as ty, space } from "../../theme/tokens";
import { activeLocale } from "../../i18n";
import { joinList } from "../../i18n/list";
import { etaParts, fraction, type MoveStatus } from "../../lib/discordMove";
import { useRemindDiscordMove } from "../../hooks/queries/useDiscordMove";

function errorText(err: unknown, fallback: string): string {
  return (err as Error | null)?.message || fallback;
}

/** One counted line of the card: a label, "12 of 48" (or a bare count), and a bar when the total is known. */
function StatRow({
  label,
  done,
  total,
  testID,
}: {
  label: string;
  done: number;
  total: number | null;
  testID: string;
}) {
  const { t } = useTranslation("mobile");
  const n = (v: number) => v.toLocaleString(activeLocale());
  const value = total === null ? n(done) : t("move.progress.ofTotal", { done: n(done), total: n(total) });
  const f = fraction({ done, total });
  return (
    <View testID={testID} accessible accessibilityLabel={joinList(label, value)} style={{ gap: space.xs }}>
      <View style={{ flexDirection: "row", alignItems: "baseline", gap: space.md }}>
        <Text style={[ty.body, { flex: 1, color: semantic.text }]}>{label}</Text>
        <Text style={[ty.secondary, { color: semantic.dim }]}>{value}</Text>
      </View>
      {f !== null ? (
        <View importantForAccessibility="no-hide-descendants" accessibilityElementsHidden>
          <ProgressBar percent={Math.round(f * 100)} label={label} />
        </View>
      ) : null}
    </View>
  );
}

/**
 * The Discord progress card (#1180): channels, messages, files and people moved, updated as the
 * status changes; for admins, Remind on Discord, Finish move (a sheet with the lock switch, on by
 * default) and Remove everything from Discord (a sheet that asks first).
 */
export function MoveProgressCard({
  groupId,
  status,
  isAdmin,
}: {
  groupId: string;
  status: MoveStatus;
  isAdmin: boolean;
}) {
  const { t } = useTranslation("mobile");
  const remind = useRemindDiscordMove(groupId);
  const [sheet, setSheet] = useState<"finish" | "undo" | null>(null);
  const server = status.server_name ?? "Discord";
  const live = status.state === "live";
  const eta = live ? null : etaParts(status.eta_seconds);

  return (
    <View style={{ gap: space.lg }} testID="move-progress">
      <Card style={{ gap: space.xl }}>
        <View style={{ gap: space.sm }}>
          <Text style={ty.heading} testID="text-move-progress-title">
            {live ? t("move.progress.live", { server }) : t("move.progress.copying", { server })}
          </Text>
          <Text style={ty.secondary}>{live ? t("move.progress.liveLead") : t("move.progress.copyingLead")}</Text>
        </View>
        <StatRow
          testID="stat-move-channels"
          label={t("move.progress.channels")}
          done={status.channels.done}
          total={status.channels.total}
        />
        <StatRow
          testID="stat-move-messages"
          label={t("move.progress.messages")}
          done={status.messages.done}
          total={status.messages.total}
        />
        <StatRow
          testID="stat-move-files"
          label={t("move.progress.files")}
          done={status.files.done}
          total={status.files.total}
        />
        <StatRow
          testID="stat-move-people"
          label={t("move.progress.people")}
          done={status.people.moved}
          total={status.people.total}
        />
        {eta ? (
          <Text style={ty.secondary} testID="text-move-eta">
            {eta.unit === "minutes"
              ? t("move.progress.eta_minutes", { count: eta.count })
              : t("move.progress.eta_hours", { count: eta.count })}
          </Text>
        ) : null}
        {status.invite_pinned ? <Hint>{t("move.progress.invitePinned")}</Hint> : null}
      </Card>

      {isAdmin ? (
        <>
          <Group>
            <ListRow
              testID="btn-move-remind"
              glyph={<Icon.bell size={20} color={semantic.dim} />}
              name={remind.isPending ? t("move.progress.reminding") : t("move.progress.remind")}
              sub={remind.isSuccess ? t("move.progress.reminded") : t("move.progress.remindSub")}
              disabled={remind.isPending}
              onPress={() => remind.mutate(undefined)}
            />
            <ListRow
              testID="btn-move-finish"
              glyph={<Icon.check size={20} color={semantic.dim} />}
              name={t("move.progress.finish")}
              sub={t("move.progress.finishSub")}
              chevron
              onPress={() => setSheet("finish")}
            />
          </Group>
          {remind.isError ? (
            <ErrorText testID="text-move-remind-failed">
              {errorText(remind.error, t("move.progress.remindFailed"))}
            </ErrorText>
          ) : null}
          {/* Destructive, apart. */}
          <View style={{ paddingTop: space.xxl }}>
            <Group>
              <ListRow
                testID="btn-move-undo"
                glyph={<Icon.trash size={20} color={semantic.danger} />}
                name={t("move.progress.undo")}
                nameStyle={{ color: semantic.danger }}
                sub={t("move.progress.undoSub")}
                onPress={() => setSheet("undo")}
              />
            </Group>
          </View>
        </>
      ) : null}

      {sheet === "finish" ? (
        <FinishMoveSheet groupId={groupId} server={server} onClose={() => setSheet(null)} />
      ) : null}
      {sheet === "undo" ? <UndoMoveSheet groupId={groupId} server={server} onClose={() => setSheet(null)} /> : null}
    </View>
  );
}
