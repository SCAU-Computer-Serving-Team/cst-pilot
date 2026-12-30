import { createReadStream, existsSync, readFileSync, statSync, writeFileSync } from "node:fs";
import http from "node:http";
import { extname, isAbsolute, relative, resolve, sep } from "node:path";
import { fileURLToPath } from "node:url";
import { reactRouter } from "@react-router/dev/vite";
import tailwindcss from "@tailwindcss/vite";
import { defineConfig, type Plugin } from "vite";

const repoRoot = resolve(fileURLToPath(new URL("../../..", import.meta.url)));
const frontendRoot = resolve(fileURLToPath(new URL(".", import.meta.url)));
const sharedAssetsDir = resolve(repoRoot, "design/asset");
const sharedFontsDir = resolve(repoRoot, "assets/fonts");
const defaultPenDevStateFile = resolve(repoRoot, ".state/pen-dev-bridge.json");

type PenDevBridgeState = {
  mode: "standalone" | "desktop-handoff";
  backendPort: number;
  ticket?: string | null;
  ticketRedeemed?: boolean;
  updatedAt?: number;
};

function readPenDevState(stateFile: string): PenDevBridgeState | null {
  if (!existsSync(stateFile)) return null;
  try {
    const parsed = JSON.parse(readFileSync(stateFile, "utf8")) as Partial<PenDevBridgeState>;
    const port = Number(parsed.backendPort);
    if (!Number.isInteger(port) || port < 1 || port > 65535) return null;
    return {
      mode: parsed.mode === "desktop-handoff" ? "desktop-handoff" : "standalone",
      backendPort: port,
      ticket: typeof parsed.ticket === "string" && parsed.ticket.length > 0 ? parsed.ticket : null,
      ticketRedeemed: Boolean(parsed.ticketRedeemed),
      updatedAt: typeof parsed.updatedAt === "number" ? parsed.updatedAt : 0,
    };
  } catch {
    return null;
  }
}

function writePenDevState(stateFile: string, state: PenDevBridgeState): void {
  try {
    writeFileSync(stateFile, JSON.stringify(state, null, 2), "utf8");
  } catch {
    // Best-effort persistence for redeemed ticket flag.
  }
}

function probeBackendHealth(port: number): Promise<boolean> {
  return new Promise((resolveProbe) => {
    const req = http.request(
      {
        hostname: "127.0.0.1",
        port,
        path: "/api/health",
        method: "GET",
        headers: { Host: `127.0.0.1:${port}` },
        timeout: 800,
      },
      (res) => {
        res.resume();
        resolveProbe((res.statusCode ?? 500) < 500);
      },
    );
    req.on("timeout", () => {
      req.destroy();
      resolveProbe(false);
    });
    req.on("error", () => resolveProbe(false));
    req.end();
  });
}

function penDevBridgePlugin(): Plugin | null {
  if (process.env.CST_PEN_DEV_BRIDGE !== "1") return null;
  const stateFile = process.env.CST_PEN_DEV_STATE_FILE
    ? resolve(process.env.CST_PEN_DEV_STATE_FILE)
    : defaultPenDevStateFile;
  const redeemedTickets = new Set<string>();
  let cachedSessionCookie: { updatedAt: number; pair: string } | null = null;

  return {
    name: "cst-pen-dev-bridge",
    configureServer(server) {
      server.middlewares.use(async (req, res, next) => {
        const rawUrl = req.url ?? "/";
        const parsed = new URL(rawUrl, "http://127.0.0.1");
        const pathname = parsed.pathname;

        if (pathname === "/__pen_dev_status") {
          const state = readPenDevState(stateFile);
          const backendAlive = state ? await probeBackendHealth(state.backendPort) : false;
          const pendingTicket =
            state?.mode === "desktop-handoff" &&
            Boolean(state.ticket) &&
            !state.ticketRedeemed &&
            !redeemedTickets.has(state.ticket ?? "");
          res.statusCode = 200;
          res.setHeader("Content-Type", "application/json; charset=utf-8");
          res.setHeader("Cache-Control", "no-store");
          res.setHeader("Access-Control-Allow-Origin", "*");
          res.end(
            JSON.stringify({
              bridge: "cst-pilot-pen-dev",
              ready: backendAlive,
              mode: state?.mode ?? null,
              backendPort: state?.backendPort ?? null,
              hasPendingTicket: pendingTicket,
              ticketRedeemed: Boolean(state?.ticketRedeemed || (state?.ticket && redeemedTickets.has(state.ticket))),
              updatedAt: state?.updatedAt ?? 0,
            }),
          );
          return;
        }

        if (pathname === "/__pen_dev_enter") {
          const state = readPenDevState(stateFile);
          const role = parsed.searchParams.get("role");
          const suffix = role === "primary" || role === "secondary" ? `?penRole=${role}` : "";
          if (
            state?.mode === "desktop-handoff" &&
            state.ticket &&
            !state.ticketRedeemed &&
            !redeemedTickets.has(state.ticket)
          ) {
            const ticket = state.ticket;
            redeemedTickets.add(ticket);
            writePenDevState(stateFile, { ...state, ticketRedeemed: true });
            res.statusCode = 303;
            res.setHeader("Cache-Control", "no-store");
            res.setHeader("Location", `/?ticket=${encodeURIComponent(ticket)}`);
            res.end();
            return;
          }
          res.statusCode = 303;
          res.setHeader("Cache-Control", "no-store");
          res.setHeader("Location", `/${suffix}`);
          res.end();
          return;
        }

        const isTicketRedeem = pathname === "/" && parsed.searchParams.has("ticket");
        const isApiProxy = pathname === "/api" || pathname.startsWith("/api/");
        if (!isApiProxy && !isTicketRedeem) {
          next();
          return;
        }

        const state = readPenDevState(stateFile);
        if (!state) {
          res.statusCode = 503;
          res.setHeader("Content-Type", "application/json; charset=utf-8");
          res.end(
            JSON.stringify({
              error: { code: "backend_unavailable", message: "未检测到正在运行的 CST Pilot 后端服务。" },
            }),
          );
          return;
        }

        const backendHost = `127.0.0.1:${state.backendPort}`;
        const forwardHeaders: http.OutgoingHttpHeaders = { ...req.headers };
        forwardHeaders.host = backendHost;
        const incomingOrigin = typeof req.headers.origin === "string" ? req.headers.origin : "";
        const incomingHost = typeof req.headers.host === "string" ? req.headers.host : "";
        if (
          incomingOrigin &&
          incomingHost &&
          (incomingOrigin === `http://${incomingHost}` ||
            incomingOrigin === `http://127.0.0.1:${incomingHost.split(":")[1] ?? ""}` ||
            incomingOrigin === `http://localhost:${incomingHost.split(":")[1] ?? ""}`)
        ) {
          forwardHeaders.origin = `http://${backendHost}`;
        }
        // 在 file:// -> http://127.0.0.1 的全屏 iframe 宿主场景下，SameSite=Strict Cookie 可能不随跨站子帧发送；
        // 仅在开发桥接进程内存中为当前 desktop-handoff 会话代附已签发 Cookie，后端 close_web 递增 epoch 后立即失效。
        if (
          isApiProxy &&
          state.mode === "desktop-handoff" &&
          cachedSessionCookie &&
          cachedSessionCookie.updatedAt === (state.updatedAt ?? 0)
        ) {
          const rawCookie = typeof req.headers.cookie === "string" ? req.headers.cookie : "";
          if (!rawCookie.includes("cst-web-session=")) {
            forwardHeaders.cookie = rawCookie ? `${rawCookie}; ${cachedSessionCookie.pair}` : cachedSessionCookie.pair;
          }
        }

        const proxyReq = http.request(
          {
            hostname: "127.0.0.1",
            port: state.backendPort,
            path: rawUrl,
            method: req.method ?? "GET",
            headers: forwardHeaders,
          },
          (proxyRes) => {
            if (isTicketRedeem && state.mode === "desktop-handoff") {
              const setCookies = proxyRes.headers["set-cookie"];
              const list = Array.isArray(setCookies) ? setCookies : setCookies ? [setCookies] : [];
              for (const item of list) {
                const pair = item.split(";")[0]?.trim() ?? "";
                if (pair.startsWith("cst-web-session=")) {
                  cachedSessionCookie = { updatedAt: state.updatedAt ?? 0, pair };
                }
              }
            }
            res.statusCode = proxyRes.statusCode ?? 502;
            for (const [k, v] of Object.entries(proxyRes.headers)) {
              if (v !== undefined) {
                res.setHeader(k, v);
              }
            }
            const contentType = String(proxyRes.headers["content-type"] ?? "");
            if (contentType.includes("text/event-stream")) {
              res.flushHeaders();
            }
            proxyRes.pipe(res);
          },
        );

        proxyReq.on("error", () => {
          if (res.headersSent) {
            res.end();
            return;
          }
          res.statusCode = 502;
          res.setHeader("Content-Type", "application/json; charset=utf-8");
          res.end(
            JSON.stringify({
              error: { code: "backend_unreachable", message: "无法连接本地 CST Pilot 后端服务。" },
            }),
          );
        });

        res.on("close", () => {
          if (!res.writableEnded) {
            proxyReq.destroy();
          }
        });

        if (req.method === "GET" || req.method === "HEAD") {
          proxyReq.end();
        } else {
          req.pipe(proxyReq);
        }
      });
    },
  };
}

function sharedFontsDevPlugin(): Plugin {
  return {
    name: "cst-shared-fonts-dev",
    configureServer(server) {
      server.middlewares.use("/fonts", (req, res, next) => {
        if (req.method !== "GET" && req.method !== "HEAD") {
          next();
          return;
        }
        const rawPath = decodeURIComponent((req.url ?? "/").split("?")[0]);
        const target = resolve(sharedFontsDir, `.${rawPath}`);
        const rel = relative(sharedFontsDir, target);
        if (!rel || rel === ".." || rel.startsWith(`..${sep}`) || isAbsolute(rel) || !existsSync(target)) {
          next();
          return;
        }
        const info = statSync(target);
        if (!info.isFile()) {
          next();
          return;
        }
        const ext = extname(target).toLowerCase();
        res.setHeader(
          "Content-Type",
          ext === ".otf" ? "font/otf" : ext === ".txt" ? "text/plain; charset=utf-8" : "application/octet-stream",
        );
        res.setHeader("Content-Length", info.size);
        if (req.method === "HEAD") {
          res.end();
          return;
        }
        createReadStream(target).pipe(res);
      });
    },
  };
}

const extraPlugins: Plugin[] = [];
const penBridge = penDevBridgePlugin();
if (penBridge) extraPlugins.push(penBridge);

export default defineConfig({
  plugins: [...extraPlugins, sharedFontsDevPlugin(), tailwindcss(), reactRouter()],
  server: {
    fs: {
      allow: [frontendRoot, sharedAssetsDir, sharedFontsDir],
      deny: [
        ".env",
        ".env.*",
        "*.{crt,pem}",
        "**/.git/**",
        resolve(repoRoot, "data"),
        resolve(repoRoot, ".state"),
      ],
    },
  },
});
