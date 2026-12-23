import { createWriteStream, mkdirSync } from "node:fs";
import { rename, rm, stat, writeFile } from "node:fs/promises";
import { join } from "node:path";
import type { DatabaseSync } from "node:sqlite";
import type { Readable } from "node:stream";
import { pipeline } from "node:stream/promises";
import { LEASE_MS, MAX_ATTEMPTS, RETRY_MS, validVtt } from "./jobs.ts";
import { podcastPageId, podcastPageUrl } from "./podcast-process.ts";
import { xml } from "./queue.ts";

export function videoId(value: unknown): string | null {
  if (typeof value !== "string" || value.length > 2048) return null;
  try {
    const url = new URL(value);
    if (url.protocol !== "https:" || url.username || url.password) return null;
    const host = url.hostname.toLowerCase();
    const id = host === "youtu.be" && /^\/[a-zA-Z0-9_-]{11}\/?$/.test(url.pathname)
      ? url.pathname.slice(1).replace(/\/$/, "")
      : ["youtube.com", "www.youtube.com", "m.youtube.com"].includes(host) && url.pathname === "/watch"
        ? url.searchParams.get("v") : null;
    return id && /^[a-zA-Z0-9_-]{11}$/.test(id) ? id : null;
  } catch { return null; }
}

/** What differs between submitted YouTube videos and submitted podcast pages. */
export interface Kind {
  name: "youtube" | "podcast"; label: string;
  /** Prefix for this kind's URL paths, and for its data directories. */
  path: string; files: string;
  table: string; schema: string;
  /** Column naming the video's uploader or the episode's show. */
  credit: "uploader" | "show";
  title: string; description: string;
  id: string; invalid: string;
  parse(url: unknown): { id: string; source: string } | null;
}

const columns = `state TEXT NOT NULL, attempts INTEGER NOT NULL DEFAULT 0,
  next_attempt INTEGER NOT NULL DEFAULT 0, error TEXT NOT NULL DEFAULT '',
  title TEXT NOT NULL DEFAULT '', description TEXT NOT NULL DEFAULT '',
  duration INTEGER NOT NULL DEFAULT 0, bytes INTEGER NOT NULL DEFAULT 0,
  published INTEGER NOT NULL DEFAULT 0`;

export const youtube: Kind = {
  name: "youtube", label: "YouTube episode", path: "", files: "", table: "episodes", credit: "uploader",
  schema: `id TEXT PRIMARY KEY, ${columns}, source TEXT NOT NULL DEFAULT '', uploader TEXT NOT NULL DEFAULT ''`,
  title: "My YouTube Podcast", description: "Videos saved as podcast episodes.",
  id: "[a-zA-Z0-9_-]{11}", invalid: "Submit a single YouTube video URL",
  parse(url) {
    const id = videoId(url);
    return id ? { id, source: `https://www.youtube.com/watch?v=${id}` } : null;
  }
};
export const podcast: Kind = {
  name: "podcast", label: "Podcast episode", path: "/podcast", files: "podcast-", table: "podcast_episodes", credit: "show",
  schema: `id TEXT PRIMARY KEY, source TEXT NOT NULL UNIQUE, ${columns}, show TEXT NOT NULL DEFAULT ''`,
  title: "My Podcast Episodes", description: "Saved podcast episodes with timed transcripts.",
  id: "[a-f0-9]{24}", invalid: "Submit a public HTTPS podcast episode page",
  parse(url) {
    const source = podcastPageUrl(url);
    return source ? { id: podcastPageId(source), source } : null;
  }
};

export interface Episode {
  id: string; title: string; description: string; credit: string; duration: number;
  bytes: number; published: number; source: string;
}
export function savedFeed(kind: Kind, episodes: Episode[], origin: string): string {
  const root = xml(origin) + kind.path;
  const items = episodes.map(ep => `  <item>
    <title>${xml(ep.title)}</title>
    <guid isPermaLink="false">${kind.name}:${ep.id}</guid>
    <link>${xml(ep.source)}</link>
    <description>${xml(ep.description || `From ${ep.credit}`)}</description>
    <pubDate>${new Date(ep.published).toUTCString()}</pubDate>${kind.credit === "show" ? `
    <itunes:author>${xml(ep.credit)}</itunes:author>` : ""}
    <itunes:duration>${ep.duration}</itunes:duration>
    <enclosure url="${root}/media/${ep.id}.mp3" length="${ep.bytes}" type="audio/mpeg"/>
    <podcast:transcript url="${root}/transcripts/${ep.id}.vtt" type="text/vtt"/>
  </item>`).join("\n");
  return `<?xml version="1.0" encoding="UTF-8"?>
<rss version="2.0" xmlns:itunes="http://www.itunes.com/dtds/podcast-1.0.dtd" xmlns:podcast="https://podcastindex.org/namespace/1.0">
<channel>
  <title>${kind.title}</title>
  <link>${root}/feed.xml</link>
  <description>${kind.description}</description>
  <language>en</language>
${items}
</channel>
</rss>
`;
}

export interface SubmissionJob { kind: Kind["name"]; id: string; source: string; lease: string }

/** Submitted pages of one kind: claimed and processed by the runner, then published here. */
export class SavedMedia {
  constructor(readonly kind: Kind, private db: DatabaseSync, private root: string, private onPublished: () => void = () => {}) {
    for (const folder of ["media", "transcripts"]) mkdirSync(join(root, kind.files + folder), { recursive: true });
    db.exec(`CREATE TABLE IF NOT EXISTS ${kind.table} (${kind.schema})`);
  }
  /** Queue a page, or retry it if it failed. Returns undefined for an unsupported URL. */
  submit(url: unknown): object | undefined {
    const page = this.kind.parse(url);
    if (!page) return undefined;
    this.db.prepare(`INSERT INTO ${this.kind.table}(id,source,state) VALUES (?,?,'pending')
      ON CONFLICT(id) DO UPDATE SET source=excluded.source,state='pending',attempts=0,next_attempt=0,error=''
      WHERE state='error'`).run(page.id, page.source);
    return this.db.prepare(`SELECT id,source,state,error FROM ${this.kind.table} WHERE id=?`).get(page.id);
  }
  status(id: string): object | undefined {
    return this.db.prepare(`SELECT id,source,state,attempts,error,title,${this.kind.credit} FROM ${this.kind.table} WHERE id=?`).get(id);
  }
  feed(origin: string): string {
    const episodes = this.db.prepare(`SELECT id,title,description,${this.kind.credit} AS credit,duration,bytes,published,source
      FROM ${this.kind.table} WHERE state='ready' ORDER BY published DESC`).all() as unknown as Episode[];
    return savedFeed(this.kind, episodes, origin);
  }
  /** Path of a published episode's MP3 or WebVTT file. */
  file(id: string, folder: "media" | "transcripts"): string | undefined {
    const row = this.db.prepare(`SELECT 1 FROM ${this.kind.table} WHERE id=? AND state='ready'`).get(id);
    return row && this.path(id, folder);
  }
  private path(id: string, folder: "media" | "transcripts"): string {
    return join(this.root, this.kind.files + folder, `${id}.${folder === "media" ? "mp3" : "vtt"}`);
  }

  /** Lease the next page to the runner. `next_attempt` is when a claimed page may be claimed again. */
  claim(): SubmissionJob | undefined {
    const { db, kind } = this, now = Date.now();
    const due = "state IN ('pending','processing') AND next_attempt<=?";
    db.prepare(`UPDATE ${kind.table} SET state='error',error='Runner lease expired' WHERE ${due} AND attempts>=?`).run(now, MAX_ATTEMPTS);
    const row = db.prepare(`SELECT id,source,attempts FROM ${kind.table} WHERE ${due} ORDER BY rowid LIMIT 1`)
      .get(now) as { id: string; source: string; attempts: number } | undefined;
    if (!row) return undefined;
    const attempts = row.attempts + 1;
    db.prepare(`UPDATE ${kind.table} SET state='processing',attempts=?,next_attempt=? WHERE id=?`).run(attempts, now + LEASE_MS, row.id);
    return { kind: kind.name, id: row.id, source: row.source, lease: String(attempts) };
  }
  leased(id: string, lease: unknown): boolean {
    return !!this.db.prepare(`SELECT 1 FROM ${this.kind.table} WHERE id=? AND state='processing' AND CAST(attempts AS TEXT)=?
      AND next_attempt>?`).get(id, String(lease), Date.now());
  }
  async receiveAudio(id: string, audio: Readable): Promise<void> {
    await pipeline(audio, createWriteStream(this.path(id, "media") + ".part"));
  }
  /** Publish a leased page after its audio has arrived, or record why it failed. */
  async finish(id: string, result: any): Promise<void> {
    const { kind, db } = this;
    const media = this.path(id, "media"), transcript = this.path(id, "transcripts");
    try {
      if (result.error) throw new Error(String(result.error));
      if (!result.title || !result.source || typeof result.credit !== "string" || !Number.isInteger(result.duration) ||
          !validVtt(result.vtt)) {
        throw new Error("Invalid episode");
      }
      if ((await stat(media + ".part")).size !== result.bytes) throw new Error("Uploaded audio is incomplete");
      await writeFile(transcript + ".part", result.vtt);
      await rename(media + ".part", media);
      await rename(transcript + ".part", transcript);
      db.prepare(`UPDATE ${kind.table} SET state='ready',title=?,description=?,${kind.credit}=?,duration=?,bytes=?,
        published=?,source=?,error='' WHERE id=?`).run(String(result.title), String(result.description || ""), result.credit,
        result.duration, result.bytes, Date.now(), String(result.source), id);
      console.log(`Published ${kind.label} ${id}`);
      this.onPublished();
    } catch (error) {
      const detail = String(error instanceof Error ? error.message : error).slice(0, 500);
      db.prepare(`UPDATE ${kind.table} SET state=CASE WHEN attempts>=? THEN 'error' ELSE 'pending' END,error=?,next_attempt=? WHERE id=?`)
        .run(MAX_ATTEMPTS, detail, Date.now() + RETRY_MS, id);
      console.error(`${kind.label} ${id}: ${detail}`);
      await rm(media + ".part", { force: true });
      await rm(transcript + ".part", { force: true });
    }
  }
}
