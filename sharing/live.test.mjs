import { test } from "node:test";
import assert from "node:assert/strict";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { listenLocal } from "../tests/loopback.mjs";
import { request as httpsRequest } from "node:https";
import { spawnSync } from "node:child_process";
import { createService } from "./server.mjs";

const path = "Team/Shared.md";
const hidden = "Personal.md";

async function fixture(t, options = {}) {
  const dir = mkdtempSync(join(tmpdir(), "stratanote-live-"));
  const { server, ownerToken: owner } = createService({
    dir,
    notes: [
      { path, text: "initial" },
      { path: hidden, text: "private marker" },
    ],
    allowAgentEdits: true,
    ...options,
  });
  t.after(async () => {
    server.closeAllConnections();
    await new Promise((resolve) => server.close(resolve));
    rmSync(dir, { recursive: true });
  });
  await listenLocal(server);
  const origin = "http://127.0.0.1:" + server.address().port;
  async function rpc(auth, action, body = {}, status = 200) {
    const headers = { "Content-Type": "application/json" };
    if (auth) headers.Authorization = "Bearer " + auth;
    const result = await fetch(origin + "/api/" + action, {
      method: "POST",
      headers,
      body: JSON.stringify(body),
      redirect: "error",
      signal: AbortSignal.timeout(11000),
    });
    assert.equal(result.status, status, action);
    return result.json();
  }
  async function invite() {
    const { link } = await rpc(owner, "invite", {
      paths: [path],
      role: "edit",
    });
    return new URLSearchParams(new URL(link).hash.slice(1)).get("invite");
  }
  async function joinFriend() {
    return rpc(null, "join", { name: "Sam", code: await invite() });
  }
  return { owner, rpc, joinFriend, invite, server };
}

test("invitations retain the public prefix and keep the code in the fragment", async (t) => {
  for (const suffix of ["/stratanote", "/stratanote/"]) {
    const { owner, rpc } = await fixture(t, {
      origin: "https://NOTES.example.test:443" + suffix,
    });
    const { link } = await rpc(owner, "invite", {
      paths: [path],
      role: "read",
    });
    assert.match(
      link,
      /^https:\/\/notes\.example\.test\/stratanote\/#invite=[A-Za-z0-9_-]{43}$/,
    );
    const code = new URL(link).hash.slice("#invite=".length);
    const preview = await rpc(null, "preview", { code });
    assert.deepEqual(preview.paths, [path]);
  }
});

test("origins reject ambiguous prefixes without printing credentials", (t) => {
  const dir = mkdtempSync(join(tmpdir(), "stratanote-origin-"));
  t.after(() => rmSync(dir, { recursive: true }));
  for (const origin of [
    "https://user:private@notes.example.test/stratanote",
    "https://@notes.example.test/stratanote",
    "https://notes.example.test/stratanote/..",
    "https://notes.example.test/stratanote/%2E%2e",
    "https://notes.example.test/stratanote/api",
    "https://notes.example.test//stratanote",
    "https://notes.example.test/stratanote//",
    "https://notes.example.test/Stratanote",
    "https://notes.example.test/stratanote?private",
    "https://notes.example.test/stratanote#private",
    "https://notes.example.test\\stratanote",
    "https://notes.example.test/\tstratanote",
    "http://notes.example.test/stratanote",
    "https://notes.example.test:private/stratanote",
  ]) {
    assert.throws(() => createService({ dir, origin }), {
      message: "Use HTTPS or loopback HTTP with an optional /stratanote path",
    });
  }
});

test("owner reconciliation rejects stale, mixed or malformed batches atomically", async (t) => {
  const { owner, rpc, joinFriend } = await fixture(t);
  const before = await rpc(owner, "vault");
  const { token } = await joinFriend();
  const change = { path, rev: 1, text: "accepted" };
  await rpc(token, "vault", {}, 403);
  await rpc(token, "reconcile", { changes: [change] }, 403);
  await rpc(token, "wait", { vault: true, cursor: before.cursor }, 403);
  await rpc(
    owner,
    "reconcile",
    { ownerId: "different-owner", changes: [change] },
    409,
  );
  assert.deepEqual(await rpc(owner, "vault"), before);
  await rpc(
    owner,
    "reconcile",
    { changes: [change, { path: hidden, rev: 2, text: null }] },
    409,
  );
  await rpc(
    owner,
    "reconcile",
    { changes: [change, { ...change, path: path.toUpperCase() }] },
    400,
  );
  await rpc(
    owner,
    "reconcile",
    { changes: [{ ...change, path: path.toUpperCase() }] },
    409,
  );
  await rpc(
    owner,
    "reconcile",
    { changes: [{ path: "../bad.md", rev: 0, text: "bad" }] },
    400,
  );
  await rpc(
    owner,
    "reconcile",
    { changes: [{ path: "AUX.md", rev: 0, text: "bad" }] },
    400,
  );
  await rpc(
    owner,
    "reconcile",
    { changes: [{ path: "missing.md", rev: 0, text: null }] },
    409,
  );
  assert.deepEqual(await rpc(owner, "vault"), before);
  const after = await rpc(owner, "reconcile", {
    ownerId: before.id,
    changes: [change, { path: "New.md", rev: 0, text: "" }],
  });
  assert.equal(after.id, before.id);
  assert.equal(after.notes.length, 3);
  assert.equal(after.notes.at(-1).text, "");
  assert.deepEqual((await rpc(token, "snapshot")).notes, [after.notes[0]]);
  await rpc(owner, "invite", { paths: [path], revisions: { [path]: 1 } }, 409);
});

test("deleting and restoring a path never reactivates former grants or pending invitations", async (t) => {
  const { owner, rpc, joinFriend, invite } = await fixture(t);
  const { token } = await joinFriend();
  const code = await invite();
  const agent = await rpc(token, "grant", {
    name: "Helper",
    role: "edit",
    paths: [path],
  });
  const push = (rev, text, status) =>
    rpc(owner, "reconcile", { changes: [{ path, rev, text }] }, status);
  const removed = await push(1, null);
  assert.equal(removed.notes[0].text, null);
  assert.equal(removed.notes[0].rev, 2);
  assert.equal((await rpc(owner, "snapshot")).notes.length, 1);
  assert.equal(
    (await rpc(owner, "history", { path })).versions.at(-1).text,
    "initial",
  );
  await push(1, "stale", 409);
  await push(0, "copy", 409);
  await push(2, null, 409);
  const restored = await push(2, "private restoration");
  assert.equal(restored.notes[0].rev, 3);
  assert.equal(restored.notes[0].born, 3);
  await rpc(null, "preview", { code }, 410);
  for (const key of [token, agent.token]) {
    assert.deepEqual((await rpc(key, "snapshot")).notes, []);
    await rpc(key, "history", { path }, 403);
    await rpc(key, "write", { path, text: "wrong", rev: 3 }, 403);
  }
  const renewed = await joinFriend();
  assert.deepEqual(
    (await rpc(renewed.token, "history", { path })).versions.map((n) => n.rev),
    [3],
  );
  await rpc(renewed.token, "undo", { path, rev: 3, targetRev: 1 }, 400);
});

test("live waits wake only on visible revisions and terminate on revocation", async (t) => {
  const { owner, rpc, joinFriend } = await fixture(t);
  const { token, id } = await joinFriend();
  const { cursor } = await rpc(token, "snapshot");
  const ownerView = await rpc(owner, "vault");
  const ownerWait = rpc(owner, "wait", {
    cursor: ownerView.cursor,
    vault: true,
  });
  let woke = false;
  const waiting = rpc(token, "wait", { cursor }).then((value) => {
    woke = true;
    return value;
  });
  await rpc(owner, "write", { path: hidden, text: "updated", rev: 1 });
  assert.deepEqual(await ownerWait, { changed: true });
  assert.equal((await rpc(token, "snapshot")).cursor, cursor);
  assert.equal(woke, false);
  const agent = await rpc(token, "grant", {
    name: "Helper",
    role: "edit",
    paths: [path],
  });
  await rpc(agent.token, "write", { path, rev: 1, text: "shared update" });
  assert.deepEqual(await waiting, { changed: true });
  assert.deepEqual(await rpc(token, "wait", { cursor }), { changed: true });
  const fresh = await rpc(token, "snapshot");
  const revoked = rpc(token, "wait", { cursor: fresh.cursor }, 401);
  await rpc(owner, "revoke", { id });
  assert.match((await revoked).error, /revoked/i);
});

test("trusted local HTTPS accepts a custom hostname and a domainless IP", async (t) => {
  // A disposable TLS identity exists only in this process. Neither the
  // machine trust store nor global TLS verification is changed.
  const binary = ["openssl", "C:/Program Files/Git/usr/bin/openssl.exe"].find(
    (command) =>
      spawnSync(command, ["version"], { windowsHide: true }).status === 0,
  );
  if (!binary) return t.skip("OpenSSL not available for ephemeral TLS test");
  const pair = spawnSync(
    binary,
    [
      "req",
      "-x509",
      "-newkey",
      "ec",
      "-pkeyopt",
      "ec_paramgen_curve:P-256",
      "-nodes",
      "-days",
      "1",
      "-subj",
      "/CN=notes.example.test",
      "-addext",
      "subjectAltName=DNS:notes.example.test,IP:127.0.0.1",
      "-keyout",
      "-",
      "-out",
      "-",
    ],
    { encoding: "utf8", windowsHide: true },
  );
  assert.equal(pair.status, 0, "Unable to create ephemeral certificate");
  const cert = pair.stdout.match(
    /-----BEGIN CERTIFICATE-----[\s\S]+?-----END CERTIFICATE-----/,
  )[0];
  const key = pair.stdout.match(
    /-----BEGIN PRIVATE KEY-----[\s\S]+?-----END PRIVATE KEY-----/,
  )[0];
  for (const host of ["127.0.0.1", "notes.example.test"]) {
    const origin = host === "127.0.0.1" ? undefined : "https://" + host;
    const { server, owner } = await fixture(t, { origin, tls: { cert, key } });
    const result = await new Promise((resolve, reject) => {
      const req = httpsRequest(
        {
          host: "127.0.0.1",
          port: server.address().port,
          servername: origin ? host : "",
          ca: cert,
          agent: false,
          path: "/api/invite",
          method: "POST",
          headers: {
            "Content-Type": "application/json",
            Authorization: "Bearer " + owner,
          },
        },
        (res) => {
          const data = [];
          res.on("data", (chunk) => data.push(chunk));
          res.on("end", () =>
            resolve(JSON.parse(Buffer.concat(data).toString())),
          );
        },
      );
      req.on("error", reject);
      req.end(JSON.stringify({ paths: [path] }));
    });
    const link = new URL(result.link);
    assert.equal(link.protocol, "https:");
    assert.equal(link.hostname, host);
  }
});
