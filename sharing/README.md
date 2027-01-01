# Shared notes

The desktop editor works without this service. Use the service only for notes you explicitly want other people or tools to see. For your own devices, [Vault sync](VAULT-SYNC.md) can explicitly connect an entire folder to the owner's private workspace. For friends, **Shared notes** presents only the notes granted to their identity. It never scans your local vault, follows file paths, fetches attachments or reads linked notes from disk.

## Start a private instance

Run one server per data directory. Use a private directory outside your notes, project and web root. It holds the owner's key, all shared content, invitation and identity records, and revision history. The server needs Node 24.2 or later and no npm packages. From the project root in PowerShell run

```powershell
$env:STRATANOTE_DATA = Join-Path $HOME 'Stratanote-private'
$env:STRATANOTE_OWNER = 'Sam'
node sharing/server.mjs
```

The default listener is http://127.0.0.1:4386. The first start creates `owner.key` in that directory. Enter that key only in the owner's desktop connection to the trusted instance. Never put it in chat, a friend invite or an agent configuration. Restrict the directory to the account running the service. The server stores plain Markdown content and all revisions in `state.json`. It stores only hashes of friend credentials, agent credentials and invitation codes.

To use Compose instead, precreate the directory and grant the container's node user (UID 1000) read and write access. With the same environment variables run `docker compose -f sharing/compose.yaml up`. The host port is bound to loopback. The container's listener is reachable by other containers on its Compose network. Keep that network private. Never run both variants against the same directory.

The owner can add notes in the desktop app. Alternatively, on the **first start** of the Node variant only, set `STRATANOTE_IMPORT` to a UTF-8 JSON file containing an explicit selection such as `[{"path":"Team/Ideas.md","text":"# Ideas"}]`. Remove the variable after importing. Nothing tracks the source file after import.

## Invite a friend

For clients outside this computer, the operator must supply a trusted HTTPS endpoint. Configure a TLS reverse proxy to forward only POST requests under `/api/` to the loopback listener. Set `STRATANOTE_ORIGIN` to the external HTTPS origin before starting the process. A custom hostname, provider-issued HTTPS address, or IP address with a valid trusted IP certificate works. Use the root origin for compatibility with older clients. As of 0.1.2, you can also use the exact prefix `/stratanote` with a proxy that strips this prefix before forwarding `/api/` requests. Serve the invitation page without scripts, trackers or redirects. Keep the backend port private, disable request-body and authorization logging, and apply request throttling at the proxy. For local testing leave the origin unset. Loopback invites are usable only on the same computer.

The standalone server can also terminate TLS. Set both `STRATANOTE_TLS_CERT` and `STRATANOTE_TLS_KEY` to certificate chain and private key file paths and set `STRATANOTE_ORIGIN` to the matching HTTPS origin. Keep private keys outside the project and the shared data directory. Direct TLS keeps the same loopback listener. A remote site still needs an operator-managed route to the service. Configure the proxy to permit long-poll requests lasting at least eight seconds. Do not put an owner key in a URL.

1. Connect as owner. Choose **New note** to start writing on the server, or **Share** on a local note to keep it synchronized in its original project. For an owner-synced folder, connect Shared notes to the same account and return to the local folder. **Share** checks that the saved revision matches the current server note before offering access. Select the exact note paths to share, the person's role and an expiration. Send the generated link privately. Anyone holding it can claim it until first use, revocation or expiry. Expiration ranges from one second to seven days.
2. Your friend selects **Join shared notes**, pastes the complete link or selects **Scan QR image** for an invitation screenshot, then verifies the endpoint, inviter, note list and access before joining. The server origin travels in the link. A name is a display label supplied by the participant. Verify identities through a trusted channel.
3. Selected-note invitations exclude future notes. **Invite editor to all notes** includes current and future server notes. Newly granted notes start at the revision visible when access begins. **The entire text of every selected note is shared**, including references, filenames or sensitive details typed into that text. Review the contents first.
4. The owner can cancel pending invitations or revoke a person and all their agent identities. Revocation blocks future requests. Previously downloaded copies, manually saved text and disconnected clients cannot be remotely erased.

## Agent access and edits

See [MCP client setup](./MCP.md) for the local stdio bridge and configuration details.

Agent writes start disabled. Set `STRATANOTE_AGENT_EDITS=1` on the server and restart it to let the owner enable writes. A read-only friend cannot authorize an editing agent.

From 0.1.8, open **Settings → Sharing & MCP agents → Sharing permissions** as the owner. Save changes to apply them on this server, including to connected clients.

- **Editors can follow all server notes** extends existing pre-0.1.8 editors to every current and future server note. For new invitations choose **Invite editor to all notes** or select specific notes. Explicitly limited invitations and readers stay limited.
- **Allow agents with edit grants to write** controls writes for all editing agents. Turning it off leaves read access. Revoke a grant to remove access entirely.
- **Agents can follow their editor’s notes** lets each editor authorize a client to follow all their notes. A client never gets more than its editor. Existing selected-note agents keep their original limits.
- **Manage individual access** lets the owner restrict a following editor or agent to checked notes, restore eligibility, or revoke access. Reducing an editor’s scope also reduces access for their agents. A person can revoke their own agents.

Turning off automatic access returns eligible grants to their saved selections, which may be empty. Turning it back on restores eligibility. All-note access includes new uploads, restored notes and renamed paths. Review sensitive content before enabling this option. Folders outside sync are unaffected.

For an intentional migration, `STRATANOTE_ALL_EDITORS=1` seeds both all-note settings once if the server has no saved policy. Leave it unset for selected-note defaults. Saved settings survive restarts. Update the server before desktop clients. Before downgrading, disable both all-note settings and revoke grants you no longer want. Older servers only understand the last effective note lists and the operator write setting.

Every accepted edit has a per-note revision, author label, stable author ID, author kind and server timestamp. Both people and tools must supply the current revision. A stale write returns HTTP 409 with the current shared version. Read it and reconcile before retrying. Restoring an earlier accessible revision appends a new attributed revision. No history is removed.

## Editing together

From 0.1.7, **Share and keep in sync** connects the selected note in a local project. Keep writing in the same editor. The recipient can keep Shared notes open. Local renames in the app preserve the server name and the invitation. Trashing the original disconnects it and leaves the shared version available. Revoke access separately to stop sharing. Connections follow file paths, so use the app to move or remove linked notes and avoid replacing their files with unrelated content.

If you shared a copy with an older release, choose **Share** on the original and enter the existing shared name. Review the two versions before choosing **Reconnect and sync my note**. Your local version becomes the next revision and the other version remains in history. No one needs to join again. Stratanote cannot infer a pairing from an old invitation alone.

Open shared workspaces receive scoped change notifications. A write carries its source revision. After losing connectivity, a client retries from its local outbox. Separate line replacements can merge automatically. Overlapping or ambiguous changes stay in **Shared notes** for review. Review or copy a draft before discarding it. Removing a note also invalidates affected grants. Recovery of an unsubmitted draft for a removed note is available while the identity remains authorized. A revoked session clears its shared cache and drafts when revocation is detected.

This is revision-based collaboration. The editor has no remote cursors or per-character presence. The server retains full text, including prior revisions, independently of the local Trash. [Encrypted backups](../backup/README.md) cover the connected local Markdown folder only. Back up the server's access records and revision history separately.

## Operational limits

This is designed for small private groups. It keeps the workspace in memory, sends scoped snapshots, and rewrites the complete state atomically on each mutation. History retains every saved version. Allow space for the state and a temporary replacement on the same volume. The request body limit is 16 MiB. There is no distributed locking, automated retention, end-to-end encryption or automatic offsite backup. Stop the service before copying the entire private directory for backup. Restoring an older copy can also restore older permissions and previously used invitations. Review and revoke those before reconnecting clients.
