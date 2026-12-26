import React from "react";
import { useQuery } from "@tanstack/react-query";
import { Avatar } from "../ui/Avatar";
import { getMediaUrl } from "../../services/r2-upload";
import type { OriginAvatar } from "../../utils/messageOrigin";
import type { MessageAttachment } from "../../types";

interface ImportedAuthorAvatarProps {
  /** Their picture in the Discord server, stored in Pollis; null: none. */
  avatar: OriginAvatar | null;
  name: string;
  size?: number;
}

/** The picture as the attachment it is: a shared object (#2109), opened by its own digest. */
function asAttachment(a: OriginAvatar): MessageAttachment {
  return {
    id: a.content_hash,
    object_key: a.object_key,
    content_hash: a.content_hash,
    sha256: a.sha256,
    key_scope: { kind: "content" },
    version: 2,
    filename: "avatar.png",
    content_type: a.content_type,
    file_size: 0,
    uploaded_at: 0,
  };
}

/**
 * A moved group's author who is on no Pollis account (#1180): their picture in the Discord
 * server, which the move stored in Pollis, else the letter of their name. While it opens, and if
 * it cannot, the letter is drawn.
 */
export const ImportedAuthorAvatar: React.FC<ImportedAuthorAvatarProps> = ({ avatar, name, size = 36 }) => {
  const { data: url } = useQuery({
    queryKey: ["imported-author-avatar", avatar?.content_hash ?? null],
    queryFn: () => (avatar ? getMediaUrl(asAttachment(avatar)) : Promise.resolve(null)),
    enabled: !!avatar,
    staleTime: Infinity,
    retry: 1,
  });
  return <Avatar letter={name} alt={name} size={size} imageUrl={url ?? null} testId="message-source-avatar" />;
};
