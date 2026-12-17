// A Worker for `worker-tests/workerd-files.test.ts` (#2545): runs the relay's real attachment
// download (`worker/files.ts`) inside workerd, with workerd's own `fetch` and `Request`, so an
// option Node accepts and workerd refuses (as `redirect: "error"` was) fails a test.
//
// GET /?url=<file url>&size=<n> answers the download's outcome: `{ kind, bytes? }`.

import { download } from "../../worker/files.ts";
import type { Env } from "../../worker/env.ts";

export default {
  async fetch(request: Request, env: Env): Promise<Response> {
    const q = new URL(request.url).searchParams;
    const got = await download(env, q.get("url") ?? "", Number(q.get("size") ?? "0"));
    return Response.json(got.kind === "ok" ? { kind: "ok", bytes: got.bytes.length } : { kind: got.kind });
  },
};
