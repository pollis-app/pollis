import { useState } from "react";
import { useTranslation } from "react-i18next";
import { Text } from "../Text";
import { SheetOverlay } from "../chat/SheetOverlay";
import { Button, Group, ListRow } from "../ui";
import { ToggleRow } from "../self/ToggleRow";
import { Icon } from "../icons";
import { ErrorText } from "../groups/FormBits";
import { semantic, type as ty } from "../../theme/tokens";
import { useFinishDiscordMove, useUndoDiscordMove } from "../../hooks/queries/useDiscordMove";

function errorText(err: unknown, fallback: string): string {
  return (err as Error | null)?.message || fallback;
}

/** Finish move (#1180): the question, what happens, the lock switch (on by default) and one button. */
export function FinishMoveSheet({ groupId, server, onClose }: { groupId: string; server: string; onClose: () => void }) {
  const { t } = useTranslation("import");
  const [lock, setLock] = useState(true);
  const finish = useFinishDiscordMove(groupId);
  return (
    <SheetOverlay title={t("move.progress.finishQuestion", { server })} onClose={onClose} testID="sheet-move-finish">
      <Text style={ty.secondary}>{t("move.progress.finishLead")}</Text>
      <Group surface="high">
        <ToggleRow
          testID="toggle-move-lock"
          label={t("move.progress.lock")}
          sub={t("move.progress.lockDetail")}
          on={lock}
          disabled={finish.isPending}
          onToggle={() => setLock((v) => !v)}
        />
      </Group>
      {finish.isError ? (
        <ErrorText testID="text-move-finish-failed">{errorText(finish.error, t("move.progress.finishFailed"))}</ErrorText>
      ) : null}
      <Button
        full
        variant="primary"
        testID="btn-move-finish-confirm"
        loading={finish.isPending}
        disabled={finish.isPending}
        onPress={() => finish.mutate(lock, onClose)}
      >
        {finish.isPending ? t("move.progress.finishing") : t("move.progress.finish")}
      </Button>
    </SheetOverlay>
  );
}

/** Remove everything from Discord (Undo): the question as the title and one red row; Close cancels. */
export function UndoMoveSheet({ groupId, server, onClose }: { groupId: string; server: string; onClose: () => void }) {
  const { t } = useTranslation("import");
  const undo = useUndoDiscordMove(groupId);
  return (
    <SheetOverlay title={t("move.progress.undoQuestion", { server })} onClose={onClose} testID="sheet-move-undo">
      <Text style={ty.secondary}>{t("move.progress.undoConsequence")}</Text>
      <Group surface="high">
        <ListRow
          testID="btn-move-undo-confirm"
          glyph={<Icon.trash size={22} color={semantic.danger} />}
          name={undo.isPending ? t("move.progress.undoing") : t("move.progress.undo")}
          nameStyle={{ color: semantic.danger }}
          disabled={undo.isPending}
          onPress={() => undo.mutate(onClose)}
        />
      </Group>
      {undo.isError ? (
        <ErrorText testID="text-move-undo-failed">{errorText(undo.error, t("move.progress.undoFailed"))}</ErrorText>
      ) : null}
    </SheetOverlay>
  );
}
