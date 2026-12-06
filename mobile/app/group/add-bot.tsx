import { useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { View } from "react-native";
import { observer } from "mobx-react-lite";
import { Text } from "../../components/Text";
import { Screen, Header, Body, Field, Button, BottomAction, Card, SectionTitle } from "../../components/ui";
import { LabeledField, Hint, ErrorText } from "../../components/groups/FormBits";
import { SasCodeField } from "../../components/SasCodeField";
import { AppIdentity } from "../../components/bots/AppIdentity";
import { AppAccessList } from "../../components/bots/AppAccessList";
import { AppTrustNote } from "../../components/bots/AppTrustNote";
import { Icon } from "../../components/icons";
import { semantic, type as ty, r, space } from "../../theme/tokens";
import { useAddBotHost, useBot, useBotApp, useCreateBot, usePreviewBotPairing } from "../../hooks/queries";
import { useBotRoute } from "../../hooks/useBotRoute";
import { useSubmitLock } from "../../hooks/useSubmitLock";
import { useCopyFeedback } from "../../hooks/useCopyFeedback";
import { SAS_LENGTH } from "../../lib/enrollmentSas";
import { botAddHostCommand, botErrorKey, pairingAsAppView, type PairingAppView } from "../../lib/bots";
import { EMPTY_DRAFT, buildGrants, grantOptions, keyFingerprint, type GrantDraft } from "../../lib/botApps";
import { useThemeRerender } from "../../components/theme";

/**
 * "Add a bot" and "Add a host" (#1182). A bot is an App someone runs (#2383): on its machine the
 * App's first run prints a code, which the admin TYPES here (#1096: never pre-filled; the core
 * checks it against the key it fetches). Adding a bot is two steps on this one screen: the code,
 * then the App its host filed (what it is, what it asks for, switches to narrow it) and the bot's
 * name. Add bot creates the bot and approves exactly that App with the grants left on: the only
 * approval. With `botId` this adds a host to that bot instead, by the command shown.
 */
function AddBot() {
  useThemeRerender();
  const { t } = useTranslation("mobile");
  const { router, gid, bid, groupName } = useBotRoute();
  const addingHost = bid !== null;

  const { data: bot } = useBot(bid);
  const { data: botApp } = useBotApp(gid, bid, addingHost);
  const createBot = useCreateBot(gid);
  const preview = usePreviewBotPairing(gid);
  const addHost = useAddBotHost(bid, gid);
  const submit = useSubmitLock();
  const { copyState, copy } = useCopyFeedback();

  const command = bid !== null ? botAddHostCommand(bid, botApp?.approved?.manifest.name) : null;
  const [code, setCode] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [filed, setFiled] = useState<PairingAppView | null>(null);
  const [name, setName] = useState("");
  const [draft, setDraft] = useState<GrantDraft>(EMPTY_DRAFT);

  const view = useMemo(() => (filed && gid ? pairingAsAppView(gid, filed) : null), [filed, gid]);
  const options = useMemo(() => (view ? grantOptions(view, "pending", new Set()) : null), [view]);

  const codeReady = code.length === SAS_LENGTH;
  const ready = filed ? name.trim().length > 0 && options !== null : codeReady;

  const fail = (e: unknown, fallback: string) => {
    submit.end();
    const message = (e as Error)?.message ?? "";
    const key = botErrorKey(message);
    // A wrong or stale code (or an App that changed) means reading the machine's screen again.
    if (key) {
      setCode("");
      setFiled(null);
    }
    setError(key ? t(key) : message || fallback);
  };

  const backToCode = () => {
    setFiled(null);
    setCode("");
    setError(null);
    setDraft(EMPTY_DRAFT);
  };

  const onSubmit = () => {
    if (!ready || !submit.begin()) {
      return;
    }
    setError(null);
    if (addingHost) {
      addHost.mutate(code, {
        onSuccess: () => router.back(),
        onError: (e) => fail(e, t("bots.errors.hostFailed")),
      });
      return;
    }
    if (!filed || !options) {
      preview.mutate(code, {
        onSuccess: (app) => {
          submit.end();
          setFiled(app);
          setDraft(EMPTY_DRAFT);
          setName((prev) => prev || app.app.manifest.name);
        },
        onError: (e) => fail(e, t("bots.errors.failed")),
      });
      return;
    }
    createBot.mutate(
      {
        code,
        displayName: name.trim(),
        appHash: filed.app.appHash,
        manifestHash: filed.app.manifestHash,
        grants: buildGrants(options, draft),
      },
      {
        onSuccess: (created) =>
          gid
            ? router.replace({
                pathname: "/group/bot",
                params: { groupId: gid, botId: created.userId },
              })
            : router.back(),
        onError: (e) => fail(e, t("bots.errors.failed")),
      },
    );
  };

  const busy = submit.busy;
  const label = addingHost
    ? busy
      ? t("bots.submittingHost")
      : t("bots.submitHost")
    : filed
      ? busy
        ? t("bots.submittingCreate")
        : t("bots.submitCreate")
      : busy
        ? t("bots.checkingCode")
        : t("bots.continue");

  return (
    <Screen testID="screen-add-bot" aboveTabBar={router.inPane}>
      <Header
        onBack={filed ? backToCode : router.onBack}
        title={addingHost ? t("bots.addHostTitle") : t("bots.addTitle")}
        subtitle={addingHost ? bot?.displayName : groupName}
      />
      <Body contentContainerStyle={{ padding: space.xxl, gap: space.xxl }}>
        {filed && options ? (
          <View testID="view-bot-app-preview" style={{ gap: space.lg }}>
            <SectionTitle style={{ paddingHorizontal: 0 }}>
              {t("channels:bots.create.reviewHeading", { app: filed.app.manifest.name })}
            </SectionTitle>
            <Hint>{t("channels:bots.create.reviewIntro", { app: filed.app.manifest.name })}</Hint>
            <AppTrustNote testID="card-bot-app-preview-trust" />
            {filed.app.developerKey ? (
              <View testID="text-bot-app-preview-developer">
                <Hint>{t("channels:bots.create.developerNote", { key: keyFingerprint(filed.app.developerKey) })}</Hint>
              </View>
            ) : null}
            <Card style={{ gap: space.lg }}>
              <AppIdentity
                testID="bot-app-preview"
                manifest={filed.app.manifest}
                appHash={filed.app.appHash}
                developerKey={filed.app.developerKey}
                source={filed.app.source}
                marks={filed.app.developerKey ? ["development"] : []}
              />
            </Card>

            <LabeledField label={t("bots.nameLabel")} hint={t("bots.nameHint")}>
              <Field
                testID="input-bot-name"
                accessibilityLabel={t("bots.nameLabel")}
                value={name}
                onChangeText={setName}
                autoCapitalize="words"
                editable={!busy}
                maxLength={64}
              />
            </LabeledField>

            <SectionTitle style={{ paddingHorizontal: 0 }}>{t("channels:bots.app.access.heading")}</SectionTitle>
            <Hint>{t("channels:bots.app.access.editHint")}</Hint>
            <AppAccessList
              testID="bot-app-preview-grants"
              manifest={filed.app.manifest}
              grants={buildGrants(options, draft)}
              options={options}
              draft={draft}
              onChange={setDraft}
              disabled={busy}
            />

            <Button testID="btn-bot-other-code" surface="raised" disabled={busy} onPress={backToCode}>
              {t("bots.otherCode")}
            </Button>
          </View>
        ) : (
          <>
            <Hint>{t("bots.machineNote", { group: groupName })}</Hint>

            {command ? (
              <View style={{ gap: space.sm }}>
                <Text style={ty.section}>{t("bots.stepRunHost")}</Text>
                <Card style={{ gap: space.md }}>
                  <View
                    style={{
                      backgroundColor: semantic.panel,
                      paddingVertical: space.md,
                      paddingHorizontal: space.lg,
                      borderRadius: r.md,
                    }}
                  >
                    <Text testID="text-bot-pair-command" selectable style={[ty.mono, { color: semantic.text }]}>
                      {command}
                    </Text>
                  </View>
                  <Button
                    testID="btn-copy-bot-command"
                    surface="raised"
                    icon={copyState === "copied" ? <Icon.check size={14} /> : <Icon.copy size={14} />}
                    onPress={() => void copy(command)}
                  >
                    {copyState === "copied"
                      ? t("common:actions.copied")
                      : copyState === "failed"
                        ? t("common:actions.copyFailed")
                        : t("common:actions.copy")}
                  </Button>
                </Card>
              </View>
            ) : (
              <View testID="text-bot-run-app" style={{ gap: space.sm }}>
                <Text style={ty.section}>{t("bots.stepRunApp")}</Text>
                <Text style={ty.secondary}>{t("bots.stepRunAppHint")}</Text>
              </View>
            )}

            <LabeledField label={t("bots.codeLabel")} hint={t("bots.codeHint")}>
              <SasCodeField
                testID="input-bot-code"
                accessibilityLabel={t("bots.codeLabel")}
                value={code}
                onChange={(next) => {
                  setError(null);
                  setCode(next);
                }}
                editable={!busy}
              />
            </LabeledField>
          </>
        )}

        {error ? <ErrorText testID="text-add-bot-error">{error}</ErrorText> : null}
      </Body>
      <BottomAction>
        <Button
          full
          variant="primary"
          testID={addingHost || filed ? "btn-submit-bot" : "btn-continue-bot-code"}
          disabled={!ready || busy}
          loading={busy}
          onPress={onSubmit}
        >
          {label}
        </Button>
      </BottomAction>
    </Screen>
  );
}

export default observer(AddBot);
