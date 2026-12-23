import assert from "node:assert/strict";
import test, { type TestContext } from "node:test";
import { type Job, keyFor, LEASE_MS } from "./jobs.ts";
import { FEED_KEY, testPublisher } from "./test-publisher.ts";

async function fixture(t: TestContext) {
  const { db, origin } = await testPublisher(t);
  const get = (path: string, init?: RequestInit) => fetch(origin + path, init);
  const post = (path: string, body?: unknown) => get(path, {
    method: "POST", headers: { Authorization: "Bearer runner" }, body: body === undefined ? undefined : JSON.stringify(body)
  });
  const poll = () => get("/transcript?key=client&url=https://example.com/a.mp3&id=ep1");
  const claim = async () => await (await post("/jobs/claim")).json() as Job;
  return { db, get, post, poll, claim };
}
const vtt = "WEBVTT\n\n00:00:00.000 --> 00:00:01.000\nHello.\n";

test("concurrent polls create one durable job; claiming and completing it yields WebVTT", async t => {
  const app = await fixture(t);
  const responses = await Promise.all(Array.from({ length: 8 }, () => app.poll()));
  assert.ok(responses.every(r => r.status === 503 && r.headers.get("Retry-After") === "30"));
  const job = await app.claim();
  assert.equal(job.key, keyFor("https://example.com/a.mp3"));
  assert.equal(job.id, "ep1");
  assert.equal((await app.post("/jobs/claim")).status, 204);
  assert.equal((await app.post(`/result/${job.key}`, { lease: job.lease, vtt })).status, 200);
  assert.equal((await app.post(`/result/${job.key}`, { lease: job.lease, vtt })).status, 200);
  const ready = await app.poll();
  assert.equal(ready.status, 200);
  assert.equal(ready.headers.get("Content-Type"), "text/vtt; charset=utf-8");
  assert.equal(await ready.text(), vtt);
});

test("a large transcript keeps multibyte text intact", async t => {
  const app = await fixture(t);
  await app.poll();
  const job = await app.claim();
  const large = vtt + "a" + "日本語 — é ".repeat(40_000);
  assert.ok(Buffer.byteLength(large) > 500_000);
  assert.equal((await app.post(`/result/${job.key}`, { lease: job.lease, vtt: large })).status, 200);
  assert.equal(await (await app.poll()).text(), large);
});

test("expired leases are reclaimed and stale runners cannot overwrite results", async t => {
  const app = await fixture(t);
  await app.poll();
  const first = await app.claim();
  app.db.exec("UPDATE transcript_jobs SET available = 0");
  const second = await app.claim();
  assert.equal(second.attempts, 2);
  assert.notEqual(first.lease, second.lease);
  assert.equal((await app.post(`/result/${first.key}`, { lease: first.lease, vtt })).status, 409);
  assert.equal((await app.post(`/result/${second.key}`, { lease: second.lease, vtt })).status, 200);
});

test("failed jobs retry three times, report 502, then expire for another attempt", async t => {
  const app = await fixture(t);
  await app.poll();
  for (let attempt = 1; attempt <= 3; attempt++) {
    const job = await app.claim();
    assert.equal(job.attempts, attempt);
    assert.equal((await app.post(`/result/${job.key}`, { lease: job.lease, error: "Whisper failed" })).status, 200);
    assert.equal((await app.post("/jobs/claim")).status, 204);
    app.db.exec("UPDATE transcript_jobs SET available = 0");
  }
  assert.equal((await app.poll()).status, 502);
  app.db.exec("UPDATE transcript_jobs SET expires = 1");
  assert.equal((await app.poll()).status, 503);
  assert.equal((await app.claim()).attempts, 1);
});

test("crashed runners stop retrying after three leases", async t => {
  const app = await fixture(t);
  await app.poll();
  for (let i = 0; i < 3; i++) {
    assert.equal((await app.post("/jobs/claim")).status, 200);
    app.db.exec("UPDATE transcript_jobs SET available = 0");
  }
  assert.equal((await app.post("/jobs/claim")).status, 204);
  assert.equal((await app.poll()).status, 502);
  assert.ok(LEASE_MS > (8 * 3600 + 30 * 60) * 1000);
});

test("authentication, malformed input, and result validation", async t => {
  const app = await fixture(t);
  assert.equal((await app.get("/transcript?url=https://example.com/a.mp3")).status, 401);
  assert.equal((await app.get("/transcript?key=client&url=file:///etc/passwd")).status, 400);
  assert.equal((await app.get("/jobs/claim", { method: "POST" })).status, 401);
  assert.equal((await app.get("/jobs/claim", { method: "POST", headers: { Authorization: "Bearer client" } })).status, 401);
  await app.poll();
  const job = await app.claim();
  assert.equal((await app.get(`/result/${job.key}`, { method: "POST" })).status, 401);
  assert.equal((await app.post(`/result/${job.key}`, null)).status, 400);
  assert.equal((await app.post(`/result/${job.key}`, { lease: job.lease, vtt: "WEBVTT" })).status, 400);
  assert.equal((await app.post(`/result/${job.key}`, { lease: job.lease, vtt: "x".repeat(1200000) })).status, 400);
  assert.equal((await app.poll()).status, 503);
  // An unset device token must not match an empty bearer token.
  assert.equal((await app.get(`/${FEED_KEY}/queue/refresh`, { method: "POST", headers: { Authorization: "Bearer " } })).status, 401);
});
