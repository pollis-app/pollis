import { useState } from "react";
import { View } from "react-native";
import { Text } from "../../components/Text";
import { useTranslation } from "react-i18next";
import { useRouter } from "expo-router";
import { Screen, Header, Body, Field, Button, Card } from "../../components/ui";
import { LabeledField, Hint, ErrorText } from "../../components/groups/FormBits";
import { Icon } from "../../components/icons";
import { semantic, type as ty, fonts, space, typeSize } from "../../theme/tokens";
import { useGroupBySlug, useRequestGroupAccess, useMyJoinRequest } from "../../hooks/queries";
import { useThemeRerender } from "../../components/theme";
import { completeInviteToken } from "../../lib/inviteToken";

export default function Discover() {
  useThemeRerender();
  const { t } = useTranslation("search");
  const [slug, setSlug] = useState("");
  // Looked up on submit, never per keystroke: slug lookups share a tight per-IP budget (#1216).
  const [submitted, setSubmitted] = useState("");
  const search = useGroupBySlug(submitted || null);
  const router = useRouter();
  // A pasted invite link or code (#2545, desktop's Join a Group) opens the invite landing,
  // which shows the group and asks before joining; it never joins on arrival (#1094).
  const invite = completeInviteToken(slug);
  const submit = () => {
    if (invite) {
      router.push({ pathname: "/invite/[token]", params: { token: invite } });
      return;
    }
    const s = slug.trim().replace(/^#/, "");
    if (s.length >= 2) {
      setSubmitted(s);
    }
  };
  const requestAccess = useRequestGroupAccess();
  const myRequest = useMyJoinRequest(search.data?.id ?? null);

  const onRequest = () => {
    if (!search.data) {
      return;
    }
    requestAccess.mutate(search.data.id);
  };

  // The DS never tells a non-member about their own request (#1216): show the request's outcome.
  const sentForThisGroup = requestAccess.isSuccess && requestAccess.data === search.data?.id;
  const status = sentForThisGroup ? "pending" : myRequest.data?.status;

  const statusText =
    status === "pending"
      ? t("mobile:group.discover.requestPending")
      : status === "approved"
        ? t("mobile:group.discover.approved")
        : status === "rejected"
          ? t("mobile:group.discover.requestDeclined")
          : null;

  return (
    <Screen testID="screen-group-discover">
      <Header title={t("mobile:group.discover.title")} />
      <Body contentContainerStyle={{ padding: space.xxl, gap: space.xxl }}>
        <LabeledField label={t("mobile:group.discover.slugLabel")} hint={t("mobile:group.discover.blurb")}>
          <Field
            value={slug}
            onChangeText={setSlug}
            onSubmitEditing={submit}
            returnKeyType="search"
            autoCapitalize="none"
            autoCorrect={false}
            placeholder={t("group.slugPlaceholder")}
            testID="input-group-search"
            accessibilityLabel={t("mobile:group.discover.slugLabel")}
            icon={<Icon.search size={18} color={semantic.muted} />}
          />
        </LabeledField>
        <Hint>{t("mobile:group.discover.inviteHint")}</Hint>
        <Button
          testID="btn-group-search"
          full
          disabled={!invite && (slug.trim().replace(/^#/, "").length < 2 || search.isFetching)}
          onPress={submit}
        >
          {invite
            ? t("mobile:group.discover.openInvite")
            : search.isFetching
              ? t("group.searching")
              : t("group.submit")}
        </Button>

        {search.isLoading && !!submitted ? <Hint>{t("group.searching")}</Hint> : null}
        {search.isError ? (
          <ErrorText>{(search.error as Error).message || t("group.notFound")}</ErrorText>
        ) : null}
        {search.data ? (
          <Card style={{ gap: space.md }}>
            <View style={{ gap: 4 }}>
              <Text accessibilityRole="header" style={ty.heading}>
                {search.data.name}
              </Text>
              {search.data.description ? (
                <Text style={ty.secondary}>{search.data.description}</Text>
              ) : null}
            </View>
            {statusText ? (
              <View
                accessible
                accessibilityLiveRegion="polite"
                style={{ flexDirection: "row", alignItems: "center", gap: space.sm }}
              >
                {status === "rejected" ? (
                  <Icon.alert size={16} color={semantic.dim} />
                ) : (
                  <Icon.check size={16} color={semantic.accent} />
                )}
                <Text style={{ flex: 1, fontFamily: fonts.semibold, fontSize: typeSize.button, color: semantic.text }}>
                  {statusText}
                </Text>
              </View>
            ) : (
              <Button
                full
                testID="btn-request-access"
                surface="raised"
                variant="primary"
                onPress={onRequest}
                disabled={requestAccess.isPending}
              >
                {requestAccess.isPending
                  ? t("group.sendingRequest")
                  : t("mobile:group.discover.requestAccess")}
              </Button>
            )}
            {requestAccess.isError ? (
              <ErrorText testID="discover-request-error">
                {(requestAccess.error as Error).message || t("group.requestFailed")}
              </ErrorText>
            ) : null}
          </Card>
        ) : null}
      </Body>
    </Screen>
  );
}
