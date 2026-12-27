// One video page of the media viewer (#1248); the named copy is taken only while on screen.

import { useEffect, useState } from "react";
import { View } from "react-native";
import { useVideoPlayer, VideoView } from "expo-video";
import { useNamedMediaUri } from "../../hooks/useNamedMediaUri";
import { MediaStatus } from "./MediaStatus";
import { mediaProblem } from "../../lib/media/removed";
import type { MessageAttachment } from "../../types";

export function VideoPage({
  attachment,
  width,
  height,
  active,
  testID,
}: {
  attachment: MessageAttachment;
  width: number;
  height: number;
  active: boolean;
  testID?: string;
}) {
  const { uri, error } = useNamedMediaUri(attachment, active);
  // `useCaching` stays off: no copy of decrypted video.
  const player = useVideoPlayer(uri ? { uri } : null, (p) => {
    p.loop = false;
  });

  // The picture is on screen, not just the sound (#2600).
  const [rendered, setRendered] = useState(false);

  useEffect(() => {
    if (!active) {
      player.pause();
      setRendered(false);
    }
  }, [active, player]);

  if (!active || (!uri && !error)) {
    return (
      <View testID={testID} style={{ width, height }}>
        <MediaStatus state={active ? "loading" : "idle"} />
      </View>
    );
  }
  if (error || !uri) {
    const problem = mediaProblem(attachment, error);
    return (
      <View testID={testID} style={{ width, height }}>
        <MediaStatus state={problem === "removed" || problem === "update" ? problem : "error"} />
      </View>
    );
  }
  return (
    <View testID={testID} style={{ width, height }}>
      <VideoView
        testID={rendered ? "media-video-rendered" : "media-video-loading"}
        onFirstFrameRender={() => setRendered(true)}
        player={player}
        nativeControls
        contentFit="contain"
        fullscreenOptions={{ enable: true }}
        allowsPictureInPicture={false}
        accessibilityLabel={attachment.filename}
        style={{ width, height }}
      />
    </View>
  );
}
