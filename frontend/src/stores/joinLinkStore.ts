import { makeAutoObservable } from "mobx";
import type { ReceivedJoinLink } from "../bridge/joinLinks";

/**
 * The join link the app was opened with (#2401), held until the join screens (#2410) act on it.
 * Holding one joins nothing: joining is `join_server`, after the user agrees.
 */
class JoinLinkStore {
  pending: ReceivedJoinLink | null = null;

  constructor() {
    makeAutoObservable(this);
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
