import { createHash, randomUUID } from "node:crypto";
import type { DatabaseSync } from "node:sqlite";
import { transaction } from "./db.ts";

export const LEASE_MS = 12 * 3600_000;
export const MAX_VTT_BYTES = 1024 * 1024;
export const MAX_ATTEMPTS = 3;
export const RETRY_MS = 300_000;
const ERROR_TTL_MS = 3600_000;
const READY_TTL_MS = 90 * 86400_000;

export interface Job { key: string; url: string; id: string; lease: string; attempts: number }
export type TranscriptStatus = { state: "pending" } | { state: "ready"; vtt: string } | { state: "error"; error: string };
interface Row extends Job { state: string; available: number; expires: number; vtt: string; error: string }

export function validAudioUrl(value: unknown): value is string {
  if (typeof value !== "string" || value.length > 4096) return false;
  try {
    const url = new URL(value);
    return ["http:", "https:"].includes(url.protocol) && !!url.hostname && !url.username && !url.password;
  } catch { return false; }
}

export function validVtt(value: unknown): value is string {
  return typeof value === "string" && /^WEBVTT(?:\r?\n|$)/.test(value) && value.includes("-->") &&
    Buffer.byteLength(value) <= MAX_VTT_BYTES;
}

export function keyFor(url: string): string {
  return createHash("sha256").update(url).digest("hex");
}

/** Whisper jobs, runner leases, and cached WebVTT, keyed by audio URL. */
export class TranscriptJobs {
  constructor(private db: DatabaseSync) {
    db.exec(`CREATE TABLE IF NOT EXISTS transcript_jobs (
      key TEXT PRIMARY KEY, url TEXT NOT NULL, id TEXT NOT NULL,
      state TEXT NOT NULL DEFAULT 'pending', attempts INTEGER NOT NULL DEFAULT 0,
      lease TEXT NOT NULL DEFAULT '', available INTEGER NOT NULL,
      expires INTEGER NOT NULL DEFAULT 0, vtt TEXT NOT NULL DEFAULT '', error TEXT NOT NULL DEFAULT '');
      CREATE INDEX IF NOT EXISTS transcript_jobs_pending ON transcript_jobs(state, available);`);
  }

  /** Return the transcript for an audio URL, creating its job on first request. */
  request(url: string, id: string): TranscriptStatus {
    if (!validAudioUrl(url)) throw new Error("Invalid audio URL");
    return transaction(this.db, () => {
      const now = this.expire(), key = keyFor(url);
      this.db.prepare("INSERT OR IGNORE INTO transcript_jobs(key,url,id,available) VALUES (?,?,?,?)").run(key, url, id, now);
      const row = this.get(key)!;
      if (row.state === "ready") return { state: "ready", vtt: row.vtt };
      if (row.state === "error") return { state: "error", error: row.error };
      return { state: "pending" };
    });
  }

  claim(): Job | undefined {
    return transaction(this.db, () => {
      const now = this.expire();
      this.db.prepare(`UPDATE transcript_jobs SET state='error',error='Runner lease expired',expires=?
        WHERE state='pending' AND available<=? AND attempts>=?`).run(now + ERROR_TTL_MS, now, MAX_ATTEMPTS);
      const row = this.db.prepare(`SELECT * FROM transcript_jobs WHERE state='pending' AND available<=?
        ORDER BY available,key LIMIT 1`).get(now) as unknown as Row | undefined;
      if (!row) return undefined;
      const lease = randomUUID();
      this.db.prepare("UPDATE transcript_jobs SET lease=?,attempts=attempts+1,available=? WHERE key=?")
        .run(lease, now + LEASE_MS, row.key);
      return { key: row.key, url: row.url, id: row.id, lease, attempts: row.attempts + 1 };
    });
  }

  /** Store a runner's result. Returns the HTTP status and message for the runner. */
  finish(key: string, payload: { lease?: unknown; vtt?: unknown; error?: unknown }): [status: number, message: string] {
    return transaction(this.db, () => {
      const now = this.expire(), row = this.get(key);
      if (!row || !row.lease || payload.lease !== row.lease) return [409, "Stale lease"];
      if (row.state !== "pending") return [200, "Already stored"];
      if (row.available <= now) return [409, "Expired lease"];
      const { vtt, error } = payload;
      if (validVtt(vtt)) {
        this.db.prepare("UPDATE transcript_jobs SET state='ready',vtt=?,expires=? WHERE key=?").run(vtt, now + READY_TTL_MS, key);
        return [200, "Stored"];
      }
      if (typeof error === "string" && error.length > 0 && error.length <= 300) {
        if (row.attempts < MAX_ATTEMPTS) {
          this.db.prepare("UPDATE transcript_jobs SET lease='',available=? WHERE key=?").run(now + RETRY_MS, key);
        } else {
          this.db.prepare("UPDATE transcript_jobs SET state='error',error=?,expires=? WHERE key=?").run(error, now + ERROR_TTL_MS, key);
        }
        return [200, "Stored"];
      }
      return [400, "Invalid result"];
    });
  }

  private get(key: string): Row | undefined {
    return this.db.prepare("SELECT * FROM transcript_jobs WHERE key=?").get(key) as unknown as Row | undefined;
  }
  private expire(): number {
    const now = Date.now();
    this.db.prepare("DELETE FROM transcript_jobs WHERE expires>0 AND expires<=?").run(now);
    return now;
  }
}
