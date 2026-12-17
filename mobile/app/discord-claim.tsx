// pollis://discord-claim?n=<nonce> (#2465, #2545): the relay's page after Discord's sign-in offers
// this link ("Open Pollis"). It only brings the app forward with the claim's nonce: the answer
// itself is collected from the relay with `discord_claim_pickup`. When the screen the claim was
// started from is still waiting on it, that screen shows the outcome and this one steps aside;
// otherwise (the app was restarted) this screen collects it and shows it in place.

import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { ActivityIndicator, View } from "react-native";
import { useLocalSearchParams, useRouter } from "expo-router";
import { observer } from "mobx-react-lite";
import { useMutation, useQueryClient } from "@tanstack/react-query";
import { Screen, Header, Body, Button } from "../components/ui";
import { ErrorText } from "../components/groups/FormBits";
import { Text } from "../components/Text";
import { semantic, type as ty, space } from "../theme/tokens";
import { afterClaim, pickUpDiscordClaim, type DiscordClaimResult } from "../hooks/queries/useDiscordClaims";
import { invoke } from "../lib/native";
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
  const queryClient = useQueryClient();
  const params = useLocalSearchParams<{ n?: string }>();
  const { openGroup } = useOpenConversation();
  const started = useRef(false);
  // Where the claim was started, read before the pickup clears the pending claim.
  const [origin] = useState(() => {
    const p = pendingClaimStore.pending;
    return p ? { groupId: p.groupId, channel: p.conversationId, nonce: p.nonce } : null;
  });
  const pickup = useMutation({
    // The claim landing is an outcome worth feeling, and so is its refusal.
    meta: { haptic: { success: "success", error: "error" } },
    mutationFn: async (nonce: string) => await invoke<DiscordClaimResult | null>("discord_claim_pickup", { nonce }),
    onSettled: () => afterClaim(queryClient),
  });

  const done = () => {
    if (router.canGoBack()) {
      router.back();
    } else if (origin) {
      router.replace({ pathname: "/group/discord-claims", params: { groupId: origin.groupId, channel: origin.channel } });
    } else {
      router.replace("/");
    }
  };

  useEffect(() => {
    if (started.current) {
      return;
    }
    started.current = true;
    const nonce = first(params.n);
    if (origin && (!nonce || nonce === origin.nonce)) {
      // The screen it was started from is waiting on it, and shows the outcome.
      void pickUpDiscordClaim(origin.nonce);
      done();
      return;
    }
    if (!nonce) {
      done();
      return;
    }
    pickup.mutate(nonce, {
      onSuccess: (claim) => {
        // Connect Discord from a moved group's invite (#1180): the claim joined them, so the
        // group is where they land.
        if (claim?.joined && claim.groupId) {
          openGroup(claim.groupId, { replace: true });
        }
      },
    });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  let body: React.ReactNode;
  if (pickup.isSuccess && pickup.data) {
    body = (
      <View style={{ gap: space.lg }} testID="discord-claim-done">
        <Text style={ty.heading}>{t("discordClaim.claimed")}</Text>
        <Button full variant="primary" testID="btn-discord-claim-done" onPress={done}>
          {t("common:actions.back")}
        </Button>
      </View>
    );
  } else if (pickup.isError || (pickup.isSuccess && !pickup.data)) {
    body = (
      <View style={{ gap: space.lg }} testID="discord-claim-failed">
        <Text style={ty.heading}>{t("discordClaim.failed")}</Text>
        {pickup.isError ? (
          <ErrorText testID="text-discord-claim-error">{(pickup.error as Error | null)?.message ?? ""}</ErrorText>
        ) : null}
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
      <Header title={t("discordClaim.leadTitle")} onBack={pickup.isPending ? undefined : done} />
      <Body contentContainerStyle={{ padding: space.xxl, gap: space.lg }}>{body}</Body>
    </Screen>
  );
}

export default observer(DiscordClaimReturn);
