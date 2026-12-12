// pollis://discord-claim?attestation=…|error=… (#2465): Pollis's Discord relay sends the browser
// back here after Discord's sign-in. The core checks the attestation against the claim it
// started and posts the claim to the group; this screen shows that in place, then goes back to
// the claims page it was started from.

import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { ActivityIndicator, View } from "react-native";
import { useLocalSearchParams, useRouter } from "expo-router";
import { observer } from "mobx-react-lite";
import { Screen, Header, Body, Button } from "../components/ui";
import { ErrorText } from "../components/groups/FormBits";
import { Text } from "../components/Text";
import { semantic, type as ty, space } from "../theme/tokens";
import { claimReturnKey, useCompleteDiscordClaim } from "../hooks/queries/useDiscordClaims";
import { finishStarted } from "../lib/authSheet";
import { useOpenConversation } from "../hooks/useOpenConversation";
import { pendingClaimStore } from "../stores/pendingClaimStore";
import { useThemeRerender } from "../components/theme";

function first(v: string | string[] | undefined): string | null {
  const s = Array.isArray(v) ? v[0] : v;
  return s ? s : null;
}

function DiscordClaimReturn() {
  useThemeRerender();
  const { t } = useTranslation("chat");
  const router = useRouter();
  const params = useLocalSearchParams<{ attestation?: string; error?: string }>();
  const complete = useCompleteDiscordClaim();
  const { openGroup } = useOpenConversation();
  const started = useRef(false);
  // Where the claim was started, read before the completion clears the pending claim.
  const [origin] = useState(() => {
    const p = pendingClaimStore.pending;
    return p ? { groupId: p.groupId, channel: p.conversationId } : null;
  });

  useEffect(() => {
    if (started.current) {
      return;
    }
    started.current = true;
    const input = { attestation: first(params.attestation) ?? undefined, error: first(params.error) ?? undefined };
    // Android delivers the link here as well as to the sign-in sheet, whose caller (the screen
    // the claim was begun from, still waiting on it) shows the outcome: this screen then only
    // gets out of the way. Either road may arrive first.
    const elsewhere = finishStarted(claimReturnKey(input)) || origin !== null;
    complete.mutate(input, {
      onSuccess: (claim) => {
        // Connect Discord from a moved group's invite (#1180): the claim joined them, so the
        // group is where they land, not this screen or the invite page under it.
        if (!elsewhere && claim.joined && claim.groupId) {
          openGroup(claim.groupId, { replace: true });
        }
      },
      onSettled: () => {
        if (elsewhere && router.canGoBack()) {
          router.back();
        }
      },
    });
  }, [complete, params.attestation, params.error, router, openGroup, origin]);

  const done = () => {
    if (router.canGoBack()) {
      router.back();
    } else if (origin) {
      router.replace({ pathname: "/group/discord-claims", params: { groupId: origin.groupId, channel: origin.channel } });
    } else {
      router.replace("/");
    }
  };

  let body: React.ReactNode;
  if (complete.isSuccess) {
    body = (
      <View style={{ gap: space.lg }} testID="discord-claim-done">
        <Text style={ty.heading}>{t("discordClaim.claimed")}</Text>
        <Button full variant="primary" testID="btn-discord-claim-done" onPress={done}>
          {t("common:actions.back")}
        </Button>
      </View>
    );
  } else if (complete.isError) {
    body = (
      <View style={{ gap: space.lg }} testID="discord-claim-failed">
        <Text style={ty.heading}>{t("discordClaim.failed")}</Text>
        <ErrorText testID="text-discord-claim-error">{(complete.error as Error | null)?.message ?? ""}</ErrorText>
        <Button full variant="primary" testID="btn-discord-claim-done" onPress={done}>
          {t("common:actions.back")}
        </Button>
      </View>
    );
  } else {
    body = (
      <View style={{ gap: space.lg }} testID="discord-claim-finishing">
        <View style={{ flexDirection: "row", alignItems: "center", gap: space.md }}>
          <ActivityIndicator color={semantic.accent} />
          <Text style={[ty.heading, { flex: 1 }]}>{t("discordClaim.waitingTitle")}</Text>
        </View>
      </View>
    );
  }

  return (
    <Screen testID="screen-discord-claim">
      <Header title={t("discordClaim.leadTitle")} onBack={complete.isPending ? undefined : done} />
      <Body contentContainerStyle={{ padding: space.xxl, gap: space.lg }}>{body}</Body>
    </Screen>
  );
}

export default observer(DiscordClaimReturn);
