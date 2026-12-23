import { stat } from "node:fs/promises";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { run } from "./exec.ts";
import { transcribeMedia } from "./transcribe.ts";

export const MAX_AUDIO_BYTES = 500 * 1024 * 1024;
export const MAX_SECONDS = 6 * 3600;
const ytDlp = process.env.PODCAST_YTDLP || fileURLToPath(new URL("../yt-dlp", import.meta.url));
const cookies = process.env.PODCAST_YTDLP_COOKIES;
const common = ["--no-config", "--no-playlist", "--js-runtimes", `node:${process.execPath}`,
  ...(cookies ? ["--cookies", cookies] : [])];

/** A processed submission. Its audio is audio.mp3 in the directory it was processed in. */
export interface Processed {
  title: string; description: string; credit: string; duration: number; bytes: number; source: string; vtt: string;
}

export async function exists(path: string): Promise<boolean> {
  try { await stat(path); return true; } catch { return false; }
}
export async function mediaInfo(url: string): Promise<any> {
  return JSON.parse(await run(ytDlp, [...common, "--skip-download", "--dump-single-json", url], 120_000));
}
/** Download a page's audio as audio.mp3 in `directory`. */
export async function downloadMp3(url: string, directory: string): Promise<void> {
  await run(ytDlp, [...common, "--extract-audio", "--audio-format", "mp3", "--audio-quality", "5",
    "--max-filesize", "500M", "-o", join(directory, "audio.%(ext)s"), url], 2 * 3600_000);
}
export async function audioBytes(audio: string): Promise<number> {
  const bytes = (await stat(audio)).size;
  if (bytes < 1000 || bytes >= MAX_AUDIO_BYTES) throw new Error("Audio outside allowed size");
  return bytes;
}

export async function processYoutube(id: string, directory: string): Promise<Processed> {
  if (!/^[a-zA-Z0-9_-]{11}$/.test(id)) throw new Error("Invalid video id");
  const source = `https://www.youtube.com/watch?v=${id}`;
  const info = await mediaInfo(source);
  if (info.id !== id || !info.title || !Number.isFinite(info.duration) || info.duration < 1 ||
      info.duration > MAX_SECONDS || info.is_live) {
    throw new Error("Video must be available and at most six hours long");
  }
  await downloadMp3(source, directory);
  const audio = join(directory, "audio.mp3");
  return {
    title: String(info.title).slice(0, 300), description: String(info.description || "").slice(0, 4000),
    credit: String(info.uploader || "").slice(0, 200), duration: Math.round(info.duration),
    bytes: await audioBytes(audio), source, vtt: await transcribeMedia(audio)
  };
}
