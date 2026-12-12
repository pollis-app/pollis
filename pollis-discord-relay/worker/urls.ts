// The relay's own URLs.

import { type Env } from "./env.ts";

/** The Discord application's one redirect URL: server links (moves) and claims share it. */
export function redirectUri(env: Env): string {
  return env.PUBLIC_ORIGIN.replace(/\/+$/, "") + "/oauth/callback";
}
