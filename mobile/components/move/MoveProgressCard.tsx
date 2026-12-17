import { useState } from "react";
import { View } from "react-native";
import { useTranslation } from "react-i18next";
import { Text } from "../Text";
import { Button, Card, Group, ListRow } from "../ui";
import { Icon } from "../icons";
import { Hint, ErrorText } from "../groups/FormBits";
import { ProgressBar } from "../auth/ProgressBar";
import { FinishMoveSheet, UndoMoveSheet } from "./MoveConfirmSheets";
import { semantic, type as ty, space } from "../../theme/tokens";
import { activeLocale } from "../../i18n";
import { joinList } from "../../i18n/list";
import { etaMinutes, fraction, type MoveStatus } from "../../lib/discordMove";
import { useRemindDiscordMove } from "../../hooks/queries/useDiscordMove";

export function errorText(err: unknown, fallback: string): string {
  return (err as Error | null)?.message || fallback;
}

/** One counted line of the card: a label, "12 of 48" (or "12 so far"), and a bar once the total is known. */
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
  const { t } = useTranslation("import");
  const n = (v: number) => v.toLocaleString(activeLocale());
  const value =
    total === null ? t("move.progress.soFar", { done: n(done) }) : t("move.progress.ofTotal", { done: n(done), total: n(total) });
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
 * The Discord progress card (#1180): channels, messages, files and people moved, redrawn whenever
 * the status changes; for admins, one action row (#2545): Finish move, the primary (a sheet with
 * the lock switch, on by default), Remind on Discord under it, and apart from both, destructive,
 * Delete copied history (a sheet that asks first; nothing on Discord changes).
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
  const { t } = useTranslation("import");
  const remind = useRemindDiscordMove(groupId);
  const [sheet, setSheet] = useState<"finish" | "undo" | null>(null);
  const server = status.server_name ?? "Discord";
  const live = status.state === "live";
  const eta = live ? null : etaMinutes(status.eta_seconds);

  return (
    <View style={{ gap: space.lg }} testID="move-progress">
      <Card style={{ gap: space.xl }}>
        <View style={{ gap: space.sm }}>
          <Text style={ty.heading} testID="text-move-progress-title">
            {live ? t("move.progress.liveTitle", { server }) : t("move.progress.copyingTitle", { server })}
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
        {eta !== null ? (
          <Text style={ty.secondary} testID="text-move-eta">
            {eta === 0 ? t("move.progress.etaSoon") : t("move.progress.eta", { count: eta })}
          </Text>
        ) : null}
        <Hint>{status.invite_pinned ? t("move.progress.invitePinned") : t("move.progress.inviteWaiting")}</Hint>
      </Card>

      {isAdmin ? (
        <>
          <View style={{ gap: space.md }} testID="move-actions">
            <Button
              full
              variant="primary"
              testID="btn-move-finish"
              icon={<Icon.check size={20} />}
              onPress={() => setSheet("finish")}
            >
              {t("move.progress.finish")}
            </Button>
            <Button
              full
              variant="secondary"
              testID="btn-move-remind"
              icon={<Icon.bell size={20} />}
              loading={remind.isPending}
              onPress={() => remind.mutate(undefined)}
            >
              {remind.isPending ? t("move.progress.reminding") : t("move.progress.remind")}
            </Button>
            {remind.isSuccess ? (
              <View testID="text-move-reminded">
                <Hint>{t("move.progress.reminded")}</Hint>
              </View>
            ) : null}
            {remind.isError ? (
              <ErrorText testID="text-move-remind-failed">
                {errorText(remind.error, t("move.progress.remindFailed"))}
              </ErrorText>
            ) : null}
          </View>
          {/* Destructive, apart, under its own heading (#2545). */}
          <View style={{ paddingTop: space.xxl, gap: space.sm }} testID="move-undo-section">
            <Group title={t("move.progress.undoHeading")}>
              <ListRow
                testID="btn-move-undo"
                glyph={<Icon.trash size={20} color={semantic.danger} />}
                name={t("move.progress.undo")}
                nameStyle={{ color: semantic.danger }}
                onPress={() => setSheet("undo")}
              />
            </Group>
            <Hint>{t("move.progress.undoLead")}</Hint>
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
