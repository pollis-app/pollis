// The join link the app was opened with (#2401): `pollis://join/<host>#<secret>`, from a
// self-hosted server's "Open in Pollis" button. Held until the join screens (#2410) act on it;
// holding one joins nothing, joining is `join_server` after the user agrees. Memory only.

import { makeAutoObservable } from "mobx";

export interface JoinLinkInfo {
  /** The server's address, `https://host[:port]`. */
  url: string;
  /** The link carries a sign-up pass (an invite). */
  invite: boolean;
  /** The link pins the server's certificate. */
  cert_pinned: boolean;
}

export interface ReceivedJoinLink {
  link: string;
  info: JoinLinkInfo;
}

class JoinLinkStore {
  pending: ReceivedJoinLink | null = null;

  constructor() {
    makeAutoObservable(this, {}, { autoBind: true });
  }

  /** The newest link wins. */
  receive(link: ReceivedJoinLink) {
    this.pending = link;
  }

  clear() {
    this.pending = null;
  }
}

export const joinLinkStore = new JoinLinkStore();
