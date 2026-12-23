import { spawn } from "node:child_process";

const MAX_OUTPUT = 5_000_000;

function spawnTool(bin: string, args: string[], timeoutMs: number, capture: boolean): Promise<string> {
  return new Promise((resolve, reject) => {
    const child = spawn(bin, args, { stdio: ["ignore", capture ? "pipe" : "ignore", "pipe"] });
    let output = "", error = "";
    child.stdout?.setEncoding("utf8").on("data", (chunk: string) => {
      output += chunk;
      if (output.length > MAX_OUTPUT) child.kill("SIGKILL");
    });
    child.stderr!.setEncoding("utf8").on("data", (chunk: string) => { error = (error + chunk).slice(-1000); });
    const timer = setTimeout(() => child.kill("SIGKILL"), timeoutMs);
    child.on("error", cause => { clearTimeout(timer); reject(cause); });
    child.on("close", code => {
      clearTimeout(timer);
      if (code === 0) resolve(output);
      else reject(new Error(`${bin} exited ${code}: ${error.trim()}`));
    });
  });
}

/** Run a command and return its stdout. */
export const run = (bin: string, args: string[], timeoutMs: number) => spawnTool(bin, args, timeoutMs, true);
/** Run a command whose stdout is unused and may be large. */
export const runQuiet = (bin: string, args: string[], timeoutMs: number) => spawnTool(bin, args, timeoutMs, false);
