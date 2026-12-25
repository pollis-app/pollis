/**
 * The media server's small still for a tile. The webview keeps a drawn image decoded at its own
 * size, so a photo in a 96px tile would hold ~47 MB. Blob and other URLs have no such rendition.
 */
export function thumbnailUrl(url: string): string {
  return url.startsWith("http://127.0.0.1:") ? `${url}?thumb` : url;
}
