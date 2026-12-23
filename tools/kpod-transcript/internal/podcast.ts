import { createServer, type IncomingMessage, type Server, type ServerResponse } from "node:http";
import { createReadStream, mkdirSync } from "node:fs";
import { stat } from "node:fs/promises";
import { DatabaseSync } from "node:sqlite";
import { join } from "node:path";
import { timingSafeEqual } from "node:crypto";
import { pathToFileURL } from "node:url";
import { MAX_AUDIO_BYTES } from "./media.ts";
import { MAX_VTT_BYTES, TranscriptJobs, validAudioUrl } from "./jobs.ts";
import { QueueManager } from "./queue.ts";
import { podcast, SavedMedia, youtube } from "./saved.ts";

export interface Config {
  root: string; base: string; feedKey: string;
  adminToken: string; deviceToken: string; clientToken: string; runnerToken: string;
}
export interface Publisher { server: Server; db: DatabaseSync; queue: QueueManager; origin: string }

class HttpError extends Error {
  constructor(readonly status: number, message: string) { super(message); }
}
function same(presented: string, expected: string): boolean {
  const a = Buffer.from(presented), b = Buffer.from(expected);
  return !!expected && a.length === b.length && timingSafeEqual(a, b);
}
function requireBearer(req: IncomingMessage, ...tokens: string[]): void {
  const presented = req.headers.authorization || "";
  if (!tokens.some(token => token && same(presented, `Bearer ${token}`))) throw new HttpError(401, "Unauthorized");
}
function reply(res: ServerResponse, status: number, body: string, type = "text/plain; charset=utf-8"): void {
  res.writeHead(status, { "Content-Type": type, "Cache-Control": "no-store", "Content-Length": Buffer.byteLength(body),
    ...(status === 503 ? { "Retry-After": "30" } : {}) });
  res.end(body);
}
function json(res: ServerResponse, status: number, value: unknown): void {
  reply(res, status, JSON.stringify(value) + "\n", "application/json");
}
const rss = (res: ServerResponse, body: string) => reply(res, 200, body, "application/rss+xml; charset=utf-8");

async function body(req: IncomingMessage, limit = 4096): Promise<any> {
  const chunks: Buffer[] = [];
  let size = 0;
  // Discard the rest of an oversized body; stopping early would reset the connection before the reply.
  for await (const chunk of req) if ((size += chunk.length) <= limit) chunks.push(chunk);
  let value: unknown;
  try { value = size <= limit ? JSON.parse(Buffer.concat(chunks).toString("utf8")) : null; } catch { /* rejected below */ }
  if (!value || typeof value !== "object") throw new HttpError(400, "Invalid or oversized request");
  return value;
}

async function serveMedia(req: IncomingMessage, res: ServerResponse, file: string, type: string): Promise<void> {
  const size = (await stat(file)).size;
  let start = 0, end = size - 1, status = 200;
  const match = /^bytes=(\d+)-(\d*)$/.exec(req.headers.range || "");
  if (match) {
    start = Number(match[1]); end = match[2] ? Math.min(Number(match[2]), end) : end;
    if (start > end || start >= size) {
      res.writeHead(416, { "Content-Range": `bytes */${size}` }); res.end(); return;
    }
    status = 206;
  }
  res.writeHead(status, {
    "Content-Type": type, "Content-Length": end - start + 1, "Accept-Ranges": "bytes",
    ...(status === 206 ? { "Content-Range": `bytes ${start}-${end}/${size}` } : {})
  });
  if (req.method === "HEAD") { res.end(); return; }
  createReadStream(file, { start, end }).pipe(res);
}

export function createPublisher(config: Config): Publisher {
  const { root, feedKey, adminToken, deviceToken, clientToken, runnerToken } = config;
  const origin = `${config.base}/${feedKey}`;
  mkdirSync(root, { recursive: true });
  const db = new DatabaseSync(join(root, "podcast.sqlite"));
  db.exec("PRAGMA journal_mode=WAL");
  const jobs = new TranscriptJobs(db);
  const queue = new QueueManager(db, root, origin, (url, id) => jobs.request(url, id));
  const saved = [
    new SavedMedia(youtube, db, root),
    new SavedMedia(podcast, db, root, () => { void queue.refresh(); })
  ];

  async function route(req: IncomingMessage, res: ServerResponse): Promise<void> {
    const url = new URL(req.url || "/", "http://localhost");
    const path = url.pathname, call = `${req.method} ${path}`;
    if (call === "GET /health") return reply(res, 200, "ok\n");
    if (call === "GET /transcript") return transcript(res, url.searchParams);
    if (call === "POST /jobs/claim" || path.startsWith("/result/")) {
      requireBearer(req, runnerToken);
      return runnerRoute(req, res, url);
    }
    if (path.startsWith(`/${feedKey}/queue`)) return queueRoute(req, res, path.slice(feedKey.length + 1), url.searchParams);

    for (const media of saved) {
      const { kind } = media;
      if (call === `POST ${kind.path}/submit`) {
        requireBearer(req, adminToken);
        const row = media.submit((await body(req)).url);
        if (!row) throw new HttpError(400, kind.invalid);
        return json(res, 202, row);
      }
      const job = new RegExp(`^GET ${kind.path}/jobs/(${kind.id})$`).exec(call);
      if (job) {
        requireBearer(req, adminToken);
        const row = media.status(job[1]);
        return json(res, row ? 200 : 404, row || { error: "Not found" });
      }
      if (call === `GET /${feedKey}${kind.path}/feed.xml`) return rss(res, media.feed(origin));
      const file = new RegExp(`^(?:GET|HEAD) /${feedKey}${kind.path}/(?:media/(${kind.id})\\.mp3|transcripts/(${kind.id})\\.vtt)$`).exec(call);
      const found = file && (file[1] ? media.file(file[1], "media") : media.file(file[2], "transcripts"));
      if (found) return serveMedia(req, res, found, file[1] ? "audio/mpeg" : "text/vtt; charset=utf-8");
    }
    throw new HttpError(404, "Not found");
  }

  function transcript(res: ServerResponse, query: URLSearchParams): void {
    if (!same(query.get("key") || "", clientToken)) throw new HttpError(401, "Unauthorized");
    const audio = query.get("url"), id = query.get("id") || "";
    if (!validAudioUrl(audio) || id.length > 256) throw new HttpError(400, "Invalid transcript request");
    const result = jobs.request(audio, id);
    if (result.state === "ready") return reply(res, 200, result.vtt, "text/vtt; charset=utf-8");
    if (result.state === "error") return reply(res, 502, `Transcript failed: ${result.error}\n`);
    reply(res, 503, "Transcript is being prepared.\n");
  }

  /** Claiming jobs and storing their results. Transcripts go before submitted pages. */
  async function runnerRoute(req: IncomingMessage, res: ServerResponse, url: URL): Promise<void> {
    if (url.pathname === "/jobs/claim") {
      const job = jobs.claim() || saved[0].claim() || saved[1].claim();
      if (job) return json(res, 200, job);
      res.writeHead(204).end();
      return;
    }
    const call = `${req.method} ${url.pathname}`;
    const result = /^POST \/result\/([a-f0-9]{64})$/.exec(call);
    if (result) {
      const [status, message] = jobs.finish(result[1], await body(req, MAX_VTT_BYTES + 65536));
      return reply(res, status, message + "\n");
    }
    for (const media of saved) {
      const match = new RegExp(`^(?:POST|PUT) /result/${media.kind.name}/(${media.kind.id})(/audio)?$`).exec(call);
      if (!match || (req.method === "PUT") !== !!match[2]) continue;
      if (match[2]) {
        const size = Number(req.headers["content-length"]);
        if (!(size > 0 && size < MAX_AUDIO_BYTES)) throw new HttpError(400, "Audio outside allowed size");
        if (!media.leased(match[1], url.searchParams.get("lease"))) throw new HttpError(409, "Stale lease");
        await media.receiveAudio(match[1], req);
      } else {
        const input = await body(req, MAX_VTT_BYTES + 65536);
        if (!media.leased(match[1], input.lease)) throw new HttpError(409, "Stale lease");
        await media.finish(match[1], input);
      }
      return reply(res, 200, "Stored\n");
    }
    throw new HttpError(404, "Not found");
  }

  async function queueRoute(req: IncomingMessage, res: ServerResponse, path: string, params: URLSearchParams): Promise<void> {
    if (req.method === "GET") {
      if (path === "/queue.xml") return rss(res, queue.feed());
      if (path === "/queue/shows") return json(res, 200, queue.shows());
      if (path === "/queue/search") {
        const query = (params.get("q") || "").slice(0, 200), show = (params.get("show") || "").slice(0, 100);
        const offset = 0, limit = 100;
        const items = queue.search(query, show, offset, limit).items.map(ep => ({
          id: ep.id, feed: ep.show, title: ep.title, duration: ep.duration || null,
          pubDate: ep.published || null, inPlaylist: ep.queueOrder !== null && ep.prepState === "ready",
          downloaded: false, playable: ep.audioType === "audio/mpeg" || /\.mp3(?:\?|$)/i.test(ep.audioUrl),
          hasTranscript: false, queueState: ep.queueOrder === null ? "idle" : ep.prepState,
          queueError: ep.prepError
        }));
        return json(res, 200, { items, total: items.length, offset, limit, query, feed: show });
      }
      const id = /^\/queue\/transcripts\/([a-f0-9]{24})$/.exec(path);
      const doc = id && await queue.transcript(id[1]);
      if (!doc) throw new HttpError(404, "Not found");
      res.writeHead(200, { "Content-Type": doc.type, "Content-Length": doc.body.length, "Cache-Control": "private, max-age=3600" });
      res.end(doc.body);
      return;
    }
    if (req.method !== "POST" || !path.startsWith("/queue/")) throw new HttpError(404, "Not found");
    requireBearer(req, adminToken, deviceToken);
    const input = await body(req), id = String(input.id || "");
    const done = (found: boolean) => json(res, found ? 200 : 404, {});
    switch (path) {
      case "/queue/feeds":
        if (typeof input.url !== "string") throw new HttpError(400, "Feed URL required");
        return json(res, 201, await queue.addFeed(input.url));
      case "/queue/feeds/remove":
        if (typeof input.show !== "string" || !input.show) throw new HttpError(400, "Show ID or URL required");
        return done(queue.removeFeed(input.show));
      case "/queue/add": {
        const episode = queue.enqueue(id, typeof input.currentId === "string" ? input.currentId : "",
          typeof input.currentStarted === "boolean" ? input.currentStarted : undefined);
        return json(res, episode ? 202 : 404, episode || { error: "Episode not found" });
      }
      case "/queue/playback":
        if (!id || typeof input.started !== "boolean") throw new HttpError(400, "Episode ID and playback state required");
        return done(queue.markPlayback(id, input.started));
      case "/queue/remove":
        return done(queue.remove(id));
      case "/queue/move":
        return done(input.position == null ? queue.move(id, Number(input.dir || 0)) : queue.moveTo(id, Number(input.position)));
      case "/queue/refresh":
        await queue.refresh();
        return done(true);
    }
    throw new HttpError(404, "Not found");
  }

  const server = createServer(async (req, res) => {
    try {
      await route(req, res);
    } catch (error) {
      if (error instanceof HttpError) return reply(res, error.status, error.message + "\n");
      console.error(error);
      reply(res, 500, "Podcast unavailable\n");
    }
  });
  // Uploading a long episode can take longer than the default five minutes.
  server.requestTimeout = 3600_000;
  return { server, db, queue, origin };
}

export async function startPodcast(env = process.env): Promise<Publisher> {
  const config: Config = {
    root: env.PODCAST_DATA_DIR || "/var/lib/kpod-podcast",
    base: (env.PODCAST_BASE_URL || "").replace(/\/$/, ""),
    feedKey: env.PODCAST_FEED_KEY || "",
    adminToken: env.PODCAST_ADMIN_TOKEN || "",
    deviceToken: env.PODCAST_DEVICE_TOKEN || "",
    clientToken: env.PODCAST_CLIENT_TOKEN || "",
    runnerToken: env.PODCAST_RUNNER_TOKEN || ""
  };
  const port = Number(env.PODCAST_PORT || 8790);
  if (!/^https:\/\//.test(config.base) || !/^[a-f0-9]{48,}$/.test(config.feedKey) || !config.adminToken ||
      !config.clientToken || !config.runnerToken || !Number.isInteger(port)) {
    throw new Error("Set PODCAST_BASE_URL, PODCAST_FEED_KEY, PODCAST_ADMIN_TOKEN, PODCAST_CLIENT_TOKEN, PODCAST_RUNNER_TOKEN and PODCAST_PORT");
  }
  const publisher = createPublisher(config);
  const { server, queue, origin } = publisher;
  setInterval(() => { void queue.prepare(); }, 5000).unref();
  setInterval(() => { void queue.refresh(); }, 15 * 60_000).unref();
  await new Promise<void>(resolve => server.listen(port, "127.0.0.1", resolve));
  console.log(`Podcast service listening on 127.0.0.1:${port}`);
  void queue.prepare();
  void queue.refresh();
  void queue.addFeed(`${origin}/podcast/feed.xml`).catch(error => console.error("Podcast feed subscription:", error));
  return publisher;
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  startPodcast().catch(error => { console.error(error); process.exitCode = 1; });
}
