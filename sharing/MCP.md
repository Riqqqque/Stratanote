# Connect a local MCP client

## Local Windows notebooks

The native Windows build from 0.1.6 supports a separate stdio mode. Use the full path to the native executable as the command, with two arguments, `--mcp` and the absolute path to a private UTF-8 JSON policy. Keep the policy outside the notebook, repository and shared folders. Each client process runs under your Windows account. Nothing listens on a network port. Starting the server and listing projects only read grant metadata.

```json
{
  "projects": [
    { "id": "reference", "root": "C:\\Notes\\Reference", "access": "read" },
    { "id": "writing", "root": "C:\\Notes\\Writing", "access": "edit" }
  ]
}
```

Choose independent, non-overlapping notebook folders. A grant includes the entire Markdown tree under its root, including subfolders, visible history and trash. Use dedicated projects for private notes. Specify one of these access levels for each project.

- **read** allows listing and searching notes and folders, reading Markdown, backlinks, graph data, the trash list and saved versions.
- **edit** adds creation, edits, wiki links, moves, recoverable deletion, restore, undo, folder creation and empty-folder removal. Agents can also pin or unpin dots and change graph framing.
- **manage** with **"sharing": true** additionally allows listing members, inviting a friend to a single synchronized note and revoking grants via the active owner connection. Sharing is off when omitted. Enabling sharing also allows checking sync status. Invitations require the exact local and remote note contents to match. The one-day link replaces the Windows clipboard contents. The tool returns metadata only and never sends the link. Keep approvals enabled for destructive and sharing actions.

A global client configuration gives every session using it the same authority. Use distinct policy files to separate clients. An MCP policy limits calls through this interface only. It cannot restrict an agent that already has separate Windows filesystem access. Edit or remove a project entry to change access. Each call checks the current policy. Restart the client session to refresh its advertised tool list.

Start with `list_projects`, then `list_notes` and `read_note`. Use exact relative Markdown paths with forward slashes. Reuse the returned `rev` when editing. On a conflict, read and merge before retrying. A move rewrites resolved wiki links through the desktop index. Local history stores distinct earlier contents per path under Windows account protection. It is separate from server history and backup. Moving a note leaves earlier versions under its old path. Trash restoration never overwrites another file.

Local edits use the desktop storage and recovery code and may sync through an existing desktop connection. A local write alone does not confirm synchronization or backup. Refocus the app or press F5 to refresh after external changes. Graph positions require a desktop version with saved layout support. The tools operate on notebooks and sharing, without general UI automation, unrestricted filesystem commands, server configuration or account keys.

Run `npm run desktop` and then `node --test --test-concurrency=1 tests/native-mcp.mjs` on Windows for isolated native bridge checks.

## Shared notes with a dedicated agent identity

The optional bridge runs as a child process of your MCP client. It speaks JSON-RPC over standard input and output, opens no listening port and reads no vault files. It contacts only the configured [sharing service](README.md). Each tool request obtains fresh data from the service. An offline bridge cannot read, queue or commit notes.

## Set up one grant per client

1. Use a current Node.js 24 release and keep `sharing/mcp.mjs` in a stable location. It uses only Node's built-in modules.
2. Open your shared workspace in Stratanote and select **Connect AI agent**. Give the client a recognizable name and select only the notes it needs. Start with **Read only**. Editing also requires edit access for your account and the server operator's agent edit setting.
3. Select **Create agent configuration**. The app fills in the local path to `sharing/mcp.mjs`. Update it if you later move the portable folder. Merge the entry into your client's private MCP configuration. If your client uses a different format, use the same executable, argument and environment variables shown below.

| Setting | Value |
| --- | --- |
| Command | `node` or the full path to Node |
| First argument | Full path to `sharing/mcp.mjs` |
| `STRATANOTE_ENDPOINT` | Trusted HTTPS origin from your shared workspace. Loopback HTTP is accepted for local testing. |
| `STRATANOTE_AGENT_TOKEN` | The private agent grant from step 3 |

4. Protect this configuration like a password. Use the client's secret storage where available. Keep it out of chat, source control and shared settings. Never give the client an owner's key, a personal login or an invitation. Start a new client session and check that `list_notes` returns exactly your selection.
5. To disconnect a client, choose **Manage access** and revoke its grant. Remove its configuration. To change scope, revoke the old grant and issue a new one. Revocation prevents future service access. It cannot erase information a client has already received.

Only give access to a client and model provider you trust with the entire selected text and visible history. Note contents can include instructions from other people. Treat them as data and enable client approval prompts before writes. The bridge checks grants and revision numbers. It cannot enforce a human approval prompt inside a third-party client.

## Editing and recovery

| Tool | Input and result |
| --- | --- |
| `list_notes` | Optional `query` matches granted paths and text. Returns metadata. |
| `read_note` | Supply an exact `path` including `.md` to obtain the text and current `rev`. |
| `history` | Supply `path` to see visible revisions and authors starting at grant creation. |
| `write_note` | Supply `path`, current `rev` and the full replacement Markdown in `text`. |
| `undo_note` | Supply `path`, current `rev` and an earlier visible `targetRev`. This adds a new revision. |

The last two tools appear only for effective edit grants. On a stale write, read the latest text and merge your changes with it before submitting the new revision number. After a timeout, read the note and its history to check whether the write succeeded. The bridge never blindly retries writes.

## Local check

Run `node --test --test-concurrency=1 sharing/collaboration.test.mjs` from the project root. The test starts a temporary loopback service, simulates human clients through its JSON API and drives separate Node bridge processes through MCP initialization and tool calls. It checks simultaneous writes, stale edits, recovery, restart, attribution, invite rules, scoped access and revocation. It does not exercise an external MCP host, a production HTTPS endpoint or physical devices.

The bridge implements the [MCP initialization handshake](https://modelcontextprotocol.io/specification/2025-11-25/basic/lifecycle), [stdio transport](https://modelcontextprotocol.io/specification/2025-11-25/basic/transports) and [tools](https://modelcontextprotocol.io/specification/2025-11-25/server/tools). It offers no filesystem, shell, invitation or grant-management tools.
