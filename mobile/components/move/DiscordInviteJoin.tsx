import { View } from "react-native";
import { useTranslation } from "react-i18next";
import { Text } from "../Text";
import { Button } from "../ui";
import { ErrorText } from "../groups/FormBits";
import { semantic, type as ty, space } from "../../theme/tokens";
import { useBeginDiscordClaim, type DiscordClaimResult } from "../../hooks/queries/useDiscordClaims";
import { useRequestGroupAccess } from "../../hooks/queries";
import { ClaimWaiting } from "./ClaimWaiting";

/**
 * An invite a moved group pinned on Discord (#1180) admits by Connect Discord: the claim proves the
 * person is on that server, joins them, and shows their old messages as theirs. Without access to
 * that Discord account they ask an admin instead (the ordinary join request).
 */
export function DiscordInviteJoin({
  token,
  groupId,
  groupName,
  serverName,
  onJoined,
}: {
  token: string;
  groupId: string;
  groupName: string;
  serverName: string;
  onJoined: (claim: DiscordClaimResult) => void;
}) {
  const { t } = useTranslation("import");
  const claim = useBeginDiscordClaim(groupId);
  const ask = useRequestGroupAccess();
  return (
    <View style={{ gap: space.lg }} testID="discord-invite-join">
      <Text style={[ty.body, { color: semantic.dim, textAlign: "center" }]}>
        {t("move.join.lead", { group: groupName, server: serverName })}
      </Text>
      {claim.isError ? (
        <ErrorText testID="text-discord-invite-failed">
          {(claim.error as Error | null)?.message || t("move.join.failed")}
        </ErrorText>
      ) : null}
      <Button
        full
        variant="primary"
        testID="btn-discord-invite-connect"
        loading={claim.isPending}
        disabled={claim.isPending}
        onPress={() =>
          claim.mutate(
            { inviteToken: token },
            {
              onSuccess: (outcome) => {
                if (outcome.kind === "claimed") {
                  onJoined(outcome.claim);
                }
              },
            },
          )
        }
      >
        {claim.isPending ? t("move.join.connecting") : t("move.join.connect")}
      </Button>
      {claim.isPending ? <ClaimWaiting testID="discord-invite-waiting" /> : null}
      {ask.isSuccess ? (
        <View testID="text-discord-invite-asked">
          <Text style={[ty.secondary, { textAlign: "center" }]}>{t("move.join.requested")}</Text>
        </View>
      ) : (
        <View style={{ gap: space.sm, alignItems: "center" }}>
          <Text style={[ty.secondary, { textAlign: "center" }]}>{t("move.join.noAccess")}</Text>
          <Button
            variant="subtle"
            testID="btn-discord-invite-ask-admin"
            loading={ask.isPending}
            disabled={ask.isPending || claim.isPending}
            onPress={() => ask.mutate(groupId)}
          >
            {t("move.join.askAdmin")}
          </Button>
        </View>
      )}
      {ask.isError ? (
        <ErrorText testID="text-discord-invite-ask-failed">
          {(ask.error as Error | null)?.message || t("move.join.askFailed")}
        </ErrorText>
      ) : null}
    </View>
  );
}
