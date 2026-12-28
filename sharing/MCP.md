# Connect a local MCP client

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
