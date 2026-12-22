import { errorMessage } from "../../utils/errorMessage";
import React, { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { BackdropScreen } from "./BackdropScreen";
import { Card } from "../ui/Card";
import { Button } from "../ui/Button";
import { TextInput } from "../ui/TextInput";
import { CheckList } from "../ui/CheckList";
import { LoadingSpinner } from "../ui/LoaderSpinner";
import * as api from "../../services/api";

interface EnrollmentGateScreenProps {
  /// Signed in by QR link (#1207): request at once and wait for Approve.
  linked?: boolean;
  userId: string;
  /// Confirmation for soft recovery.
  userEmail: string;
  /// `approvedByDevice`: another device approved it (typed code or QR) — false for a Secret Key recovery.
  onEnrolled: (approvedByDevice: boolean) => void;
  onCancel: () => void;
  /// After a soft-recovery reset; show the new Secret Key once.
  onResetComplete: (newSecretKey: string) => void;
}

type GatePhase =
  | { phase: "choose" }
  | {
    phase: "awaiting-approval";
    requestId: string;
    verificationCode: string;
    expiresAt: string;
  }
  | { phase: "secret-key-fallback" }
  | { phase: "reset-confirm" }
  | { phase: "rejected" }
  | { phase: "expired" }
  | { phase: "error"; message: string };

export const EnrollmentGateScreen: React.FC<EnrollmentGateScreenProps> = ({
  linked = false,
  userId,
  userEmail,
  onEnrolled,
  onCancel,
  onResetComplete,
}) => {
  const { t } = useTranslation("auth");
  const [state, setState] = useState<GatePhase>({ phase: "choose" });
  const [isStarting, setIsStarting] = useState(false);
  // Bumped when a wait is abandoned: late answers from a superseded request are ignored.
  const waitGenerationRef = useRef(0);

  useEffect(() => {
    return () => {
      waitGenerationRef.current += 1;
    };
  }, []);

  // One awaited call; Rust waits with backoff, bounded by the TTL.
  const awaitApproval = (requestId: string) => {
    waitGenerationRef.current += 1;
    const generation = waitGenerationRef.current;
    void (async () => {
      try {
        const status = await api.awaitEnrollmentApproval(requestId);
        if (waitGenerationRef.current !== generation) {
          return;
        }
        if (status.status === "approved") {
          onEnrolled(true);
        } else if (status.status === "rejected") {
          setState({ phase: "rejected" });
        } else if (status.status === "expired") {
          setState({ phase: "expired" });
        }
      } catch (err) {
        if (waitGenerationRef.current !== generation) {
          return;
        }
        console.error("[enrollment] approval wait failed:", err);
        setState({ phase: "expired" });
      }
    })();
  };

  const handleStartApproval = async () => {
    if (isStarting) {
      return;
    }
    setIsStarting(true);
    try {
      const handle = await api.startDeviceEnrollment(userId);
      setState({
        phase: "awaiting-approval",
        requestId: handle.request_id,
        verificationCode: handle.verification_code,
        expiresAt: handle.expires_at,
      });
      awaitApproval(handle.request_id);
    } catch (err) {
      // Tauri rejects with a string; surface the real reason (also drives session-error routing).
      const message = errorMessage(err) || t("enroll.startFailed");
      setState({ phase: "error", message });
    } finally {
      setIsStarting(false);
    }
  };

  useEffect(() => {
    if (linked) {
      void handleStartApproval();
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [linked]);

  const restart = () => {
    waitGenerationRef.current += 1;
    setState({ phase: "choose" });
  };

  // Distinct tint from the OTP screen.
  return (
    <BackdropScreen data-testid="enrollment-gate-screen" backdropOpacity={0.45} backdropSpeed={1.4}>

      <div
        className="flex-1 flex justify-center overflow-y-auto"
        style={{ position: "relative", zIndex: 1, padding: "1rem" }}
      >
        <Card
          padding="lg"
          style={{
            width: "100%",
            maxWidth: 460,
            // Center when tall enough; auto margins scroll instead of clipping short windows.
            marginTop: "auto",
            marginBottom: "auto",
            border: "2px solid var(--c-accent)",
          }}
        >
          <div className="flex flex-col gap-5">
            <div className="border-b border-line">
              <p
                className="text-body font-mono uppercase tracking-wider mb-8 text-accent"
                style={{ letterSpacing: "0.15em" }}
              >
                {t("enroll.badge")}
              </p>
              <h1 className="text-row font-mono font-bold mt-1 mb-8 text-fg">
                {t("enroll.title")}
              </h1>
            </div>

            {state.phase === "choose" && (
              <ChoosePane
                onStartApproval={handleStartApproval}
                onUseSecretKey={() => setState({ phase: "secret-key-fallback" })}
                onCancel={onCancel}
                isStarting={isStarting}
              />
            )}

            {state.phase === "awaiting-approval" && linked && (
              <LinkedAwaitingPane onCancel={onCancel} />
            )}

            {state.phase === "awaiting-approval" && !linked && (
              <AwaitingApprovalPane
                code={state.verificationCode}
                expiresAt={state.expiresAt}
                onCancel={restart}
              />
            )}

            {state.phase === "secret-key-fallback" && (
              <SecretKeyFallbackPane
                userId={userId}
                onRecovered={() => onEnrolled(false)}
                onBack={restart}
                onWantReset={() => setState({ phase: "reset-confirm" })}
              />
            )}

            {state.phase === "reset-confirm" && (
              <ResetConfirmPane
                userId={userId}
                expectedEmail={userEmail}
                onResetComplete={onResetComplete}
                onBack={restart}
              />
            )}

            {state.phase === "rejected" && (
              <ResultPane
                heading={t("enroll.rejectedHeading")}
                body={t("enroll.rejectedBody")}
                actionLabel={t("enroll.tryAgain")}
                onAction={restart}
                onCancel={onCancel}
                tone="error"
              />
            )}

            {state.phase === "expired" && (
              <ResultPane
                heading={t("enroll.expiredHeading")}
                body={t("enroll.expiredBody")}
                actionLabel={t("enroll.tryAgain")}
                onAction={restart}
                onCancel={onCancel}
                tone="muted"
              />
            )}

            {state.phase === "error" && (() => {
              // A missing OTP session needs a fresh sign-in, not "Try again".
              const needsResignin = /session|sign in/i.test(state.message);
              return (
                <ResultPane
                  heading={t("enroll.errorHeading")}
                  body={state.message}
                  actionLabel={needsResignin ? t("enroll.signInAgain") : t("enroll.tryAgain")}
                  onAction={needsResignin ? onCancel : restart}
                  onCancel={onCancel}
                  tone="error"
                />
              );
            })()}
          </div>
        </Card>
      </div>
    </BackdropScreen>
  );
};

const ChoosePane: React.FC<{
  onStartApproval: () => void;
  onUseSecretKey: () => void;
  onCancel: () => void;
  isStarting: boolean;
}> = ({ onStartApproval, onUseSecretKey, onCancel, isStarting }) => {
  const { t } = useTranslation("auth");
  return (
    <div className="flex flex-col gap-3 mb-4">
      <Button
        data-testid="enroll-via-approval-button"
        onClick={onStartApproval}
        isLoading={isStarting}
        loadingText={t("enroll.requesting")}
        className="w-full mb-2"
      >
        {t("enroll.approveFromDevice")}
      </Button>
      <p className="text-secondary font-mono mb-4 text-muted">
        {t("enroll.approveHint")}
      </p>

      <div
        className="border-t border-line"
        style={{
          paddingTop: "1rem",
        }}
      >
        <Button
          data-testid="enroll-via-secret-key-button"
          onClick={onUseSecretKey}
          variant="secondary"
          className="w-full mt-4"
        >
          {t("enroll.useSecretKey")}
        </Button>
        <p className="text-secondary font-mono mt-4 text-muted">
          {t("enroll.useSecretKeyHint")}
        </p>
      </div>

      <Button
        data-testid="enrollment-cancel-button"
        onClick={onCancel}
        variant="primary"
        size="sm"
        className="w-full mt-12"
      >
        {t("enroll.cancelAndSwitch")}
      </Button>
    </div>
  );
};

/// Waiting on a QR-linked approval (#1207).
const LinkedAwaitingPane: React.FC<{ onCancel: () => void }> = ({ onCancel }) => {
  const { t } = useTranslation("auth");
  return (
    <div className="flex flex-col gap-4" data-testid="linked-awaiting-approval">
      <p className="text-body font-mono text-fg">{t("link.awaitingTitle")}</p>
      <p className="text-secondary font-mono text-muted">{t("link.awaitingIntro")}</p>
      <div className="flex items-center gap-2 justify-center">
        <LoadingSpinner size="sm" />
      </div>
      <Button data-testid="cancel-linked-approval-button" onClick={onCancel} variant="ghost" className="w-full">
        {t("common:actions.cancel")}
      </Button>
    </div>
  );
};

const AwaitingApprovalPane: React.FC<{
  code: string;
  expiresAt: string;
  onCancel: () => void;
}> = ({ code, expiresAt, onCancel }) => {
  const { t } = useTranslation("auth");
  const [secondsLeft, setSecondsLeft] = useState(() => secondsUntil(expiresAt));
  // A display clock, not a poll: no network.
  useEffect(() => {
    const t = window.setInterval(() => {
      setSecondsLeft(secondsUntil(expiresAt));
    }, 1000);
    return () => window.clearInterval(t);
  }, [expiresAt]);

  return (
    <div className="flex flex-col gap-4">
      <p className="text-secondary font-mono text-fg">
        {t("enroll.awaitingIntro")}
      </p>
      <div
        data-testid="verification-code-display"
        className="font-mono text-code font-bold text-center select-all rounded-panel bg-surface border-2 border-accent text-accent"
        style={{
          padding: "1.5rem",
          letterSpacing: "0.4em",
        }}
      >
        {code}
      </div>
      <div className="flex items-center gap-2 justify-center">
        <LoadingSpinner size="sm" />
        <span className="text-secondary font-mono text-muted">
          {secondsLeft > 0
            ? t("enroll.awaitingCountdown", { time: formatCountdown(secondsLeft) })
            : t("enroll.awaitingExpired")}
        </span>
      </div>
      <Button
        data-testid="cancel-awaiting-approval-button"
        onClick={onCancel}
        variant="ghost"
        className="w-full"
      >
        {t("common:actions.cancel")}
      </Button>
    </div>
  );
};

const SecretKeyFallbackPane: React.FC<{
  userId: string;
  onRecovered: () => void;
  onBack: () => void;
  onWantReset: () => void;
}> = ({ userId, onRecovered, onBack, onWantReset }) => {
  const { t } = useTranslation("auth");
  const [value, setValue] = useState("");
  const [isLoading, setIsLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const handleRecover = async () => {
    if (!value.trim() || isLoading) {
      return;
    }
    setIsLoading(true);
    setError(null);
    try {
      await api.recoverWithSecretKey(userId, value.trim());
      onRecovered();
    } catch (err) {
      // Tauri rejects with a string; surface it.
      const message = errorMessage(err) || t("recover.failed");
      setError(message);
    } finally {
      setIsLoading(false);
    }
  };

  return (
    <div className="flex flex-col gap-3">
      <p
        className="text-secondary font-mono text-fg"
        style={{ lineHeight: 1.6 }}
      >
        {t("recover.intro")}
      </p>
      <p
        className="text-secondary font-mono mb-2 text-muted"
        style={{ lineHeight: 1.6 }}
      >
        {t("recover.hint")}
      </p>
      <TextInput
        data-testid="secret-key-recovery-input"
        label={t("recover.inputLabel")}
        value={value.trim()}
        onChange={(v) => {
          setValue(v);
          setError(null);
        }}
        placeholder="A3-XXXXX-XXXXX-XXXXX-XXXXX-XXXXX-XXXXX"
        error={error ?? undefined}
        disabled={isLoading}
        className="mb-4"
      />
      <Button
        data-testid="recover-with-secret-key-button"
        onClick={handleRecover}
        disabled={!value.trim()}
        isLoading={isLoading}
        loadingText={t("recover.recovering")}
        className="w-full mb-4"
      >
        {t("recover.submit")}
      </Button>
      <Button
        data-testid="secret-key-fallback-back-button"
        onClick={onBack}
        variant="ghost"
        disabled={isLoading}
        className="w-full"
      >
        {t("common:actions.back")}
      </Button>

      <div
        style={{
          marginTop: "0.75rem",
        }}
      >
        <Button
          data-testid="want-reset-identity-button"
          variant="danger"
          onClick={onWantReset}
          disabled={isLoading}
          className="text-secondary font-mono"
        >
          {t("recover.wantReset")}
        </Button>
      </div>
    </div>
  );
};

const ResetConfirmPane: React.FC<{
  userId: string;
  expectedEmail: string;
  onResetComplete: (newSecretKey: string) => void;
  onBack: () => void;
}> = ({ userId, expectedEmail, onResetComplete, onBack }) => {
  const { t } = useTranslation("auth");
  const [typedEmail, setTypedEmail] = useState("");
  const [acknowledged, setAcknowledged] = useState(false);
  const [isLoading, setIsLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const canSubmit =
    acknowledged && typedEmail.trim().toLowerCase() === expectedEmail.trim().toLowerCase();

  const handleReset = async () => {
    if (!canSubmit || isLoading) {
      return;
    }
    setIsLoading(true);
    setError(null);
    try {
      const newKey = await api.resetIdentityAndRecover(userId, typedEmail.trim());
      onResetComplete(newKey);
    } catch (err) {
      // Tauri rejects with a string; surface it.
      const message = errorMessage(err) || t("reset.failed");
      setError(message);
    } finally {
      setIsLoading(false);
    }
  };

  return (
    <div className="flex flex-col gap-4">
      <div>
        <h2 className="text-body font-mono font-bold text-danger">
          {t("reset.title")}
        </h2>
        <p
          className="text-secondary mt-2 font-mono text-fg"
          style={{ lineHeight: 1.6 }}
        >
          {t("reset.body")}
        </p>
        <p
          className="text-secondary mt-2 font-mono mb-4 text-muted"
          style={{ lineHeight: 1.6 }}
        >
          {t("reset.keepNote")}
        </p>
      </div>

      {/* A consent, not a setting: the list-choice row (#2580), as mobile's acknowledgements. */}
      <CheckList
        aria-label={t("reset.title")}
        options={[{ value: "acknowledged", label: t("reset.acknowledge") }]}
        selected={acknowledged ? new Set(["acknowledged"]) : new Set<string>()}
        onToggle={(_value, on) => setAcknowledged(on)}
        disabled={isLoading}
        optionTestId={() => "reset-acknowledge-checkbox"}
      />

      <TextInput
        data-testid="reset-confirm-email-input"
        label={t("reset.emailLabel")}
        value={typedEmail}
        onChange={(v) => {
          setTypedEmail(v);
          setError(null);
        }}
        placeholder={expectedEmail}
        error={error ?? undefined}
        disabled={isLoading}
      />

      <Button
        data-testid="confirm-reset-identity-button"
        onClick={handleReset}
        disabled={!canSubmit}
        isLoading={isLoading}
        loadingText={t("reset.resetting")}
        variant="danger"
        className="w-full mt-2"
      >
        {t("reset.submit")}
      </Button>
      <Button
        data-testid="reset-back-button"
        onClick={onBack}
        variant="ghost"
        disabled={isLoading}
        className="w-full"
      >
        {t("common:actions.back")}
      </Button>
    </div>
  );
};

const ResultPane: React.FC<{
  heading: string;
  body: string;
  actionLabel: string;
  onAction: () => void;
  onCancel: () => void;
  tone: "error" | "muted";
}> = ({ heading, body, actionLabel, onAction, onCancel, tone }) => {
  const { t } = useTranslation("auth");
  return (
    <div className="flex flex-col gap-4">
      <div>
        <h2
          className={`text-body font-mono font-bold ${tone === "error" ? "text-danger" : "text-fg"}`}
        >
          {heading}
        </h2>
        <p
          className="text-secondary mt-2 font-mono text-muted"
          style={{ lineHeight: 1.6 }}
        >
          {body}
        </p>
      </div>
      <Button
        data-testid="enrollment-result-action-button"
        onClick={onAction}
        className="w-full"
      >
        {actionLabel}
      </Button>
      <Button
        data-testid="enrollment-result-cancel-button"
        onClick={onCancel}
        variant="ghost"
        className="w-full"
      >
        {t("enroll.signInAsSomeoneElse")}
      </Button>
    </div>
  );
};

function secondsUntil(rfc3339: string): number {
  const target = new Date(rfc3339).getTime();
  const now = Date.now();
  return Math.max(0, Math.floor((target - now) / 1000));
}

// M:SS; "… left" is in the catalogue.
function formatCountdown(s: number): string {
  const m = Math.floor(s / 60);
  const r = s % 60;
  return `${m}:${r.toString().padStart(2, "0")}`;
}
