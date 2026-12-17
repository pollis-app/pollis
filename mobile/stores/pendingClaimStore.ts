// A Discord claim (#2465) waiting on the browser: which group and channel it was started from,
// so the claims page shows it as waiting and the app-link screen can return there, and the
// sign-in page's address, for Copy link (#2545). Memory only;
// the core keeps the claim's secret half, and a killed app simply starts again.

import { makeAutoObservable } from "mobx";

interface PendingClaim {
  groupId: string;
  conversationId: string;
  nonce: string;
  /** Discord's sign-in page (via the relay), for Copy link. */
  url: string;
}

class PendingClaimStore {
  pending: PendingClaim | null = null;

  constructor() {
    makeAutoObservable(this, {}, { autoBind: true });
  }

  start(claim: PendingClaim) {
    this.pending = claim;
  }

  clear() {
    this.pending = null;
  }
}

export const pendingClaimStore = new PendingClaimStore();
