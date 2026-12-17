import { makeAutoObservable } from "mobx";

/**
 * The token of the `pollis://invite/<token>` link the app was opened with, held until the signed-in
 * app shell opens its invite page (`useInviteLinkArrivals`). Holding one redeems nothing: that
 * takes a press on Join (#1094).
 */
class InviteLinkStore {
  pending: string | null = null;

  constructor() {
    makeAutoObservable(this);
  }

  /** The newest link wins. */
  receive(token: string) {
    this.pending = token;
  }

  clear() {
    this.pending = null;
  }
}

export const inviteLinkStore = new InviteLinkStore();
