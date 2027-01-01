import { randomBytes, randomUUID, createHash } from "node:crypto";
import {
  existsSync,
  mkdirSync,
  readFileSync,
  renameSync,
  unlinkSync,
  writeFileSync,
} from "node:fs";
import { createServer } from "node:http";
import { createServer as createHttpsServer } from "node:https";
import { join } from "node:path";

const secret = () => randomBytes(32).toString("base64url");
const digest = (value) => createHash("sha256").update(value).digest("hex");
const json = (path) => JSON.parse(readFileSync(path, "utf8"));
class Problem extends Error {
  constructor(status, message, note) {
    super(message);
    this.status = status;
    this.note = note;
  }
}
function requireThat(pass, message = "Invalid request", status = 400) {
  if (!pass) throw new Problem(status, message);
}
const allowed = (pass) => requireThat(pass, "Outside authorized scope", 403);
const validName = (name) => {
  requireThat(
    typeof name === "string" &&
      name.trim() &&
      name.length <= 80 &&
      !/[\p{Cc}\p{Cf}]/u.test(name),
    "Choose a display name of up to 80 characters",
  );
  return name.trim();
};
function validPath(path) {
  requireThat(
    typeof path === "string" &&
      /\.md$/i.test(path) &&
      path
        .split("/")
        .every(
          (part) =>
            part &&
            !part.startsWith(".") &&
            !/^(?:CON|PRN|AUX|NUL|CONIN\$|CONOUT\$|(?:COM|LPT)[0-9¹²³]) *(?:\.|$)/i.test(
              part,
            ) &&
            !/[\p{Cc}\p{Cf}\\:*?"<>|]/u.test(part) &&
            !/[ .]$/.test(part),
        ),
    "Expected a relative Markdown path",
  );
}
function validOrigin(value) {
  const invalid =
    "Use HTTPS or loopback HTTP with an optional /stratanote path";
  // Check the raw path before URL normalizes dot segments and backslashes.
  requireThat(
    typeof value === "string" &&
      /^https?:\/\/[^/?#@%\\\s\p{Cc}]+(?:\/stratanote)?\/?$/u.test(value) &&
      URL.canParse(value),
    invalid,
  );
  const u = new URL(value);
  requireThat(
    u.protocol === "https:" ||
      (u.protocol === "http:" &&
        ["localhost", "127.0.0.1", "[::1]"].includes(u.hostname)),
    invalid,
  );
  return u.origin + u.pathname.replace(/\/$/, "");
}
function revision(user, path, text, rev, at) {
  requireThat(typeof text === "string", "Expected Markdown text");
  return {
    path,
    text,
    rev,
    at,
    author: user.name,
    authorId: user.id,
    kind: user.kind,
  };
}
function addNote(state, user, { path, text }, at) {
  validPath(path);
  requireThat(
    !state.files.some((f) => f.path.toLowerCase() === path.toLowerCase()),
    "Note already exists",
    409,
  );
  const note = revision(user, path, text, 1, at);
  state.files.push({ path, versions: [note] });
  return { note };
}

function reconcile(db, owner, changes, at) {
  requireThat(
    Array.isArray(changes) && changes.length,
    "Expected a non-empty batch",
  );
  const seen = new Set();
  const deleted = new Set();
  const files = new Map(db.files.map((f) => [f.path.toLowerCase(), f]));
  for (const change of changes) {
    requireThat(change && typeof change === "object", "Expected a change");
    const { path, rev, text } = change;
    validPath(path);
    requireThat(
      Number.isSafeInteger(rev) && rev >= 0,
      "Expected a base revision",
    );
    const key = path.toLowerCase();
    requireThat(!seen.has(key), "Duplicate path in batch");
    seen.add(key);
    const file = files.get(key);
    const current = file?.versions.at(-1);
    if ((current?.rev ?? 0) !== rev || (current && current.path !== path)) {
      throw new Problem(409, "Revision changed", current);
    }
    // A null body is never an empty document. Tombstones retain their own
    // revision so that offline devices cannot accidentally resurrect a note.
    if (text === null) {
      requireThat(
        current && current.text !== null,
        "Cannot delete a missing note",
        409,
      );
      deleted.add(path);
    }
    const next = revision(owner, path, text === null ? "" : text, rev + 1, at);
    if (current?.text === null) next.born = rev + 1;
    else if (current?.born) next.born = current.born;
    if (text === null) next.text = null;
    if (file) file.versions.push(next);
    else db.files.push({ path, versions: [next] });
  }
  if (deleted.size) {
    // Grants bind to the lifetime of a note, never to a reused name.
    for (const user of db.users) {
      for (const field of ["scope", "selected"])
        if (user[field])
          user[field] = user[field].filter((s) => !deleted.has(s.path));
    }
    db.invites = db.invites.filter(
      (i) => !i.scope.some((s) => deleted.has(s.path)),
    );
  }
}

// Each service owns a single private directory. Requests are serialized from
// authorization through durable commit, with no await in the transaction.
export function createService({
  dir,
  origin,
  notes = [],
  owner = "Owner",
  allowAgentEdits = false,
  allEditors = false,
  tls,
  now = Date.now,
}) {
  requireThat(
    dir,
    "Set STRATANOTE_DATA to a private directory outside any note folder",
  );
  const external = origin ? validOrigin(origin) : null;
  requireThat(
    !tls || !external || external.startsWith("https:"),
    "Expected an HTTPS origin for TLS",
  );
  mkdirSync(dir, { recursive: true, mode: 0o700 });
  const keyPath = join(dir, "owner.key");
  const file = join(dir, "state.json");
  let state;
  const waiting = new Set();
  function commit(next) {
    const tmp = join(dir, randomUUID() + ".tmp");
    try {
      writeFileSync(tmp, JSON.stringify(next), {
        flag: "wx",
        mode: 0o600,
        flush: true,
      });
      renameSync(tmp, file);
    } catch (error) {
      try {
        unlinkSync(tmp);
      } catch {}
      throw error;
    }
    state = next;
    for (const wake of waiting) wake();
  }
  if (!existsSync(keyPath) && !existsSync(file))
    writeFileSync(keyPath, secret(), { flag: "wx", mode: 0o600, flush: true });
  const ownerToken = readFileSync(keyPath, "utf8").trim();
  requireThat(/^[A-Za-z0-9_-]{43}$/.test(ownerToken), "Invalid owner key");
  if (existsSync(file)) {
    state = json(file);
    requireThat(
      state.format === 1 &&
        state.users.find((u) => u.kind === "owner")?.hash ===
          digest(ownerToken),
      "Unrecognized data format or mismatched owner key",
    );
  } else {
    const account = {
      kind: "owner",
      id: randomUUID(),
      role: "edit",
      name: validName(owner),
      hash: digest(ownerToken),
    };
    const seed = { format: 1, users: [account], invites: [], files: [] };
    for (const note of notes) addNote(seed, account, note, now());
    commit(seed);
  }
  // An explicit operator opt-in seeds the first policy only. Later desktop
  // choices survive restarts and cannot override the operator's write cap.
  const initialPolicy = {
    revision: 0,
    editorsAll: allEditors,
    agentsAll: allEditors,
    agentEdits: true,
  };
  const policy = (db) => db.sharing ?? initialPolicy;
  const agentWrites = (db) => allowAgentEdits && policy(db).agentEdits;
  const follows = (db, u) =>
    u.role === "edit" &&
    !u.selectedOnly &&
    (u.kind === "agent"
      ? u.followAll === true && policy(db).agentsAll
      : u.followAll !== false && policy(db).editorsAll);

  // Persist the first visible revision at the moment access starts. Rebuild
  // people first so a child grant can never outlive its parent's scope.
  function refreshScopes(db) {
    const live = db.files
      .map((f) => f.versions.at(-1))
      .filter((n) => n.text !== null);
    const parents = new Map();
    for (const u of db.users) {
      if (u.kind === "owner")
        parents.set(u.id, new Set(live.map((n) => n.path)));
    }
    for (const kind of ["friend", "agent"]) {
      for (const u of db.users.filter((u) => u.kind === kind)) {
        u.selected ??= u.scope;
        const previous = new Map(u.scope.map((s) => [s.path, s]));
        const selected = new Set(u.selected.map((s) => s.path));
        const parent = parents.get(u.parentId);
        const all = follows(db, u);
        u.scope = live
          .filter(
            (n) =>
              (all || selected.has(n.path)) &&
              (kind !== "agent" || parent?.has(n.path)),
          )
          .map((n) => previous.get(n.path) ?? { path: n.path, first: n.rev });
        if (kind === "friend")
          parents.set(u.id, new Set(u.scope.map((s) => s.path)));
      }
    }
  }
  if (!state.sharing && allEditors) {
    const migrated = structuredClone(state);
    migrated.sharing = initialPolicy;
    refreshScopes(migrated);
    commit(migrated);
  }
  const actions = new Set([
    "access",
    "reconcile",
    "join",
    "add",
    "invite",
    "grant",
    "revoke",
    "write",
    "undo",
  ]);
  const isOwner = (account) => account.kind === "owner";
  const paths = (db, user) =>
    isOwner(user) || (user.kind === "invite" && follows(db, user))
      ? db.files
          .filter((f) => f.versions.at(-1).text !== null)
          .map((f) => f.path)
      : user.scope.map((s) => s.path);
  const canEdit = (db, user) =>
    user.role === "edit" && (user.kind !== "agent" || agentWrites(db));
  const identity = (db, token) => {
    const hash = token && digest(token);
    const user = db.users.find((u) => u.hash === hash);
    requireThat(user, "Identity expired or revoked", 401);
    return user;
  };
  const member = (db, u) => ({
    id: u.id,
    kind: u.kind,
    name: u.name,
    role: canEdit(db, u) ? "edit" : "read",
    followsAll: follows(db, u),
    selectedOnly: u.selectedOnly === true,
    canRestrict:
      u.role === "edit" &&
      (u.kind === "friend"
        ? u.followAll !== false
        : u.kind === "agent" && u.followAll === true),
    paths: paths(db, u),
    expires: u.expires,
    parentId: u.parentId,
  });
  function view(db, user, vault) {
    if (vault) allowed(isOwner(user));
    const profile = member(db, user);
    const scope = new Set(profile.paths);
    const notes = db.files
      .filter((f) => vault || scope.has(f.path))
      .map((f) => f.versions.at(-1));
    // Only visible revisions contribute, so a private edit never wakes a guest.
    const cursor = digest(
      JSON.stringify([
        profile.id,
        profile.role,
        agentWrites(db),
        policy(db).revision,
        profile.followsAll,
        notes.map((n) => [n.path, n.rev]),
      ]),
    );
    return {
      ...profile,
      allowAgentEdits: agentWrites(db) && canEdit(db, user),
      editorsAll: policy(db).editorsAll,
      agentsAll: policy(db).agentsAll,
      notes,
      cursor,
    };
  }

  function waitForChange(auth, body, res) {
    requireThat(typeof body.cursor === "string", "Missing change cursor");
    const changed = () =>
      view(state, identity(state, auth), body.vault === true).cursor !==
      body.cursor;
    if (changed()) return true;
    requireThat(
      waiting.size < 256,
      "Too many live requests. Retry shortly.",
      503,
    );
    return new Promise((resolve, reject) => {
      function finish(done, err) {
        clearTimeout(timer);
        waiting.delete(wake);
        res.off("close", cancel);
        if (err) reject(err);
        else resolve(done);
      }
      const cancel = () => finish(false);
      const wake = () => {
        try {
          if (changed()) finish(true);
        } catch (err) {
          finish(false, err);
        }
      };
      const timer = setTimeout(cancel, 8000);
      res.once("close", cancel);
      waiting.add(wake);
    });
  }
  function execute(db, action, body, auth, time) {
    if (action === "preview" || action === "join") {
      const hash = typeof body.code === "string" && digest(body.code);
      const invite = db.invites.find(
        (i) => i.hash === hash && i.expires > time,
      );
      requireThat(invite, "Invitation expired, revoked or already used", 410);
      if (action === "preview")
        return {
          inviter: invite.inviter,
          followsAll: follows(db, invite),
          role: invite.role,
          paths: paths(db, invite),
          expires: invite.expires,
        };
      const token = secret();
      const id = randomUUID();
      db.users.push({
        id,
        kind: "friend",
        name: validName(body.name),
        hash: digest(token),
        role: invite.role,
        scope: invite.scope,
        followAll: invite.followAll === true,
      });
      db.invites = db.invites.filter((i) => i !== invite);
      return { token, id };
    }
    const user = identity(db, auth);
    const own = isOwner(user);
    const person = user.kind !== "agent";
    if (action === "policy") {
      allowed(own);
      const current = policy(db);
      if (Object.keys(body).length) {
        requireThat(
          body.revision === current.revision,
          "Sharing settings changed. Reopen them.",
          409,
        );
        const { editorsAll, agentsAll, agentEdits } = body;
        requireThat(
          [editorsAll, agentsAll, agentEdits].every(
            (v) => typeof v === "boolean",
          ),
          "Choose each setting.",
        );
        allowed(!agentEdits || allowAgentEdits);
        db.sharing = {
          editorsAll,
          agentsAll,
          agentEdits,
          revision: current.revision + 1,
        };
      }
      return {
        ...policy(db),
        agentEdits: agentWrites(db),
        agentCapable: allowAgentEdits,
      };
    }
    if (action === "access") {
      allowed(own);
      const u = db.users.find((u) => u.id === body.id);
      allowed(u && member(db, u).canRestrict);
      requireThat(typeof body.selectedOnly === "boolean");
      if (body.paths !== undefined) {
        requireThat(body.selectedOnly && Array.isArray(body.paths));
        const chosen = new Set(body.paths);
        const parent =
          u.kind === "agent" && db.users.find((p) => p.id === u.parentId);
        const permitted = parent ? paths(db, parent) : paths(db, user);
        for (const path of chosen) allowed(permitted.includes(path));
        const selected = db.files
          .filter((f) => chosen.has(f.path))
          .map((f) => ({ path: f.path, first: f.versions.at(-1).rev }));
        requireThat(
          selected.every((s) => body.revisions?.[s.path] === s.first),
          "Notes changed. Review access again.",
          409,
        );
        u.selected = selected;
      }
      u.selectedOnly = body.selectedOnly;
      return {};
    }
    if (action === "snapshot") return view(db, user, false);
    if (action === "vault") return view(db, user, true);
    if (action === "reconcile") {
      allowed(own);
      if (body.ownerId !== undefined)
        requireThat(body.ownerId === user.id, "Owner identity changed", 409);
      reconcile(db, user, body.changes, time);
      return view(db, user, true);
    }
    const scope = new Set(paths(db, user));
    if (action === "add") {
      allowed(own);
      return addNote(db, user, body, time);
    }
    if (action === "members" || action === "revoke") {
      allowed(person);
      const visible = db.users.filter(
        (u) => !isOwner(u) && (own || u.parentId === user.id),
      );
      if (own) visible.push(...db.invites.filter((i) => i.expires > time));
      if (action === "members") {
        const response = { members: visible.map((u) => member(db, u)) };
        if (own)
          response.choices = db.files
            .map((f) => f.versions.at(-1))
            .filter((n) => n.text !== null)
            .map((n) => ({ path: n.path, rev: n.rev }));
        return response;
      }
      allowed(visible.some((u) => u.id === body.id));
      db.users = db.users.filter(
        (u) => u.id !== body.id && u.parentId !== body.id,
      );
      db.invites = db.invites.filter((i) => i.id !== body.id);
      return {};
    }
    if (action === "invite" || action === "grant") {
      const invite = action === "invite";
      allowed(invite ? own : person);
      const role = body.role ?? "read";
      requireThat(["edit", "read"].includes(role), "Invalid role");
      if (role === "edit")
        allowed(canEdit(db, user) && (invite || agentWrites(db)));
      if (body.followAll === true) {
        allowed(
          role === "edit" &&
            (invite ? policy(db).editorsAll : policy(db).agentsAll),
        );
      }
      requireThat(
        Array.isArray(body.paths) &&
          (body.paths.length || body.followAll === true),
        "Select at least one note",
      );
      const selected = new Set(body.paths);
      for (const path of selected) allowed(scope.has(path));
      // A new identity cannot reach revisions from before the share.
      const grants = db.files
        .filter((f) => selected.has(f.path))
        .map((f) => ({ path: f.path, first: f.versions.at(-1).rev }));
      if (body.revisions) {
        requireThat(
          grants.every((g) => body.revisions[g.path] === g.first),
          "Selection changed. Review the current notes before sharing.",
          409,
        );
      }
      const token = secret();
      const id = randomUUID();
      const entry = {
        id,
        role,
        hash: digest(token),
        scope: grants,
        // Old clients sending selected-only grants on an already-wide server
        // cannot silently authorize future notes.
        followAll:
          body.followAll === true ||
          (invite && !policy(db).editorsAll && body.followAll === undefined),
        parentId: user.id,
      };
      if (invite) {
        const ttl = body.ttl ?? 86400;
        requireThat(
          Number.isSafeInteger(ttl) && ttl >= 1 && ttl <= 604800,
          "Use 1 second to 7 days",
        );
        const expires = time + ttl * 1000;
        db.invites.push({
          ...entry,
          kind: "invite",
          name: "Pending invitation",
          inviter: user.name,
          expires,
        });
        const base =
          external ??
          (tls ? "https://" : "http://") + "127.0.0.1:" + server.address().port;
        return { id, link: base + "/#invite=" + token, expires };
      }
      db.users.push({
        ...entry,
        kind: "agent",
        name: validName(body.name) + " (via " + user.name + ")",
      });
      return { token, id };
    }
    if (["history", "write", "undo"].includes(action)) {
      const { path, rev, targetRev } = body;
      const file = db.files.find((f) => f.path === path);
      allowed(scope.has(path) || (own && file && action === "history"));
      const { versions } = file;
      const first = own ? 1 : user.scope.find((s) => s.path === path).first;
      if (action === "history")
        return {
          versions: versions.slice(first - 1).filter((n) => n.text !== null),
        };
      allowed(canEdit(db, user));
      const current = versions.at(-1);
      if (rev !== current.rev)
        throw new Problem(409, "Revision changed", current);
      let text = body.text;
      if (action === "undo") {
        requireThat(
          Number.isSafeInteger(targetRev) &&
            targetRev >= first &&
            targetRev < rev,
          "Choose an earlier shared revision",
        );
        text = versions[targetRev - 1].text;
      }
      const note = revision(user, path, text, rev + 1, time);
      if (current.born) note.born = current.born;
      if (action === "undo") note.restoredFrom = targetRev;
      versions.push(note);
      return { note };
    }
    throw new Problem(404, "Unknown action");
  }
  const handle = async (req, res) => {
    res.setHeader("Content-Type", "application/json; charset=utf-8");
    res.setHeader("Cache-Control", "no-store");
    res.setHeader("X-Content-Type-Options", "nosniff");
    try {
      const action = /^\/api\/([a-z]+)$/.exec(req.url)?.[1];
      requireThat(req.method === "POST" && action, "POST an API action", 404);
      requireThat(
        /^application\/json\b/i.test(req.headers["content-type"] ?? ""),
        "Send JSON",
        415,
      );
      const chunks = [];
      let size = 0;
      for await (const chunk of req) {
        size += chunk.length;
        requireThat(size <= 16 * 1024 * 1024, "Request exceeds 16 MiB", 413);
        chunks.push(chunk);
      }
      let body;
      try {
        body = JSON.parse(Buffer.concat(chunks).toString("utf8"));
      } catch {}
      requireThat(
        body && typeof body === "object" && !Array.isArray(body),
        "Invalid JSON",
      );
      const auth = /^Bearer ([\w-]{43})$/.exec(
        req.headers.authorization ?? "",
      )?.[1];
      if (action === "wait") {
        const changed = await waitForChange(auth, body, res);
        if (!res.destroyed) res.end(JSON.stringify({ changed }));
        return;
      }
      const time = now();
      let next = state;
      if (
        actions.has(action) ||
        (action === "policy" && Object.keys(body).length)
      ) {
        if (action !== "join") identity(state, auth);
        next = structuredClone(state);
        next.invites = next.invites.filter((i) => i.expires > time);
      }
      const result = execute(next, action, body, auth, time);
      if (next !== state) {
        if (
          ["reconcile", "add", "join", "grant", "access", "policy"].includes(
            action,
          )
        )
          refreshScopes(next);
        commit(next);
      }
      res.end(JSON.stringify(result));
    } catch (e) {
      const error =
        e instanceof Problem
          ? e
          : new Problem(500, "Service unable to complete request");
      res.statusCode = error.status;
      res.end(JSON.stringify({ error: error.message, note: error.note }));
    }
  };
  const server = tls ? createHttpsServer(tls, handle) : createServer(handle);
  return { server, ownerToken };
}

if (import.meta.main) {
  const env = process.env;
  const port = Number(env.PORT || 4386);
  const cert = env.STRATANOTE_TLS_CERT;
  const key = env.STRATANOTE_TLS_KEY;
  requireThat(
    Boolean(cert) === Boolean(key),
    "Supply both TLS certificate and private key paths",
  );
  const { server } = createService({
    dir: env.STRATANOTE_DATA,
    origin: env.STRATANOTE_ORIGIN,
    owner: env.STRATANOTE_OWNER || "Owner",
    notes: env.STRATANOTE_IMPORT ? json(env.STRATANOTE_IMPORT) : [],
    allowAgentEdits: env.STRATANOTE_AGENT_EDITS === "1",
    allEditors: env.STRATANOTE_ALL_EDITORS === "1",
    tls: cert && { cert: readFileSync(cert), key: readFileSync(key) },
  });
  server.listen(
    port,
    env.STRATANOTE_CONTAINER === "1" ? "0.0.0.0" : "127.0.0.1",
    () => {
      console.log(
        "Stratanote sharing listening on port %d. Use the private owner.key for owner access.",
        server.address().port,
      );
    },
  );
}
