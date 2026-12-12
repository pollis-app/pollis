// A Discord move waiting on Discord's screen (#1180): which group it was begun for, so the app
// link `pollis://discord-move` (app/discord-move.tsx) can finish it when the router delivers the
// return. Memory only; a killed app begins again from Bring in history.

let groupId: string | null = null;

export const pendingMove = {
  start(id: string): void {
    groupId = id;
  },
  clear(id?: string): void {
    if (id === undefined || id === groupId) {
      groupId = null;
    }
  },
  get groupId(): string | null {
    return groupId;
  },
};
