# Sync a private Markdown vault

The editor works offline. Vault sync is optional and starts only after you connect an ordinary local folder. Choose **Share** in the editor to sync only selected notes. In that mode **Vault sync** lists the exact connections and offers pause, resume, conflict review and disconnect. Disconnecting preserves the files and existing server access. Whole-folder sync needs a separate confirmation.

## Connect as owner

1. Run one [private server](README.md) per logical vault. Use a fresh, private data directory and a separate account key for each unrelated vault. The server stores plaintext note contents and revision history. Use HTTPS with a trusted certificate for remote access.
2. Open the local folder in Stratanote. Press Ctrl+, and choose **Vault sync**. Supply the server origin and its owner key. Use this key only on your own devices. Friends use invitations and agents use individual grants.
3. Select **Review vault**. This sends the owner credential to the selected server and retrieves its note list and contents. No local files are uploaded during review. Check the server address, local folder, changes and grants. Use **Back** or close the dialog to cancel.
4. **Enable two-way sync** authorizes ongoing synchronization of all current and future eligible Markdown notes in the folder. Local files go to the owner workspace. Editors and agents with all-note access receive new uploads automatically. Existing server grants continue to apply to matching paths, including their future revisions. Do not reuse previously shared paths for sensitive content.
5. To add a device, select a separate empty local folder there and connect to the same server as owner. A nonempty folder merges into the same vault and uploads its own notes.

The client remembers this choice separately per local folder in the current Windows profile. Windows protects the owner key together with the endpoint, owner identity and folder via DPAPI. The local baseline contains relative paths, last acknowledged revisions and SHA-256 content fingerprints. It does not store a second copy of the note text. Always keep independent, tested backups.

## Changes and conflicts

- Changes sync while the connected folder is open. The server notifies open clients of changes through long polling. Local edits wake sync after a short delay. Saved changes from external programs also wake sync. F5 is available for a manual rescan.
- When offline, keep editing the local files. The next successful sync distinguishes changes made on just one side from competing edits since the last common version. Simultaneous changes to the same text converge. Different changes to the same note require review. Open **Vault sync**, compare both versions and choose a side. Using server text preserves your local edit as a separate note. The copy stays local in selected-note mode and also syncs in whole-folder mode. Sending local text adds a server revision.
- Deletions require review before propagating in either direction. Local removals use Trash. Removing a server note revokes its grants and cancels affected pending invitations. Restoring a path does not reinstate selected-note grants. A rename appears as a new note and a deletion to review. Reauthorize the new path for selected-note grants. All-note followers see new and restored paths from the new revision onward.
- **Pause sync** stops further sync requests for this folder, preserving the baseline. **Resume sync** reconciles accumulated changes. **Disconnect** forgets the connection and its baseline. Neither action erases files, revokes grants or cancels a request already accepted by the server.
- If the owner identity differs, the server has lost previously synchronized revisions, or filename capitalization conflicts, resolve that issue first. Do not disconnect and reconnect blindly. Save both copies independently and review the next connection as a fresh merge.

## Boundaries

Only normal, supported UTF-8 Markdown files participate. Attachments, hidden files and linked folders are excluded. The server limits a request to 16 MiB including JSON encoding. Sync splits large sets into batches. A single oversized note must be reduced before upload. A batch is atomic on the server. Local and remote commits are independent, so an interruption can leave one side ahead until the next reconciliation. Idle long polls do not download unchanged note bodies. A change may require a full snapshot. Shared workspaces and local vault sync never run in the same view.
