// A Discord claim (#2465) waiting on the browser: which group and channel it was started from,
// so the claims page shows it as waiting and the app-link screen (which reads it before
// finishing) can return there. Memory only;
// the core keeps the claim's secret half, and a killed app simply starts again.

import { makeAutoObservable } from "mobx";

interface PendingClaim {
  groupId: string;
  conversationId: string;
  nonce: string;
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
