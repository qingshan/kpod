import { createHash } from "node:crypto";
import { join } from "node:path";
import { run } from "./exec.ts";
import { audioBytes, downloadMp3, exists, MAX_AUDIO_BYTES, MAX_SECONDS, mediaInfo, type Processed } from "./media.ts";
import { appleStreamFromHtml, transcribeMedia } from "./transcribe.ts";

export function podcastPageUrl(value: unknown): string | null {
  if (typeof value !== "string" || value.length > 2048) return null;
  try {
    const url = new URL(value);
    if (url.protocol !== "https:" || url.username || url.password || !url.hostname.includes(".") ||
        /^(?:localhost|\d+(?:\.\d+){3})$/.test(url.hostname)) return null;
    if (url.hostname === "podcasts.apple.com" && !/^\d+$/.test(url.searchParams.get("i") || "")) return null;
    url.hash = "";
    return url.href;
  } catch { return null; }
}

export function podcastPageId(url: string): string {
  return createHash("sha256").update(url).digest("hex").slice(0, 24);
}

function decodeHtml(value: string): string {
  return value.replace(/&(?:amp|quot|apos|lt|gt|#39|#x27);/gi, code => ({
    "&amp;": "&", "&quot;": '"', "&apos;": "'", "&lt;": "<", "&gt;": ">",
    "&#39;": "'", "&#x27;": "'"
  })[code.toLowerCase()] || code).trim();
}

export function pageMetadata(html: string): { title: string; description: string; show: string; audio: string } {
  const fields: Record<string, string> = {};
  for (const tag of html.match(/<meta\b[^>]*>/gi) || []) {
    const attrs: Record<string, string> = {};
    for (const match of tag.matchAll(/([\w:-]+)\s*=\s*(["'])(.*?)\2/g)) attrs[match[1].toLowerCase()] = decodeHtml(match[3]);
    const name = attrs.property || attrs.name;
    if (name && attrs.content) fields[name.toLowerCase()] = attrs.content;
  }
  const audioTag = /<audio\b[^>]*\bsrc=["']([^"']+)["']/i.exec(html);
  return {
    title: fields["og:title"] || fields["twitter:title"] || "",
    description: fields["og:description"] || fields.description || "",
    show: fields["og:site_name"] || "",
    audio: fields["og:audio"] || fields["og:audio:url"] || (audioTag ? decodeHtml(audioTag[1]) : "")
  };
}

export function appleEpisodeMetadata(html: string, episodeId: string): { title: string; show: string; duration: number; audio: string } | null {
  const match = html.match(/<script[^>]*\bid=["']serialized-server-data["'][^>]*>([\s\S]*?)<\/script>/i);
  if (!match) return null;
  let found: any = null;
  function visit(value: any): void {
    if (found || !value || typeof value !== "object") return;
    if (String(value.contentId || "") === episodeId && value.streamUrl && value.showOffer?.title) {
      found = value; return;
    }
    for (const part of Object.values(value)) visit(part);
  }
  try { visit(JSON.parse(match[1])); } catch { return null; }
  const streams = found ? [found.streamUrl, ...(found.mediaEnclosures || []).map((item: any) => item.streamUrl)]
    .filter((value: unknown): value is string => typeof value === "string") : [];
  streams.sort((a: string, b: string) => Number(!/\.mp3(?:$|\?)/i.test(a)) - Number(!/\.mp3(?:$|\?)/i.test(b)));
  return found ? { title: String(found.title || ""), show: String(found.showOffer.title),
    duration: Number(found.duration || 0), audio: streams[0] || "" } : null;
}

export async function processPodcastPage(id: string, pageUrl: string, directory: string): Promise<Processed> {
  if (podcastPageUrl(pageUrl) !== pageUrl || podcastPageId(pageUrl) !== id) {
    throw new Error("Invalid podcast page");
  }
  const apple = new URL(pageUrl).hostname === "podcasts.apple.com";
  const info = apple ? null : await mediaInfo(pageUrl).catch(() => null);
  let page: ReturnType<typeof pageMetadata> | null = null;
  let appleMeta: ReturnType<typeof appleEpisodeMetadata> = null;
  if (!info || !info.title || !info.series) {
    const response = await fetch(pageUrl, { headers: { "User-Agent": "Mozilla/5.0" }, signal: AbortSignal.timeout(30_000) });
    if (!response.ok) throw new Error(`Episode page returned ${response.status}`);
    const html = (await response.text()).slice(0, 4_000_000);
    page = pageMetadata(html);
    if (apple) {
      appleMeta = appleEpisodeMetadata(html, new URL(pageUrl).searchParams.get("i") || "");
      page.audio = appleMeta?.audio || appleStreamFromHtml(html);
    }
  }
  const title = String(appleMeta?.title || info?.title || page?.title || "").slice(0, 300);
  if (!title) throw new Error("Episode page has no title");
  const credit = String(appleMeta?.show || info?.series || info?.playlist_title || page?.show ||
    info?.channel || info?.uploader || "Podcast").slice(0, 200);
  const audio = join(directory, "audio.mp3");
  if (info) {
    try { await downloadMp3(pageUrl, directory); }
    catch (error) { if (!page?.audio) throw error; }
  }
  if (!await exists(audio)) {
    const stream = page?.audio ? new URL(page.audio, pageUrl).href : "";
    if (!podcastPageUrl(stream)) throw new Error("Episode page has no downloadable audio");
    await run("ffmpeg", ["-y", "-user_agent", "Mozilla/5.0", "-i", stream, "-vn", "-c:a", "libmp3lame",
      "-q:a", "5", "-fs", String(MAX_AUDIO_BYTES), audio], 2 * 3600_000);
  }
  const bytes = await audioBytes(audio);
  // RSS duration must match the converted file used for playback.
  const duration = Number((await run("ffprobe", ["-v", "error", "-show_entries", "format=duration",
    "-of", "default=noprint_wrappers=1:nokey=1", audio], 60_000)).trim());
  if (!Number.isFinite(duration) || duration < 1 || duration > MAX_SECONDS) throw new Error("Episode must be at most six hours long");
  return { title, description: String(info?.description || page?.description || "").slice(0, 4000),
    credit, duration: Math.round(duration), bytes, source: pageUrl, vtt: await transcribeMedia(audio) };
}
