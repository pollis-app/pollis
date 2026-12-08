declare module 'pollis:app/types@0.1.0' {
  /**
   * Opaque message id (the envelope id).
   */
  export type MessageId = string;
  /**
   * Opaque channel id.
   */
  export type ChannelId = string;
  export interface Author {
    id: string,
    displayName: string,
    isBot: boolean,
  }
  /**
   * Attachment metadata. An App never receives a member's attachment bytes;
   * it can attach files to a message it forwards (`fetch-file`,
   * `stage-file`, `post-forwarded-files`).
   */
  export interface Attachment {
    name: string,
    mimeType: string,
    size: bigint,
  }
  export interface Message {
    id: MessageId,
    channel: ChannelId,
    author: Author,
    text: string,
    attachments: Array<Attachment>,
    /**
     * The message this one replies to, if any.
     */
    replyTo?: MessageId,
    /**
     * The thread root this message belongs to, if any.
     */
    thread?: MessageId,
    /**
     * Unix milliseconds.
     */
    sentAt: bigint,
    /**
     * Unix milliseconds of the last edit, if edited.
     */
    editedAt?: bigint,
  }
  /**
   * A slash command addressed to this App (#2018).
   */
  export interface Command {
    /**
     * Command name without the leading slash.
     */
    name: string,
    /**
     * Everything after the command name, unparsed.
     */
    args: string,
    /**
     * The message that carried the command.
     */
    message: Message,
  }
  /**
   * A schedule firing.
   */
  export interface Schedule {
    /**
     * The schedule's name as declared by the App.
     */
    name: string,
    /**
     * The slot this firing is for, unix milliseconds.
     */
    slot: bigint,
  }
  /**
   * A request addressed to this App by a member.
   */
  export interface Request {
    id: string,
    requester: Author,
    body: string,
  }
  /**
   * An inbound webhook delivery.
   */
  export interface Webhook {
    deliveryId: string,
    headers: Array<[string, string]>,
    body: Uint8Array,
  }
  export interface MessageFilter {
    /**
     * Only this channel; all granted channels when absent.
     */
    channel?: ChannelId,
    /**
     * Unix milliseconds, inclusive. Clamped to the granted history window.
     */
    since?: bigint,
    /**
     * Unix milliseconds, exclusive.
     */
    until?: bigint,
    /**
     * Upper bound on results; the runtime may return fewer.
     */
    limit: number,
  }
  export interface HttpRequest {
    method: string,
    /**
     * Absolute `https://` URL whose host is in the granted egress list.
     */
    url: string,
    headers: Array<[string, string]>,
    body?: Uint8Array,
  }
  export interface HttpResponse {
    status: number,
    headers: Array<[string, string]>,
    body: Uint8Array,
  }
  /**
   * Who wrote a message this App forwards from outside Pollis (#1180), so
   * members see that author rather than the bot. Checked by the runtime:
   * `source` is one it accepts (`discord`), ids are 1 to 32 digits, names at
   * most 100 characters.
   */
  export interface Origin {
    /**
     * The platform the message came from: `discord`.
     */
    source: string,
    /**
     * The author's id there.
     */
    authorId: string,
    /**
     * The author's display name at the time.
     */
    authorName: string,
    authorUsername?: string,
    authorIsBot: boolean,
    /**
     * The message's id there. `edit-forwarded` and `delete-forwarded`
     * find the forwarded message by it.
     */
    messageId: string,
    /**
     * Unix milliseconds, when it was written there.
     */
    sentAt: bigint,
    /**
     * Unix milliseconds of its last edit there.
     */
    editedAt?: bigint,
    /**
     * The id there of the message it replied to; members' apps link the
     * reply to that message when it was forwarded too.
     */
    replyTo?: string,
  }
  /**
   * A file the runtime holds for this job (#2462), from `fetch-file` or
   * `stage-file`, to attach with `post-forwarded-files`. Its bytes stay
   * in the runtime, never in the App's memory.
   */
  export interface StagedFile {
    /**
     * Opaque; valid in this job only, and used by one post at most.
     */
    id: string,
    /**
     * Bytes.
     */
    size: bigint,
  }
  /**
   * # Variants
   * 
   * ## `"trace"`
   * 
   * ## `"debug"`
   * 
   * ## `"info"`
   * 
   * ## `"warn"`
   * 
   * ## `"error"`
   */
  export type LogLevel = "trace" | "debug" | "info" | "warn" | "error";
}
