import { useEffect, useState } from "react";
import { View } from "react-native";
import { useTranslation } from "react-i18next";
import { useObserver } from "mobx-react-lite";
import { Text } from "../Text";
import { Button, Card } from "../ui";
import { ErrorText } from "../groups/FormBits";
import { semantic, type as ty, space } from "../../theme/tokens";
import { appStore } from "../../stores/appStore";
import { useDiscordMoveStatus, useImportedAuthors } from "../../hooks/queries/useDiscordMove";
import { useBeginDiscordClaim, useDiscordClaims } from "../../hooks/queries/useDiscordClaims";
import { isMovedGroup, showJoinPrompt } from "../../lib/discordMove";
import { readPromptDismissed, writePromptDismissed } from "./promptDismissal";
import { ClaimWaiting } from "./ClaimWaiting";

/**
 * The prompt on a moved group (#1180): "Connect Discord to show your old messages as yours", above
 * the channel list, until the member connects or taps Not now. Connecting opens Discord's sign-in
 * in the Discord app or the browser, and the prompt waits with Copy link (#2545); a Discord admin
 * comes back a Pollis admin, and is told so.
 */
export function ConnectDiscordPrompt({ groupId }: { groupId: string }) {
  const { t } = useTranslation("import");
  const selfId = useObserver(() => appStore.currentUser?.id ?? null);
  const status = useDiscordMoveStatus(groupId);
  const moved = isMovedGroup(status.data);
  const authors = useImportedAuthors(groupId, moved);
  const claims = useDiscordClaims(moved ? groupId : null);
  const begin = useBeginDiscordClaim(groupId);
  const [dismissed, setDismissed] = useState<boolean | null>(null);

  useEffect(() => {
    let live = true;
    setDismissed(null);
    if (selfId) {
      void readPromptDismissed(selfId, groupId).then((d) => {
        if (live) {
          setDismissed(d);
        }
      });
    }
    return () => {
      live = false;
    };
  }, [selfId, groupId]);

  const claimed = begin.data?.kind === "claimed" ? begin.data.claim : null;
  if (claimed) {
    return (
      <Card testID="move-prompt-done" style={{ gap: space.md, marginBottom: space.lg }}>
        <Text style={[ty.body, { color: semantic.text }]}>{t("move.prompt.done")}</Text>
        {claimed.admin ? <Text style={ty.secondary}>{t("move.join.admin")}</Text> : null}
        <Button variant="subtle" testID="btn-move-prompt-close" onPress={() => begin.reset()}>
          {t("common:actions.close")}
        </Button>
      </Card>
    );
  }
  const show =
    dismissed !== null &&
    !authors.isLoading &&
    showJoinPrompt({ status: status.data, authors: authors.data, selfId, dismissed, claims: claims.data });
  if (!show) {
    return null;
  }
  return (
    <Card testID="move-prompt" style={{ gap: space.lg, marginBottom: space.lg }}>
      <View style={{ gap: space.sm }}>
        <Text style={ty.heading}>{t("move.prompt.title")}</Text>
        <Text style={ty.secondary}>
          {t("move.prompt.lead", { server: status.data?.server_name ?? "Discord" })}
        </Text>
      </View>
      {begin.isError ? (
        <ErrorText testID="text-move-prompt-failed">
          {(begin.error as Error | null)?.message || t("move.prompt.failed")}
        </ErrorText>
      ) : null}
      {begin.isPending ? <ClaimWaiting testID="move-prompt-waiting" /> : null}
      <View style={{ flexDirection: "row", flexWrap: "wrap", gap: space.md, display: begin.isPending ? "none" : "flex" }}>
        <Button
          variant="primary"
          testID="btn-move-prompt-connect"
          loading={begin.isPending}
          disabled={begin.isPending}
          onPress={() =>
            begin.mutate(
              {},
              {
                onSuccess: (outcome) => {
                  // Claimed: the prompt is done for good, even before the group's authors
                  // list catches up with the claim.
                  if (outcome.kind === "claimed") {
                    setDismissed(true);
                    if (selfId) {
                      writePromptDismissed(selfId, groupId);
                    }
                  }
                },
              },
            )
          }
        >
          {begin.isPending ? t("move.prompt.connecting") : t("move.prompt.connect")}
        </Button>
        <Button
          variant="subtle"
          testID="btn-move-prompt-dismiss"
          disabled={begin.isPending}
          onPress={() => {
            setDismissed(true);
            if (selfId) {
              writePromptDismissed(selfId, groupId);
            }
          }}
        >
          {t("move.prompt.dismiss")}
        </Button>
      </View>
    </Card>
  );
}
