import { mkdtemp, rm } from "node:fs/promises";
import type { AddressInfo } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import type { TestContext } from "node:test";
import { createPublisher } from "./podcast.ts";

export const FEED_KEY = "f".repeat(48);

/** A publisher on a free port with its own data directory, removed after the test. */
export async function testPublisher(t: TestContext) {
  const root = await mkdtemp(join(tmpdir(), "kpod-publisher-"));
  const { server, db } = createPublisher({ root, base: "https://kpod.example", feedKey: FEED_KEY,
    adminToken: "admin", deviceToken: "", clientToken: "client", runnerToken: "runner" });
  await new Promise<void>(resolve => server.listen(0, "127.0.0.1", resolve));
  t.after(async () => {
    server.closeAllConnections();
    await new Promise(resolve => server.close(resolve));
    db.close();
    await rm(root, { recursive: true, force: true });
  });
  return { root, db, origin: `http://127.0.0.1:${(server.address() as AddressInfo).port}` };
}
