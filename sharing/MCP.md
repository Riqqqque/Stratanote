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

1. Join shared notes once, then open **Settings → Sharing & MCP agents → Connect MCP agent**. Give the client a name.
2. Choose **Connect editing agent to all notes** to follow your current and future shared notes. Or check specific notes, optionally check **Allow edits**, then choose **Create agent configuration**. If editing is missing, ask the owner to check your editor role and **Sharing permissions**.
3. Select **Copy** and paste the setup into Stratacode on the same Windows account. For another MCP host, use the command and arguments from the JSON. Keep other MCP entries when adding it. The app stores a distinct agent credential under Windows data protection. The copied setup contains a local executable path and grant ID. It needs neither Node.js nor a token field.
4. Start a new client session if necessary. Check that `list_notes` returns the expected notes. **Manage access → Show MCP setup** displays the setup again on that device. Use this after an upgrade to point the client at the newer helper. Give separate connections distinct names.
5. To disconnect, revoke the grant under **Manage access** and remove its client entry. Revocation blocks future access. It cannot remove information already received. Use separate grants on other devices.

Existing Node 24 clients using `sharing/mcp.mjs`, `STRATANOTE_ENDPOINT` and `STRATANOTE_AGENT_TOKEN` can keep using them. Keep legacy credentials out of chat and source control. Never give a client an owner key, invitation or personal sign-in.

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
