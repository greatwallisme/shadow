// Shadow IDE extension: hosts a WebSocket server on 127.0.0.1:0, writes a
// lock file to ~/.shadow/ide/<port>.lock, and pushes selection_changed
// notifications to connected shadow CLI clients.

import * as vscode from "vscode";
import * as crypto from "crypto";
import * as fs from "fs";
import * as path from "path";
import * as http from "http";
import { WebSocketServer } from "ws";

const AUTH_HEADER = "x-shadow-ide-authorization";

// Minimal ws types to avoid a hard dependency on @types/ws.
interface WsMessage {
  toString(): string;
}

interface ExtWebSocket {
  on(event: "message", cb: (data: WsMessage) => void): void;
  on(event: "close", cb: () => void): void;
  on(event: "error", cb: (err: Error) => void): void;
  send(data: string): void;
  close(): void;
}

export function activate(context: vscode.ExtensionContext): void {
  const home = process.env.HOME ?? process.env.USERPROFILE;
  if (!home) {
    console.error("shadow-ide: cannot resolve home directory");
    return;
  }

  const lockDir = path.join(home, ".shadow", "ide");
  fs.mkdirSync(lockDir, { recursive: true, mode: 0o700 });

  // Random ephemeral port on loopback only.
  const server = http.createServer();
  const wss = new WebSocketServer({ noServer: true });

  // One auth token per activation (128 bits from the OS CSPRNG).
  const authToken = crypto.randomBytes(16).toString("hex");

  const clients = new Set<ExtWebSocket>();

  server.on("upgrade", (req, socket, head) => {
    const token = req.headers[AUTH_HEADER];
    if (token !== authToken) {
      socket.write("HTTP/1.1 401 Unauthorized\r\n\r\n");
      socket.destroy();
      return;
    }
    wss.handleUpgrade(req, socket, head, (ws: ExtWebSocket) => {
      clients.add(ws);
      ws.on("close", () => clients.delete(ws));
      ws.on("error", () => clients.delete(ws));
      // A client that connects mid-session must not wait for the next editor
      // event: push the CURRENT state immediately, so a session started after
      // the file was already open (or the selection already made) sees it
      // without the operator touching the editor. Deferred one task so the
      // upgrade's own frames flush first.
      queueMicrotask(() => pushActiveEditor());
    });
  });

  server.listen(0, "127.0.0.1", () => {
    const addr = server.address();
    if (typeof addr === "string" || !addr) {
      console.error("shadow-ide: no address from listen");
      return;
    }
    const port = addr.port;
    const lockPath = path.join(lockDir, `${port}.lock`);
    const lockData = {
      pid: process.pid,
      workspaceFolders: (vscode.workspace.workspaceFolders ?? []).map((f) => f.uri.fsPath),
      ideName: "VS Code",
      transport: "ws",
      authToken,
    };
    fs.writeFileSync(lockPath, JSON.stringify(lockData), { mode: 0o600 });
    context.subscriptions.push({
      dispose: () => {
        try {
          fs.unlinkSync(lockPath);
        } catch {
          // already gone
        }
      },
    });
  });

  function broadcastSelection(
    text: string,
    filePath: string,
    fileUrl: string,
    selection: {
      start: { line: number; character: number };
      end: { line: number; character: number };
      isEmpty: boolean;
    }
  ): void {
    const msg = JSON.stringify({
      jsonrpc: "2.0",
      method: "selection_changed",
      params: { text, filePath, fileUrl, selection },
    });
    for (const ws of clients) {
      ws.send(msg);
    }
  }
  function pushActiveEditor(): void {
    const editor = vscode.window.activeTextEditor;
    if (!editor) {
      // No active editor (all editors closed, or the last one was closed).
      // This is still a real state transition: the contract requires an
      // editor switch to be announced, and "switched to nothing" must reach
      // the client as an explicit empty snapshot — otherwise the client
      // keeps the previous file/selection cached and the TUI footer and
      // prompt injection treat a closed file as the current context.
      broadcastSelection("", "", "", {
        start: { line: 0, character: 0 },
        end: { line: 0, character: 0 },
        isEmpty: true,
      });
      return;
    }
    const doc = editor.document;
    const sel = editor.selection;
    const isEmpty = sel.isEmpty;
    const text = isEmpty ? "" : doc.getText(sel);
    broadcastSelection(text, doc.uri.fsPath, doc.uri.toString(), {
      start: { line: sel.start.line, character: sel.start.character },
      end: { line: sel.end.line, character: sel.end.character },
      isEmpty,
    });
  }

  context.subscriptions.push(
    vscode.window.onDidChangeActiveTextEditor(() => pushActiveEditor()),
    vscode.window.onDidChangeTextEditorSelection(() => pushActiveEditor()),
    // A document closing is not always an active-editor change: closing a
    // background tab, or the last tab in a group, can leave the active
    // editor's identity unchanged while the previously selected file is
    // gone. Re-derive the current state on close so the client never keeps
    // a closed document as the current context.
    vscode.workspace.onDidCloseTextDocument(() => pushActiveEditor())
  );

  context.subscriptions.push({
    dispose: () => {
      for (const ws of clients) {
        ws.close();
      }
      server.close();
    },
  });
}

export function deactivate(): void {
  // Subscriptions dispose in reverse order: lock file, listeners, server.
}
