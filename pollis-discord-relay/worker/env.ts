// The Worker's bindings, plus test hooks.
//
// The hooks (`DISCORD_FETCH`, `DS_FETCH`, `FILE_FETCH`, `CLOCK`, `SLEEP`, `GATEWAY_CONNECT`) are functions, so no wrangler
// var can set them: in a deployed Worker they are always undefined and the real `fetch`,
// `Date.now`, `setTimeout` and outbound WebSocket are used. Tests set them to drive a mocked
// Discord and a fake clock.

export interface SecretStoreBinding {
  get(): Promise<string>;
}

/** Minimal Durable Object namespace surface the relay uses. */
export interface DoNamespace {
  idFromName(name: string): unknown;
  get(id: unknown): { fetch(request: Request): Promise<Response> };
}

/** The part of an outbound WebSocket the Gateway object uses. */
export interface SocketLike {
  send(data: string): void;
  close(code?: number, reason?: string): void;
  addEventListener(type: "message", fn: (ev: { data: unknown }) => void): void;
  addEventListener(type: "close", fn: (ev: { code: number }) => void): void;
  addEventListener(type: "error", fn: (ev: unknown) => void): void;
}

export interface Env {
  MOVE: DoNamespace;
  GUILD: DoNamespace;
  DISCORD_API_DO: DoNamespace;
  GATEWAY: DoNamespace;
  /** A claim's result, held for the device that started it (#2545, claim-pickup.ts). */
  CLAIM_PICKUP: DoNamespace;

  DISCORD_CLIENT_ID: string;
  PUBLIC_ORIGIN: string;
  DISCORD_API?: string;
  // A plain wrangler secret (string) or a Secrets Store binding.
  DISCORD_BOT_TOKEN?: string | SecretStoreBinding;
  DISCORD_CLIENT_SECRET?: string | SecretStoreBinding;
  // The claim key (#2465): an Ed25519 private key, PKCS#8 DER in base64, and its key id, which
  // the apps' built-in key list names (`pollis-core/src/commands/discord_claim.rs`).
  DISCORD_CLAIM_KEY?: string | SecretStoreBinding;
  DISCORD_CLAIM_KID?: string;
  // Moving groups (#1180): the Delivery Service the relay writes through, and the key its
  // move tickets are signed with (shared with the DS as POLLIS_DS_DISCORD_MOVE_KEY).
  DS_URL?: string;
  MOVE_TICKET_KEY?: string | SecretStoreBinding;
  /**
   * Dev only: the dev DS's access key, sent as `x-pollis-dev-key` on every DS call (the dev
   * gate answers 404 without it). `old,new` during a rotation: the first is sent. Prod never
   * binds it (`worker-tests/config.test.ts`).
   */
  DS_DEV_KEY?: string | SecretStoreBinding;
  // "1" on the dev relay only: the test servers and sign-in pages (testsignin.ts).
  TEST_SIGNIN?: string;
  // "1": the Gateway also asks for the Server Members intent (#294), so a role change on Discord
  // reaches a moved group's roles (`GUILD_MEMBER_UPDATE`). A privileged intent: only set it once
  // it is switched on for the application in Discord's developer portal, or the Gateway is
  // refused (close 4014). Off in both configs.
  DISCORD_MEMBER_INTENT?: string;

  // Test hooks; never settable from config.
  DISCORD_FETCH?: (input: Request) => Promise<Response>;
  // The DS, the bucket and Discord's CDN (attachment downloads), in tests.
  DS_FETCH?: (input: Request) => Promise<Response>;
  FILE_FETCH?: (input: Request) => Promise<Response>;
  CLOCK?: () => number;
  SLEEP?: (ms: number) => Promise<void>;
  GATEWAY_CONNECT?: (url: string) => Promise<SocketLike>;
}

export const DEFAULT_DISCORD_API = "https://discord.com/api/v10";

export function discordApiBase(env: Env): string {
  return (env.DISCORD_API || DEFAULT_DISCORD_API).replace(/\/+$/, "");
}

export function now(env: Env): number {
  return env.CLOCK ? env.CLOCK() : Date.now();
}

export function sleep(env: Env, ms: number): Promise<void> {
  if (env.SLEEP) {
    return env.SLEEP(ms);
  }
  return new Promise((resolve) => setTimeout(resolve, ms));
}

export async function readSecret(value: string | SecretStoreBinding | undefined): Promise<string | undefined> {
  if (value === undefined) {
    return undefined;
  }
  if (typeof value === "string") {
    return value || undefined;
  }
  try {
    return (await value.get()) || undefined;
  } catch {
    return undefined;
  }
}

/** A Durable Object's context, as far as the relay uses it. */
export interface DoStorage {
  get<T = unknown>(key: string): Promise<T | undefined>;
  put(key: string, value: unknown): Promise<void>;
  /** Several keys in one write (all or none). */
  put(entries: Record<string, unknown>): Promise<void>;
  delete(key: string | string[]): Promise<unknown>;
  list<T = unknown>(options?: { prefix?: string; startAfter?: string; limit?: number }): Promise<Map<string, T>>;
  deleteAll(): Promise<void>;
  getAlarm(): Promise<number | null>;
  setAlarm(scheduledTime: number): Promise<void>;
  deleteAlarm(): Promise<void>;
}

export interface DoState {
  storage: DoStorage;
}

export const SINGLETON = "singleton";
