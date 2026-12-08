/**
 * `@pollis-inc/app`: write a Pollis App in TypeScript.
 *
 * An App is a default export of {@link app}: a manifest saying what it needs,
 * and handlers the bot runtime calls when something happens in the group.
 * `pollis app build` compiles it into a sandboxed WebAssembly component and
 * writes the manifest beside it as `pollis-app.json`.
 *
 * ```ts
 * import { app } from "@pollis-inc/app";
 *
 * export default app({
 *   manifest: { read: { channels: ["#support"] }, actions: ["reply"] },
 *   async onCommand(cmd, ctx) {
 *     await ctx.reply(cmd.message, `Hello, ${cmd.message.author.displayName}!`);
 *   },
 * });
 * ```
 *
 * Everything here is types plus the `app()` marker, so it imports cleanly in
 * Node (the build reads the manifest that way). The code that talks to the
 * runtime is `@pollis-inc/app/runtime`, which only the built component loads.
 */

export type {
  Action,
  CommandSpec,
  ScheduleSpec,
  EventKind,
  Manifest,
  ResolvedManifest,
  Trigger,
} from "./manifest.js";
import type { Manifest } from "./manifest.js";

/** Who sent a message. */
export interface Author {
  /** Opaque user id. */
  id: string;
  displayName: string;
  /** True for bots, including this one. */
  isBot: boolean;
}

/** Attachment metadata. Apps never receive attachment bytes. */
export interface Attachment {
  name: string;
  mimeType: string;
  /** Bytes. */
  size: number;
}

/** A message in a channel the App was granted. */
export interface Message {
  /** Opaque message id. */
  id: string;
  /** Opaque channel id. Pass it to `ctx.post` to answer in the same channel. */
  channel: string;
  author: Author;
  text: string;
  attachments: Attachment[];
  /** The message this one replies to, if any. */
  replyTo?: string;
  /** The thread root this message belongs to, if any. */
  thread?: string;
  /** Unix milliseconds. */
  sentAt: number;
  /** Unix milliseconds of the last edit, if edited. */
  editedAt?: number;
}

/**
 * Who wrote a message the App forwards from outside Pollis (`ctx.forward`).
 * Members see this author, marked with the source, instead of the bot. The
 * runtime checks it: ids are 1 to 32 digits, names at most 100 characters.
 */
export interface Origin {
  /** The platform it came from. */
  source: "discord";
  /** The author's id there. */
  authorId: string;
  /** The author's display name at the time. */
  authorName: string;
  authorUsername: string | null;
  authorIsBot: boolean;
  /** The message's id there; `ctx.editForwarded` and `ctx.deleteForwarded` find it by this. */
  messageId: string;
  /** Unix milliseconds, when it was written there. */
  sentAt: number;
  /** Unix milliseconds of its last edit there. */
  editedAt: number | null;
  /** The id there of the message it replied to; linked as a reply when that one was forwarded too. */
  replyTo: string | null;
}

/** The most one file may hold, as for a member's upload (104 MiB). */
export const MAX_FILE_BYTES = 104 * 1024 * 1024;
/** The most one forwarded message's files may hold together. */
export const MAX_MESSAGE_FILE_BYTES = 4 * MAX_FILE_BYTES;

/** A file the runtime holds for this job, from `ctx.fetchFile` or `ctx.stageFile`. Used by one `ctx.forward`. */
export interface StagedFile {
  id: string;
  /** Bytes. */
  size: number;
}

/** A file an edited forwarded message keeps, by its name and size. */
export interface KeptFile {
  name: string;
  size: number;
}

/** What `ctx.fetchFile` downloads, and as what. */
export interface FetchFileInit {
  /** The file name members see. */
  name: string;
  /** Its media type; absent, the runtime types it by the name's extension. */
  mimeType?: string | null;
  headers?: FetchInit["headers"];
}

/** A slash command addressed to this App: `/name args`. */
export interface Command {
  /** The command name, without the slash. */
  name: string;
  /** Everything after the name (and after `@bot`, if the member addressed one), trimmed. */
  args: string;
  /** The message that carried the command. Reply to it to answer. */
  message: Message;
}

/** A schedule firing. */
export interface Schedule {
  name: string;
  /** The slot this firing is for, Unix milliseconds. */
  slot: number;
}

/** A request a member sent to this App. */
export interface Request {
  id: string;
  requester: Author;
  body: string;
}

/**
 * An inbound webhook delivery: the request body as sent, and its
 * `content-type`, `user-agent` and `x-*` headers (never `authorization`,
 * cookies or the signature).
 */
export interface Webhook {
  deliveryId: string;
  headers: [string, string][];
  body: Uint8Array;
  /** The body as UTF-8 text. */
  text(): string;
  /** The body parsed as JSON. */
  json<T = unknown>(): T;
}

/** What `ctx.messages()` returns. All fields optional. */
export interface MessageQuery {
  /** One channel id; all granted channels when absent. */
  channel?: string;
  /** Inclusive. Clamped to the history window the App was granted. */
  since?: Date | number;
  /** Exclusive. */
  until?: Date | number;
  /** At most this many (default 50; the runtime may return fewer). */
  limit?: number;
}

/** The request half of `ctx.fetch`, shaped like the web's `RequestInit`. */
export interface FetchInit {
  method?: string;
  headers?: Record<string, string> | [string, string][] | Iterable<[string, string]>;
  body?: string | Uint8Array | ArrayBuffer;
}

/** Response headers, shaped like the web's `Headers` (read-only). */
export interface FetchHeaders extends Iterable<[string, string]> {
  get(name: string): string | null;
  has(name: string): boolean;
  forEach(fn: (value: string, name: string) => void): void;
  entries(): IterableIterator<[string, string]>;
}

/** The response half of `ctx.fetch`, shaped like the web's `Response`. */
export interface FetchResponse {
  readonly status: number;
  /** `status` is 200 to 299. */
  readonly ok: boolean;
  readonly headers: FetchHeaders;
  text(): Promise<string>;
  json<T = unknown>(): Promise<T>;
  bytes(): Promise<Uint8Array>;
  arrayBuffer(): Promise<ArrayBuffer>;
}

/**
 * The installation's key-value state: sealed, shared by every host that runs
 * the bot, limited to the manifest's `state.quota` bytes. Writes are kept only
 * if the handler finishes without throwing.
 */
export interface State {
  get(key: string): Promise<Uint8Array | undefined>;
  getText(key: string): Promise<string | undefined>;
  getJSON<T = unknown>(key: string): Promise<T | undefined>;
  set(key: string, value: string | Uint8Array): Promise<void>;
  setJSON(key: string, value: unknown): Promise<void>;
  delete(key: string): Promise<void>;
}

/** The runtime's log (`pollis-bot` output). Never shown in the group. */
export interface Logger {
  trace(text: string): void;
  debug(text: string): void;
  info(text: string): void;
  warn(text: string): void;
  error(text: string): void;
}

/**
 * What a handler can do. Every call is checked against what the admin
 * granted; a refused call rejects with a {@link RefusedError} whose message
 * names the manifest field, e.g. "`http-fetch` to `api.x.com` refused: not
 * in `egress`".
 *
 * Messages you post, reply, react, edit or delete are queued, and sent only
 * after the handler finishes without throwing. If it throws, nothing is sent
 * and no state is written.
 */
export interface Context {
  /** Post a new message in a granted channel, by id (e.g. `message.channel`) or by name (`"support"` or `"#support"`, any case). Needs `post`. */
  post(channel: string, text: string): Promise<void>;
  /** Reply to a message. Needs `reply`. */
  reply(to: Message | string, text: string): Promise<void>;
  /** React to a message with an emoji. Needs `react`. */
  react(to: Message | string, emoji: string): Promise<void>;
  /** Edit a message this bot sent. Needs `edit_own`. */
  editOwn(message: Message | string, text: string): Promise<void>;
  /** Delete a message this bot sent. Needs `delete_own`. */
  deleteOwn(message: Message | string): Promise<void>;
  /**
   * Post a message written outside Pollis, shown as written by `origin`'s
   * author and forwarded by this bot. Channel as for `post`. Needs `post`.
   *
   * `files` (from `ctx.fetchFile` or `ctx.stageFile`) are attached the way a
   * member's are: encrypted, and stored once however many messages carry the
   * same file. With files, `text` is the caption and may be empty.
   */
  forward(channel: string, text: string, origin: Origin, files?: StagedFile[]): Promise<void>;
  /**
   * Edit the message this bot forwarded from `sourceMessageId` (an
   * `origin.messageId`). Needs `edit_own`. The message keeps its files, or,
   * given `keep`, only the files it names (by name and size).
   */
  editForwarded(channel: string, sourceMessageId: string, text: string, keep?: KeptFile[]): Promise<void>;
  /**
   * Download a file from a host listed in `egress`, for `ctx.forward`. The
   * runtime keeps the bytes; you get a handle. Rejects (`RefusedError`) when
   * the file is over {@link MAX_FILE_BYTES}, the job's file budget is spent,
   * or the download fails: forward a line naming the file instead. Needs `post`.
   */
  fetchFile(url: string | URL, init: FetchFileInit): Promise<StagedFile>;
  /** Hand the runtime bytes the App made, for `ctx.forward`. Needs `post`. */
  stageFile(name: string, mimeType: string, bytes: Uint8Array): Promise<StagedFile>;
  /** Delete the message this bot forwarded from `sourceMessageId`. Needs `delete_own`. */
  deleteForwarded(channel: string, sourceMessageId: string): Promise<void>;
  /** Messages from granted channels within the granted history window (`read.history`). */
  messages(query?: MessageQuery): Promise<Message[]>;
  /** The installation's key-value state. Needs `state.quota` above 0. */
  state: State;
  /**
   * One HTTPS request to a host listed in `egress`, shaped like the web's
   * `fetch`. Redirects are followed only within the same host.
   */
  fetch(url: string | URL, init?: FetchInit): Promise<FetchResponse>;
  log: Logger;
  /** Unix milliseconds, from the runtime's clock. */
  now(): number;
}

/** The handlers an App may define. Each needs its trigger in the manifest. */
export interface Handlers {
  /** Every new message in a granted channel. Trigger: `messages`. */
  onMessage?(message: Message, ctx: Context): void | Promise<void>;
  /** A message that @mentions the bot by its username (`@all` does not count). Trigger: `mentions`. */
  onMention?(message: Message, ctx: Context): void | Promise<void>;
  /** A slash command declared in `manifest.commands`. Trigger: `commands`. */
  onCommand?(command: Command, ctx: Context): void | Promise<void>;
  /** A schedule from `manifest.schedules` firing. Trigger: `schedule`. */
  onSchedule?(schedule: Schedule, ctx: Context): void | Promise<void>;
  /** A member's request. Trigger: `requests`. */
  onRequest?(request: Request, ctx: Context): void | Promise<void>;
  /** An inbound webhook. Trigger: `webhook`. */
  onWebhook?(webhook: Webhook, ctx: Context): void | Promise<void>;
}

/** An App: its manifest and its handlers. */
export interface AppDefinition extends Handlers {
  manifest: Manifest;
}

const APP_MARK = Symbol.for("pollis.app");

/** A host function refused a call. The message says which manifest field refused it. */
export class RefusedError extends Error {
  constructor(message: string) {
    super(message);
    this.name = "RefusedError";
  }
}

/**
 * Define an App. Use it as the module's default export:
 * `export default app({ manifest: {...}, onCommand(cmd, ctx) {...} })`.
 */
export function app<T extends AppDefinition>(definition: T): T {
  if (definition === null || typeof definition !== "object") {
    throw new TypeError("app() takes an object: { manifest, onMessage, onCommand, ... }");
  }
  if (definition.manifest === null || typeof definition.manifest !== "object") {
    throw new TypeError("app() needs a `manifest` object");
  }
  Object.defineProperty(definition, APP_MARK, { value: true });
  return definition;
}

/** Whether a value came from {@link app}. */
export function isApp(value: unknown): value is AppDefinition {
  return typeof value === "object" && value !== null && (value as Record<symbol, unknown>)[APP_MARK] === true;
}
