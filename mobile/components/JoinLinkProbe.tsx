import { View } from "react-native";
import { observer } from "mobx-react-lite";
import { joinLinkStore } from "../stores/joinLinkStore";

// Full-size: Android's hierarchy omits a tiny empty view, so Maestro could not see it.
const PROBE = { position: "absolute", top: 0, bottom: 0, start: 0, end: 0 } as const;

// Invisible e2e hook (#2401): `join-link-pending-<server url>` once a join link the core accepted
// is waiting for the join screens (#2410), else `join-link-none`.
export const JoinLinkProbe = observer(function JoinLinkProbe() {
  const pending = joinLinkStore.pending;
  return (
    <View
      testID={pending ? `join-link-pending-${pending.info.url}` : "join-link-none"}
      collapsable={false}
      pointerEvents="none"
      style={PROBE}
    />
  );
});
