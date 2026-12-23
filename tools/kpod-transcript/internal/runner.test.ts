import assert from "node:assert/strict";
import test from "node:test";
import { decodeJob, runOnce } from "./runner.ts";

const job = { url: "https://example.com/a.mp3", id: "ep", key: "a".repeat(64), lease: "lease", attempts: 1 };
const submission = { kind: "youtube", id: "jNQXAC9IVRw", source: "https://www.youtube.com/watch?v=jNQXAC9IVRw", lease: "1" };
const tools = (transcribe: (url: string) => Promise<string>) =>
  ({ transcribe, submission: async (): Promise<never> => { throw new Error("must not run"); } });

test("runner validates claimed jobs", () => {
  assert.deepEqual(decodeJob(submission), submission);
  assert.throws(() => decodeJob({ ...submission, kind: "other" }));
  assert.deepEqual(decodeJob(job), job);
  assert.throws(() => decodeJob({ ...job, url: "file:///etc/passwd" }));
  assert.throws(() => decodeJob({ ...job, lease: "" }));
});
test("runner uploads the claimed lease and generated output", async () => {
  const calls: string[] = [];
  const request = async (url: any, init: any) => {
    calls.push(url);
    assert.equal(init.headers.Authorization, "Bearer secret");
    if (url.endsWith("/jobs/claim")) return Response.json(job);
    assert.deepEqual(JSON.parse(init.body), { lease: "lease", vtt: "WEBVTT\n" });
    return new Response("Stored");
  };
  assert.equal(await runOnce("http://localhost", "secret", tools(async url => {
    assert.equal(url, job.url);
    return "WEBVTT\n";
  }), request), true);
  assert.equal(calls.length, 2);
});
test("idle runner does not transcribe", async () => {
  assert.equal(await runOnce("http://localhost", "secret", tools(async () => {
    throw new Error("must not run");
  }), async () => new Response(null, { status: 204 })), false);
});

test("an upload retry reuses the transcript without running Whisper again", async () => {
  let transcriptions = 0;
  const uploads: unknown[] = [];
  const request = async (url: any, init: any) => {
    if (url.endsWith("/jobs/claim")) return Response.json(job);
    uploads.push(JSON.parse(init.body));
    if (uploads.length === 1) throw new Error("connection lost after upload");
    return new Response("Already stored");
  };
  assert.equal(await runOnce("http://localhost", "secret", tools(async () => {
    transcriptions++; return "WEBVTT\n";
  }), request), true);
  assert.equal(transcriptions, 1);
  assert.deepEqual(uploads, [{ lease: "lease", vtt: "WEBVTT\n" }, { lease: "lease", vtt: "WEBVTT\n" }]);
});
