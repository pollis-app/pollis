import React, { useCallback, useEffect, useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { ChevronLeft, ChevronRight, FileIcon, Play, X } from "lucide-react";
import { getMediaUrl, peekMediaUrl } from "../../services/r2-upload";
import { useResolveMediaUrl } from "../../hooks/useResolveMediaUrl";
import { AttachmentDisplay } from "../Message/AttachmentDisplay";
import type { MessageAttachment } from "../../types";
import { PressButton } from "../ui/PressButton";
import { IconButton } from "../ui/IconButton";
import { FOCUS_RING } from "../ui/focusRing";
import { observer } from "mobx-react-lite";
import { useSensitiveReveal } from "../../hooks/useSensitiveReveal";
import { SensitiveCover } from "./SensitiveCover";
import { BlurhashCanvas } from "./BlurhashCanvas";
import { SensitiveHideButton } from "./SensitiveHideButton";
import { thumbnailUrl } from "../../utils/thumbnailUrl";
import { EmptyState } from "../ui/EmptyState";
import { WindowLayer } from "../ui/WindowLayer";

interface MediaGalleryViewProps {
  /** Newest first; the caller orders. */
  attachments: MessageAttachment[];
  emptyLabel: string;
}

/** Photo roll over any attachment set (#107): tile grid + viewer, other files listed below. */
export const MediaGalleryView: React.FC<MediaGalleryViewProps> = ({
  attachments,
  emptyLabel,
}) => {
  const { t } = useTranslation("vault");
  const [viewerIndex, setViewerIndex] = useState<number | null>(null);

  const media = useMemo(
    () =>
      attachments.filter(
        (a) =>
          a.content_type.startsWith("image/") ||
          a.content_type.startsWith("video/"),
      ),
    [attachments],
  );
  const files = useMemo(
    () =>
      attachments.filter(
        (a) =>
          !a.content_type.startsWith("image/") &&
          !a.content_type.startsWith("video/"),
      ),
    [attachments],
  );

  const step = useCallback(
    (delta: number) => {
      setViewerIndex((current) => {
        if (current === null || media.length === 0) {
          return current;
        }
        return (current + delta + media.length) % media.length;
      });
    },
    [media.length],
  );

  // Capture phase + stopImmediatePropagation: nav.back also binds Escape.
  useEffect(() => {
    if (viewerIndex === null) {
      return;
    }
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        event.stopImmediatePropagation();
        setViewerIndex(null);
      } else if (event.key === "ArrowRight") {
        step(1);
      } else if (event.key === "ArrowLeft") {
        step(-1);
      }
    };
    window.addEventListener("keydown", onKeyDown, true);
    return () => window.removeEventListener("keydown", onKeyDown, true);
  }, [viewerIndex, step]);

  if (attachments.length === 0) {
    return (
      <EmptyState background={false} testId="media-gallery-empty">
        {emptyLabel}
      </EmptyState>
    );
  }

  return (
    <div className="h-full overflow-y-auto px-4 py-3" data-testid="media-gallery">
      {media.length > 0 && (
        <div className="grid grid-cols-[repeat(auto-fill,minmax(8rem,1fr))] gap-1">
          {media.map((attachment, index) => (
            <GalleryTile
              key={attachment.id}
              attachment={attachment}
              onOpen={() => setViewerIndex(index)}
            />
          ))}
        </div>
      )}

      {files.length > 0 && (
        <div className="mt-4 flex flex-col gap-2">
          <h2 className="text-secondary font-medium uppercase tracking-widest text-muted">
            {t("media.filesHeading")}
          </h2>
          {files.map((attachment) => (
            <AttachmentDisplay key={attachment.id} attachment={attachment} />
          ))}
        </div>
      )}

      {viewerIndex !== null && media[viewerIndex] ? (
        <GalleryViewer
          attachment={media[viewerIndex]}
          position={t("media.position", {
            index: viewerIndex + 1,
            total: media.length,
          })}
          hasMultiple={media.length > 1}
          onStep={step}
          onClose={() => setViewerIndex(null)}
        />
      ) : null}
    </div>
  );
};

interface GalleryTileProps {
  attachment: MessageAttachment;
  onOpen: () => void;
}

const GalleryTile = observer(({
  attachment,
  onOpen,
}: GalleryTileProps) => {
  const { t } = useTranslation("chat");
  // Sensitive media (#1568): covered until revealed; reveal shared with the log.
  const sensitivity = useSensitiveReveal(attachment);
  // Already resolved (the chat view drew it): no placeholder on a tab switch.
  const [url, setUrl] = useState<string | null>(() =>
    attachment.object_key ? peekMediaUrl(attachment) : null,
  );
  const [failed, setFailed] = useState(false);
  const isVideo = attachment.content_type.startsWith("video/");
  const isPending = !attachment.object_key;

  useResolveMediaUrl(attachment, !isPending && !url && !failed, setUrl, () => setFailed(true));

  // The chat card's shape (AttachmentDisplay: the panel radius, no frame), in both skins.
  const shape = "relative aspect-square overflow-hidden rounded-panel bg-surface-raised";
  if (sensitivity.hidden) {
    // One click only reveals; a video does not open.
    return (
      <PressButton
        type="button"
        activateOn="click"
        onClick={sensitivity.reveal}
        title={attachment.filename}
        aria-label={t("attachment.sensitiveReveal", { filename: attachment.filename })}
        data-testid="media-gallery-tile"
        data-sensitive="hidden"
        className={`${shape} w-full`}
      >
        <SensitiveCover blurhash={attachment.blurhash} />
      </PressButton>
    );
  }

  const tile = (
    <PressButton
      type="button"
      onClick={onOpen}
      title={attachment.filename}
      data-testid="media-gallery-tile"
      data-sensitive={sensitivity.sensitive ? "revealed" : undefined}
      className={`${shape} ${sensitivity.sensitive ? "w-full" : ""}`}
      style={{ cursor: "zoom-in" }}
    >
      {url && !isVideo ? (
        <img
          src={thumbnailUrl(url)}
          alt={attachment.filename}
          loading="lazy"
          className="h-full w-full object-cover"
          onError={() => setFailed(true)}
        />
      ) : url && isVideo ? (
        <video
          src={url}
          muted
          preload="metadata"
          className="h-full w-full object-cover"
          onError={() => setFailed(true)}
        />
      ) : attachment.blurhash ? (
        <BlurhashCanvas hash={attachment.blurhash} />
      ) : (
        <div className="flex h-full w-full items-center justify-center text-muted">
          <FileIcon size={20} aria-hidden />
        </div>
      )}
      {isVideo && (
        <span className="absolute inset-0 flex items-center justify-center">
          <span className="flex h-8 w-8 items-center justify-center rounded-full bg-surface-high text-fg">
            <Play size={16} aria-hidden fill="currentColor" />
          </span>
        </span>
      )}
    </PressButton>
  );
  if (!sensitivity.sensitive) {
    return tile;
  }
  return (
    <div className="relative">
      {tile}
      <SensitiveHideButton filename={attachment.filename} onHide={sensitivity.hide} />
    </div>
  );
});

interface GalleryViewerProps {
  attachment: MessageAttachment;
  position: string;
  hasMultiple: boolean;
  onStep: (delta: number) => void;
  onClose: () => void;
}

const GalleryViewer = observer(({
  attachment,
  position,
  hasMultiple,
  onStep,
  onClose,
}: GalleryViewerProps) => {
  const { t } = useTranslation("vault");
  const { t: tChat } = useTranslation("chat");
  const sensitivity = useSensitiveReveal(attachment);
  // Already resolved (the chat view drew it): no placeholder on a tab switch.
  const [url, setUrl] = useState<string | null>(() =>
    attachment.object_key ? peekMediaUrl(attachment) : null,
  );
  const isVideo = attachment.content_type.startsWith("video/");

  useEffect(() => {
    let mounted = true;
    setUrl(null);
    getMediaUrl(attachment)
      .then((resolved) => {
        if (mounted) {
          setUrl(resolved);
        }
      })
      .catch(() => {
        /* empty frame + filename is the failure state */
      });
    return () => {
      mounted = false;
    };
  }, [attachment.object_key, attachment.content_hash, attachment.content_type]);

  return (
    <WindowLayer>
      <div
        data-testid="media-gallery-viewer"
        data-window-viewer=""
        onClick={onClose}
        style={{
          position: "fixed",
          inset: 0,
          zIndex: 9999,
          background: "rgba(0,0,0,0.92)",
          display: "flex",
          alignItems: "center",
          justifyContent: "center",
        }}
      >
        <div className="absolute start-4 top-3 text-secondary text-muted">
          <span className="me-3">{position}</span>
          <span>{attachment.filename}</span>
        </div>
        <IconButton size="md" onClick={onClose} aria-label={t("media.close")} className="absolute end-4 top-3">
          <X size={22} aria-hidden />
        </IconButton>

        {hasMultiple && (
          <IconButton
            size="md"
            data-testid="media-gallery-prev"
            onClick={(event) => {
              event.stopPropagation();
              onStep(-1);
            }}
            aria-label={t("media.previous")}
            className="absolute start-3 top-1/2 -translate-y-1/2"
          >
            <ChevronLeft size={24} aria-hidden className="rtl-mirror" />
          </IconButton>
        )}

        <div onClick={(event) => event.stopPropagation()}>
          {sensitivity.hidden ? (
            <PressButton
              activateOn="click"
              data-testid="media-gallery-viewer-cover"
              onClick={sensitivity.reveal}
              aria-label={tChat("attachment.sensitiveReveal", { filename: attachment.filename })}
              className={`relative block h-[60vh] w-[60vh] max-w-[90vw] overflow-hidden rounded-panel ${FOCUS_RING}`}
            >
              <SensitiveCover blurhash={attachment.blurhash} />
            </PressButton>
          ) : url && isVideo ? (
            // eslint-disable-next-line jsx-a11y/media-has-caption
            <video
              src={url}
              controls
              autoFocus
              style={{ maxWidth: "90vw", maxHeight: "85vh" }}
            />
          ) : url ? (
            <img
              src={url}
              alt={attachment.filename}
              style={{ maxWidth: "90vw", maxHeight: "85vh", objectFit: "contain" }}
            />
          ) : (
            <div className="p-8 text-body text-muted">{attachment.filename}</div>
          )}
        </div>

        {hasMultiple && (
          <IconButton
            size="md"
            data-testid="media-gallery-next"
            onClick={(event) => {
              event.stopPropagation();
              onStep(1);
            }}
            aria-label={t("media.next")}
            className="absolute end-3 top-1/2 -translate-y-1/2"
          >
            <ChevronRight size={24} aria-hidden className="rtl-mirror" />
          </IconButton>
        )}
      </div>
    </WindowLayer>
  );
});
