import { openAsBlob } from "node:fs";
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { pathToFileURL } from "node:url";
import { type Job, validAudioUrl } from "./jobs.ts";
import { type Processed, processYoutube } from "./media.ts";
import { processPodcastPage } from "./podcast-process.ts";
import type { SubmissionJob } from "./saved.ts";
import { transcribe } from "./transcribe.ts";

export function decodeJob(value: unknown): Job | SubmissionJob {
  const job = value as any;
  const valid = job && typeof job.lease === "string" && job.lease && (job.kind
    ? ["youtube", "podcast"].includes(job.kind) && typeof job.id === "string" && typeof job.source === "string"
    : validAudioUrl(job.url) && /^[a-f0-9]{64}$/.test(job.key));
  if (!valid) throw new Error("Invalid job");
  return job;
}

const tools = {
  transcribe,
  submission: ({ kind, id, source }: SubmissionJob, directory: string): Promise<Processed> =>
    kind === "youtube" ? processYoutube(id, directory) : processPodcastPage(id, source, directory)
};

/** Claim and finish one job. Returns false when there is none. */
export async function runOnce(base: string, token: string, { transcribe, submission } = tools, request = fetch): Promise<boolean> {
  const headers = { Authorization: `Bearer ${token}` };
  const response = await request(`${base}/jobs/claim`, { method: "POST", headers, signal: AbortSignal.timeout(30_000) });
  if (response.status === 204) return false;
  if (!response.ok) throw new Error(`Job claim returned ${response.status}`);
  const job = decodeJob(await response.json());
  const path = `${base}/result/${"kind" in job ? `${job.kind}/${job.id}` : job.key}`;

  // Retry delivery of the same output; never repeat the work because an upload failed.
  async function deliver(url: string, init: RequestInit, timeoutMs: number): Promise<void> {
    for (let attempt = 0; ; attempt++) {
      try {
        const result = await request(url, { ...init, signal: AbortSignal.timeout(timeoutMs) });
        // 409: the lease is over, so the result is stored already or no longer wanted.
        if (!result.ok && result.status !== 409) throw new Error(`Result upload returned ${result.status}`);
        return;
      } catch (error) {
        if (attempt === 2) throw error;
        await new Promise(resolve => setTimeout(resolve, 1000 * (attempt + 1)));
      }
    }
  }

  const directory = await mkdtemp(join(tmpdir(), "kpod-runner-"));
  try {
    let payload: object;
    try {
      if ("kind" in job) {
        payload = await submission(job, directory);
        await deliver(`${path}/audio?lease=${encodeURIComponent(job.lease)}`,
          { method: "PUT", headers, body: await openAsBlob(join(directory, "audio.mp3")) }, 3600_000);
      } else payload = { vtt: await transcribe(job.url) };
    } catch (error) {
      console.error(`Job failed: ${path}`, error);
      payload = { error: (error instanceof Error ? error.message : "").slice(0, 300) || "Transcription failed" };
    }
    await deliver(path, { method: "POST", headers: { ...headers, "Content-Type": "application/json" },
      body: JSON.stringify({ lease: job.lease, ...payload }) }, 60_000);
    return true;
  } finally { await rm(directory, { recursive: true, force: true }); }
}

async function main(): Promise<void> {
  const base = (process.env.KTR_WORKER_URL || "").replace(/\/$/, "");
  const token = process.env.KTR_RUNNER_TOKEN || "";
  const url = new URL(base);
  if (!token || (url.protocol !== "https:" && !(url.protocol === "http:" && ["127.0.0.1", "localhost", "[::1]"].includes(url.hostname)))) {
    throw new Error("Set KTR_WORKER_URL (HTTPS, or local HTTP) and KTR_RUNNER_TOKEN");
  }
  for (;;) {
    try { if (await runOnce(base, token)) continue; }
    catch (error) { console.error("Runner request failed:", error); }
    await new Promise(resolve => setTimeout(resolve, 5000));
  }
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  main().catch(error => { console.error(error); process.exitCode = 1; });
}
