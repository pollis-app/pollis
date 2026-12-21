// A moved group's author who is on no Pollis account (#1180): their picture in the Discord server,
// which the move stored in Pollis as a shared file, else the letter of their name. Opened like a
// shared attachment (`useMediaUri`), never from Discord; the letter while it opens or if it
// cannot. Drawn through the one UserAvatar, with no user behind it (no presence dot).
// Desktop: `frontend/src/components/Message/ImportedAuthorAvatar.tsx`.

import { useMemo } from "react";
import { UserAvatar } from "../UserAvatar";
import { useMediaUri } from "../../hooks/useMediaUri";
import type { OriginAvatar } from "../../lib/messageOrigin";

export function ImportedAuthorAvatar({
  avatar,
  label,
  size,
  testID,
}: {
  avatar: OriginAvatar | null;
  label: string;
  size: number;
  testID?: string;
}) {
  // A shared object (#2109): opened by the digest its reference carries.
  const attachment = useMemo(
    () => (avatar ? { ...avatar, key_scope: { kind: "content" as const } } : null),
    [avatar],
  );
  const { uri } = useMediaUri(attachment);
  return <UserAvatar userId={null} previewUri={uri} label={label} size={size} testID={testID} />;
}
