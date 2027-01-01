import { test } from "node:test";
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { once } from "node:events";
import { createInterface } from "node:readline";
import { fileURLToPath } from "node:url";
import { mkdtemp, rm, realpath, lstat, readdir } from "node:fs/promises";
import { join, dirname, parse } from "node:path";
import { tmpdir } from "node:os";
import { createService } from "./server.mjs";
import { listenLocal } from "../tests/loopback.mjs";

const shared = "Planning/Agenda.md";
const other = "Planning/Checklist.md";
const hidden = "Personal.md";
const notes = [
  { path: shared, text: "Removed before sharing" },
  { path: other, text: "For friends only" },
  { path: hidden, text: "Private marker [[Planning/Agenda]]" },
];

async function cleanup(dir) {
  for (let p = dir; p !== parse(p).root; p = dirname(p)) {
    if ((await lstat(p)).isSymbolicLink())
      throw Error("Unexpected link in scratch path");
  }
  for (const e of await readdir(dir, {
    recursive: true,
    withFileTypes: true,
  })) {
    if (e.isSymbolicLink()) throw Error("Unexpected link in fixture");
  }
  await rm(dir, { recursive: true });
}

async function fixture(t, allowAgentEdits = true) {
  const dir = await mkdtemp(
    join(await realpath(tmpdir()), "stratanote-collab-"),
  );
  let clock = Date.now();
  const services = [];
  const children = new Set();
  t.after(async () => {
    for (const child of children) {
      if (child.exitCode === null && child.signalCode === null) {
        const exited = once(child, "exit");
        child.kill();
        await exited;
      }
    }
    for (const server of services) {
      if (server.listening)
        await new Promise((resolve) => server.close(resolve));
    }
    await cleanup(dir);
  });
  async function listen(port = 0, allEditors = false) {
    const { server, ownerToken } = await createService({
      dir,
      notes,
      owner: "Host",
      allEditors,
      allowAgentEdits,
      now: () => clock,
    });
    services.push(server);
    await listenLocal(server, port);
    return ownerToken;
  }
  const owner = await listen();
  const port = services[0].address().port;
  const origin = "http://127.0.0.1:" + port;
  async function rpc(token, action, body = {}, status = 200) {
    const res = await fetch(origin + "/api/" + action, {
      method: "POST",
      body: JSON.stringify(body),
      redirect: "error",
      signal: AbortSignal.timeout(5000),
      headers: {
        // A restarted fixture can reuse the same port before pooled sockets close.
        Connection: "close",
        "Content-Type": "application/json",
        ...(token ? { Authorization: "Bearer " + token } : {}),
      },
    });
    assert.equal(
      res.status,
      status,
      action + " returned " + res.status + " instead of " + status,
    );
    return res.json();
  }
  async function invite(role = "edit", ttl = 300) {
    const { link } = await rpc(owner, "invite", {
      paths: [shared, other],
      role,
      ttl,
    });
    const url = new URL(link);
    assert.equal(url.origin, origin);
    const code = new URLSearchParams(url.hash.slice(1)).get("invite");
    assert.ok(code);
    return code;
  }
  async function joinFriend(name, role = "edit") {
    const code = await invite(role);
    return (await rpc(null, "join", { name, code })).token;
  }
  async function connect(token, suffix = "") {
    const child = spawn(
      process.execPath,
      [
        "--v8-pool-size=1",
        fileURLToPath(new URL("./mcp.mjs", import.meta.url)),
      ],
      {
        windowsHide: true,
        stdio: ["pipe", "pipe", "inherit"],
        env: {
          STRATANOTE_ENDPOINT: origin + suffix,
          STRATANOTE_AGENT_TOKEN: token,
          UV_THREADPOOL_SIZE: "1",
        },
      },
    );
    children.add(child);
    const lines = createInterface({ input: child.stdout })[
      Symbol.asyncIterator
    ]();
    let seq = 0;
    const send = (data) =>
      child.stdin.write(JSON.stringify({ jsonrpc: "2.0", ...data }) + "\n");
    async function request(method, params = {}) {
      const id = ++seq;
      send({ id, method, params });
      const { value, done } = await lines.next();
      assert.equal(done, false, "MCP bridge exited early");
      const response = JSON.parse(value);
      assert.equal(response.jsonrpc, "2.0");
      assert.equal(response.id, id);
      return response;
    }
    const hello = await request("initialize", {
      protocolVersion: "2025-11-25",
      clientInfo: { name: "test", version: "1" },
      capabilities: {},
    });
    assert.ok(hello.result.capabilities.tools);
    send({ method: "notifications/initialized" });
    return {
      async list() {
        return (await request("tools/list")).result.tools.map(
          (tool) => tool.name,
        );
      },
      async rawCall(name, args = {}) {
        const { result } = await request("tools/call", {
          name,
          arguments: args,
        });
        return result;
      },
      async call(name, args = {}, expectError) {
        const result = await this.rawCall(name, args);
        const content = result.content[0].text;
        if (expectError) {
          assert.equal(result.isError, true);
          assert.match(content, expectError);
          return;
        }
        assert.ok(!result.isError, result.isError ? content : undefined);
        return JSON.parse(content);
      },
      async close() {
        const exited = once(child, "exit");
        child.stdin.end();
        assert.equal((await exited)[0], 0);
        children.delete(child);
      },
    };
  }
  return {
    owner,
    server: services[0],
    rpc,
    invite,
    joinFriend,
    connect,
    advance: (ms) => {
      clock += ms;
    },
    async restart(policy = allowAgentEdits, allEditors = false) {
      await new Promise((resolve) => services.at(-1).close(resolve));
      allowAgentEdits = policy;
      await listen(port, allEditors);
    },
  };
}

test("the MCP client preserves the prefix at the proxy boundary", async (t) => {
  const { owner, rpc, connect, server } = await fixture(t);
  const { token } = await rpc(owner, "grant", {
    name: "Reader",
    role: "read",
    paths: [shared],
  });
  const requests = [];
  server.prependListener("request", (req) => {
    requests.push(req.url);
    req.url = req.url.replace(/^\/stratanote\//, "/");
  });
  const reader = await connect(token, "/stratanote/");
  const { notes } = await reader.call("list_notes");
  assert.deepEqual(
    notes.map((n) => n.path),
    [shared],
  );
  assert.ok(requests.length > 0);
  assert.ok(requests.every((path) => path === "/stratanote/api/snapshot"));
  await reader.close();
});

test(
  "two friends and two stdio agents converge after competing edits, undo, restart and revocations",
  { timeout: 20000 },
  async (t) => {
    const { owner, rpc, joinFriend, connect, restart } = await fixture(t);
    await rpc(owner, "write", { path: shared, rev: 1, text: "Agenda" });
    const a = await joinFriend("Ada");
    const b = await joinFriend("Sam");
    assert.ok(a && b && a !== b);
    const grant = (token, name) =>
      rpc(token, "grant", { name, role: "edit", paths: [shared] });
    const first = await grant(a, "Planner");
    const second = await grant(b, "Scribe");
    assert.ok(first.token && second.token && first.token !== second.token);
    const left = await connect(first.token);
    const right = await connect(second.token);
    for (const client of [left, right]) {
      assert.ok((await client.list()).includes("write_note"));
      assert.deepEqual(
        (await client.call("list_notes")).notes.map((n) => n.path),
        [shared],
      );
      assert.deepEqual(
        (await client.call("list_notes", { query: "Private marker" })).notes,
        [],
      );
      for (const path of [other, hidden]) {
        await client.call("read_note", { path }, /outside/i);
        await client.call("history", { path }, /outside/i);
        await client.call(
          "write_note",
          { path, rev: 1, text: "ignored" },
          /outside/i,
        );
      }
      await client.call(
        "write_note",
        { path: shared, text: "ignored" },
        /arguments/i,
      );
    }
    const read = async (client) =>
      (await client.call("read_note", { path: shared })).note;
    const human = async (token) =>
      (await rpc(token, "snapshot")).notes.find((n) => n.path === shared);
    const stale = await read(right);
    await rpc(a, "write", { path: shared, rev: 2, text: "Agenda\nBudget" });
    await right.call(
      "write_note",
      { path: shared, rev: stale.rev, text: "offline" },
      /stale/i,
    );
    const edit = await left.call("write_note", {
      path: shared,
      rev: 3,
      text: "Agenda\nBudget\nLunch",
    });
    assert.equal(edit.note.author, "Planner (via Ada)");
    const before = await read(right);
    assert.deepEqual(before, edit.note);
    const next = await right.call("write_note", {
      path: shared,
      rev: before.rev,
      text: before.text + "\nTravel",
    });
    assert.equal(next.note.author, "Scribe (via Sam)");
    await rpc(
      b,
      "write",
      { path: shared, rev: before.rev, text: "stale human" },
      409,
    );
    await rpc(b, "write", {
      path: shared,
      rev: 5,
      text: next.note.text + "\nDone",
    });
    await left.call(
      "undo_note",
      { path: shared, rev: 5, targetRev: 4 },
      /stale/i,
    );
    const undo = await left.call("undo_note", {
      path: shared,
      rev: 6,
      targetRev: 4,
    });
    assert.equal(undo.note.rev, 7);
    assert.equal(undo.note.text, edit.note.text);
    const history = (await right.call("history", { path: shared })).versions;
    assert.deepEqual(
      history.map((n) => n.rev),
      [2, 3, 4, 5, 6, 7],
    );
    assert.deepEqual(history.map((n) => n.author).slice(1), [
      "Ada",
      "Planner (via Ada)",
      "Scribe (via Sam)",
      "Sam",
      "Planner (via Ada)",
    ]);
    // The server rejects all target revisions outside the visible history as invalid.
    await rpc(a, "undo", { path: shared, rev: 7, targetRev: 1 }, 400);
    await right.close();
    await restart();
    const rejoined = await connect(second.token);
    for (const view of [
      await read(left),
      await read(rejoined),
      await human(a),
      await human(b),
    ])
      assert.deepEqual(view, undo.note);
    const offline = await human(b);
    await rpc(a, "write", {
      path: shared,
      rev: 7,
      text: undo.note.text + "\nNew",
    });
    await rpc(
      b,
      "write",
      { path: shared, rev: offline.rev, text: offline.text + "\nOld" },
      409,
    );
    const current = await human(b);
    await rpc(b, "write", {
      path: shared,
      rev: current.rev,
      text: current.text + "\nOld",
    });
    assert.equal((await read(left)).text, undo.note.text + "\nNew\nOld");
    assert.deepEqual(await read(left), await read(rejoined));
    await rpc(a, "revoke", { id: first.id });
    await left.call("read_note", { path: shared }, /revoked/i);
    await left.call(
      "write_note",
      { path: shared, rev: 9, text: "ignored" },
      /revoked/i,
    );
    const sam = (await rpc(owner, "members")).members.find(
      (m) => m.name === "Sam",
    );
    await rpc(owner, "revoke", { id: sam.id });
    await rpc(b, "snapshot", {}, 401);
    await rejoined.call("read_note", { path: shared }, /revoked/i);
    assert.equal((await human(a)).rev, 9);
    await left.close();
    await rejoined.close();
  },
);

test(
  "invite preview, expiry, single use and read-only boundaries",
  { timeout: 15000 },
  async (t) => {
    const { rpc, invite, advance, connect } = await fixture(t);
    const expired = await invite("read", 1);
    advance(1100);
    await rpc(null, "preview", { code: expired }, 410);
    await rpc(null, "join", { code: expired, name: "Late" }, 410);
    const code = await invite("read");
    const preview = await rpc(null, "preview", { code });
    assert.equal(preview.inviter, "Host");
    assert.deepEqual(preview.paths.sort(), [shared, other].sort());
    assert.equal(preview.role, "read");
    assert.ok(preview.expires > Date.now());
    const { token } = await rpc(null, "join", { name: "Reader", code });
    await rpc(null, "join", { name: "Again", code }, 410);
    await rpc(null, "preview", { code }, 410);
    assert.equal(
      JSON.stringify(await rpc(token, "snapshot")).includes("Private marker"),
      false,
    );
    await rpc(token, "history", { path: hidden }, 403);
    await rpc(token, "write", { path: shared, rev: 1, text: "ignored" }, 403);
    await rpc(
      token,
      "grant",
      { name: "Escalate", role: "edit", paths: [shared] },
      403,
    );
    await rpc(
      token,
      "grant",
      { name: "Extra", role: "read", paths: [hidden] },
      403,
    );
    const grantee = await rpc(token, "grant", {
      name: "Observer",
      role: "read",
      paths: [shared],
    });
    const reader = await connect(grantee.token);
    assert.deepEqual(await reader.list(), [
      "list_notes",
      "read_note",
      "history",
    ]);
    await reader.call(
      "write_note",
      { path: shared, rev: 1, text: "ignored" },
      /unavailable/i,
    );
    await rpc(
      grantee.token,
      "write",
      { path: shared, rev: 1, text: "ignored" },
      403,
    );
    await rpc(grantee.token, "history", { path: other }, 403);
    await rpc(
      grantee.token,
      "grant",
      { name: "Another", role: "read", paths: [shared] },
      403,
    );
    const wrongKind = await connect(token);
    await wrongKind.call("list_notes", {}, /dedicated agent/i);
    await wrongKind.close();
    await reader.close();
  },
);

test(
  "owner can disallow agent edits independently of friend edit access",
  { timeout: 10000 },
  async (t) => {
    const { rpc, joinFriend } = await fixture(t, false);
    const friend = await joinFriend("Writer");
    await rpc(friend, "write", { path: shared, rev: 1, text: "human" });
    await rpc(
      friend,
      "grant",
      { name: "Editor", role: "edit", paths: [shared] },
      403,
    );
  },
);

test(
  "simultaneous MCP writes admit one revision, then owner policy removes edit access from both grants",
  { timeout: 15000 },
  async (t) => {
    const { rpc, joinFriend, connect, restart } = await fixture(t);
    const people = await Promise.all(
      ["Ann", "Ben"].map((name) => joinFriend(name)),
    );
    const grants = await Promise.all(
      people.map((token) =>
        rpc(token, "grant", { name: "Notes", role: "edit", paths: [shared] }),
      ),
    );
    const clients = await Promise.all(grants.map((g) => connect(g.token)));
    const results = await Promise.all(
      clients.map((client, i) =>
        client.rawCall("write_note", {
          path: shared,
          rev: 1,
          text: "Choice " + i,
        }),
      ),
    );
    const success = results.filter((r) => !r.isError);
    const stale = results.filter((r) => r.isError);
    assert.equal(success.length, 1);
    assert.equal(stale.length, 1);
    assert.match(stale[0].content[0].text, /stale/i);
    const winner = JSON.parse(success[0].content[0].text).note;
    assert.equal(winner.rev, 2);
    await restart(false);
    for (const client of clients) {
      assert.deepEqual(
        (await client.call("read_note", { path: shared })).note,
        winner,
      );
      assert.ok(!(await client.list()).includes("write_note"));
      await client.call(
        "write_note",
        { path: shared, rev: 2, text: "blocked" },
        /unavailable/i,
      );
      await client.close();
    }
    for (const { token } of grants)
      await rpc(token, "write", { path: shared, rev: 2, text: "blocked" }, 403);
    await rpc(people[0], "write", {
      path: shared,
      rev: 2,
      text: "still editable",
    });
  },
);

test(
  "owner policy expands only authorized editors and agents and limits visible history",
  { timeout: 15000 },
  async (t) => {
    const { owner, rpc, joinFriend, connect, restart } = await fixture(t);
    const editor = await joinFriend("Editor");
    const reader = await joinFriend("Reader", "read");
    const before = await rpc(editor, "snapshot");
    assert.ok(!before.notes.some((n) => n.path === hidden));
    await rpc(owner, "write", { path: hidden, rev: 1, text: "Visible now" });
    const initial = await rpc(owner, "policy");
    assert.equal(initial.editorsAll, false);
    assert.equal(initial.agentsAll, false);
    assert.equal(initial.agentCapable, true);
    assert.equal(initial.agentEdits, true);
    const settings = {
      revision: initial.revision,
      editorsAll: true,
      agentsAll: true,
      agentEdits: true,
    };
    await rpc(editor, "policy", settings, 403);
    await rpc(owner, "policy", settings);
    await rpc(owner, "policy", settings, 409);
    await restart();
    assert.equal((await rpc(owner, "policy")).editorsAll, true);
    assert.notEqual((await rpc(editor, "snapshot")).cursor, before.cursor);
    await rpc(reader, "history", { path: hidden }, 403);

    const grant = { name: "Writer", role: "edit", paths: [shared] };
    const limited = await rpc(editor, "grant", grant);
    const agent = await rpc(editor, "grant", { ...grant, followAll: true });
    await rpc(agent.token, "policy", {}, 403);
    await rpc(editor, "access", { id: agent.id, selectedOnly: false }, 403);
    for (const token of [editor, agent.token]) {
      const { versions } = await rpc(token, "history", { path: hidden });
      assert.deepEqual(
        versions.map((v) => v.rev),
        [2],
      );
    }
    const path = "Tomorrow.md";
    await rpc(owner, "add", { path, text: "New" });
    for (const token of [reader, limited.token]) {
      await rpc(token, "history", { path }, 403);
    }
    const client = await connect(agent.token);
    const edit = await client.call("write_note", {
      path,
      rev: 1,
      text: "Done",
    });
    assert.equal(edit.note.rev, 2);
    assert.ok(
      (await rpc(editor, "snapshot")).notes.some(
        (n) => n.path === path && n.text === "Done",
      ),
    );

    const restrict = (id, selectedOnly) =>
      rpc(owner, "access", { id, selectedOnly });
    await restrict(agent.id, true);
    await rpc(agent.token, "history", { path }, 403);
    await rpc(editor, "history", { path });
    await restrict(agent.id, false);
    await rpc(agent.token, "history", { path });
    await restrict(before.id, true);
    for (const token of [editor, agent.token]) {
      await rpc(token, "history", { path }, 403);
    }
    await restrict(before.id, false);
    await rpc(agent.token, "history", { path });

    await rpc(owner, "policy", {
      ...settings,
      revision: (await rpc(owner, "policy")).revision,
      agentsAll: false,
      agentEdits: false,
    });
    await rpc(agent.token, "history", { path }, 403);
    await rpc(agent.token, "history", { path: shared });
    assert.ok(!(await client.list()).includes("write_note"));
    await rpc(agent.token, "write", { path: shared, rev: 1, text: "No" }, 403);
    await rpc(editor, "write", { path, rev: 2, text: "Human" });
    await rpc(owner, "revoke", { id: before.id });
    await rpc(agent.token, "snapshot", {}, 401);
    await client.close();
  },
);

test("new invitations require explicit consent to follow all server notes", async (t) => {
  const { owner, rpc, joinFriend } = await fixture(t);
  const { revision } = await rpc(owner, "policy");
  await rpc(owner, "policy", {
    revision,
    editorsAll: true,
    agentsAll: true,
    agentEdits: true,
  });
  const scoped = await joinFriend("Selected");
  const { link } = await rpc(owner, "invite", {
    role: "edit",
    paths: [shared],
    followAll: true,
  });
  const code = new URLSearchParams(new URL(link).hash.slice(1)).get("invite");
  const { token } = await rpc(null, "join", { name: "All", code });
  await rpc(owner, "add", { path: "Later.md", text: "After joining" });
  for (const path of [hidden, "Later.md"]) {
    await rpc(scoped, "history", { path }, 403);
    await rpc(token, "history", { path });
  }
});

test("first startup follows existing editors, and later owner limits survive restarts", async (t) => {
  const { owner, rpc, joinFriend, restart } = await fixture(t);
  const friend = await joinFriend("Editor");
  const { id } = await rpc(friend, "snapshot");
  await restart(true, true);
  await rpc(friend, "history", { path: hidden });
  const { token, id: agent } = await rpc(friend, "grant", {
    name: "Assistant",
    role: "edit",
    paths: [],
    followAll: true,
  });
  const limit = {
    id,
    selectedOnly: true,
    paths: [hidden],
    revisions: { [hidden]: 1 },
  };
  await rpc(owner, "write", { path: hidden, rev: 1, text: "Review again" });
  await rpc(owner, "access", limit, 409);
  limit.revisions[hidden] = 2;
  await rpc(owner, "access", limit);
  await rpc(
    owner,
    "access",
    { ...limit, id: agent, paths: [shared], revisions: { [shared]: 1 } },
    403,
  );
  await rpc(owner, "add", { path: "New.md", text: "New" });
  await restart(true, true);
  for (const who of [friend, token]) {
    assert.deepEqual((await rpc(who, "snapshot")).paths, [hidden]);
    await rpc(who, "write", { path: shared, rev: 1, text: "Denied" }, 403);
  }
  await rpc(owner, "access", { id, selectedOnly: false });
  await rpc(token, "history", { path: "New.md" });
  const policy = await rpc(owner, "policy");
  await rpc(owner, "policy", {
    ...policy,
    editorsAll: false,
    agentEdits: false,
  });
  await restart(true, true);
  assert.equal((await rpc(owner, "policy")).editorsAll, false);
  await rpc(token, "history", { path: "New.md" }, 403);
  await rpc(token, "write", { path: hidden, rev: 2, text: "Denied" }, 403);
});
