import { useEffect } from "react";
import { reaction } from "mobx";
import { useRouter } from "@tanstack/react-router";
import { inviteLinkStore } from "../stores/inviteLinkStore";

/**
 * Open the invite page for a `pollis://invite/<token>` link the app was opened with: the one held
 * from launch once the signed-in shell mounts, then each one that arrives while it runs. Mounted
 * once, in the app shell. The page only previews the group; joining takes a press (#1094).
 */
export function useInviteLinkArrivals() {
  const router = useRouter();
  useEffect(
    () =>
      reaction(
        () => inviteLinkStore.pending,
        (token) => {
          if (!token) {
            return;
          }
          inviteLinkStore.clear();
          void router.navigate({ to: "/invite/$token", params: { token } });
        },
        { fireImmediately: true },
      ),
    [router],
  );
}
