// Written by ktrlr and loaded by the pi terminals it starts. It tells ktrlr which conversation pi runs.
import { spawn } from "node:child_process";

export default function (pi) {
  pi.on("session_start", (_event, ctx) => {
    // pi --no-session keeps no conversation that a later start could continue.
    if (!ctx.sessionManager.getSessionFile()) return;
    const payload = JSON.stringify({ session_id: ctx.sessionManager.getSessionId() });
    // pi waits for this, so two quick /new report in order.
    return new Promise((resolve) => {
      const hook = spawn("{ktrl}", ["hook", "pi-session-start", "--socket", "{socket}"], { stdio: ["pipe", "ignore", "pipe"], timeout: 5000 });
      let problem = "";
      // ktrlr would go on with the conversation pi left, so a report that fails must show.
      const end = () => {
        if (problem.trim()) ctx.ui.notify(problem.trim(), "warning");
        resolve();
      };
      hook.stderr.on("data", (data) => (problem += data));
      hook.on("error", (error) => {
        problem = `ktrlr does not know this conversation: ${error.message}`;
        end();
      });
      hook.on("close", (_code, signal) => {
        if (signal) problem = "ktrlr does not know this conversation: it did not answer in time";
        end();
      });
      hook.stdin.on("error", () => {});
      hook.stdin.end(payload);
    });
  });
}
