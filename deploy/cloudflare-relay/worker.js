import { DurableObject } from "cloudflare:workers";

export class RelayRoom extends DurableObject {
  constructor(ctx, env) {
    super(ctx, env);
    this.ctx.setWebSocketAutoResponse(
      new WebSocketRequestResponsePair("ping", "pong"),
    );
  }

  async fetch(request) {
    const upgradeHeader = request.headers.get("Upgrade");
    if (!upgradeHeader || upgradeHeader.toLowerCase() !== "websocket") {
      return new Response("Expected Upgrade: websocket", { status: 426 });
    }

    const url = new URL(request.url);
    const parts = url.pathname.split("/").filter(Boolean);
    const role = parts[2];
    if (role !== "host" && role !== "client") {
      return new Response("Invalid role", { status: 400 });
    }

    for (const old of this.ctx.getWebSockets(role)) {
      try {
        old.close(1000, "replaced");
      } catch {}
    }

    const pair = new WebSocketPair();
    const [client, server] = Object.values(pair);

    this.ctx.acceptWebSocket(server, [role]);

    return new Response(null, {
      status: 101,
      webSocket: client,
    });
  }

  async webSocketMessage(ws, message) {
    for (const peer of this.ctx.getWebSockets()) {
      if (peer !== ws) {
        try {
          peer.send(message);
        } catch {}
      }
    }
  }

  async webSocketClose(ws, code, reason, _wasClean) {
    try {
      ws.close(code, reason);
    } catch {}
  }

  async webSocketError(ws, error) {
    console.error(JSON.stringify({ event: "ws_error", error: String(error) }));
    try {
      ws.close(1011, "error");
    } catch {}
  }
}

const ROOM_RE = /^[a-zA-Z0-9_-]{6,96}$/;

export default {
  async fetch(request, env) {
    const url = new URL(request.url);

    if (request.method === "GET" && url.pathname === "/health") {
      return Response.json({
        ok: true,
        service: "myl-ai-desk-relay",
        protocol: "binary-v1",
      });
    }

    if (request.method === "GET" && url.pathname.startsWith("/ws/")) {
      const parts = url.pathname.split("/").filter(Boolean);
      if (parts.length !== 3) {
        return new Response("Bad WebSocket path", { status: 400 });
      }
      const [, room, role] = parts;
      if (!ROOM_RE.test(room) || (role !== "host" && role !== "client")) {
        return new Response("Invalid room or role", { status: 400 });
      }
      const upgradeHeader = request.headers.get("Upgrade");
      if (!upgradeHeader || upgradeHeader.toLowerCase() !== "websocket") {
        return new Response("Expected Upgrade: websocket", { status: 426 });
      }

      const id = env.RELAY_ROOM.idFromName(room);
      const stub = env.RELAY_ROOM.get(id, { locationHint: "eeur" });
      return stub.fetch(request);
    }

    return new Response("Not Found", { status: 404 });
  },
};
