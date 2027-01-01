# Stratanote

A Windows Markdown workspace. Your notes stay in an ordinary folder as UTF-8 .md files. The editor, search and graph work without a server, account or connection. There is no advertising, telemetry or paid tier.

## Start

[Download Stratanote for Windows x64](https://github.com/Riqqqque/Stratanote/releases/latest) and run the setup EXE. To check for a newer release, open **Settings → Check for updates**. To install verified updates when you close the app, enable **Automatically update when I quit**. Both the first install and the upgrade from an unconfigured local preview require running setup once.

Run `Stratanote.exe` on Windows 11 x64. The desktop uses Rust, Win32, Direct2D and DirectWrite. If Windows reports a missing VCRUNTIME140.dll, install the [Microsoft Visual C++ v14 x64 runtime](https://learn.microsoft.com/en-us/cpp/windows/latest-supported-vc-redist?view=msvc-170). It runs without a browser runtime or Node. Extract the entire portable ZIP and keep the fonts, sharing and licenses folders beside the executable. The Windows setup package installs for the current user. Click **New note** above **Quick switcher** on the far left or press **Ctrl+N** and start typing. The button stays visible when you collapse the file pane. The first note goes into a new Stratanote folder in Documents. If that name is taken, the app picks a fresh numbered folder. You can also choose **Open folder** or **Open example vault**. The example lives in its own local app data folder and never populates a personal vault. The last folder reopens on startup.

## Button animations

Hover over a button to see it lift and settle. Turn off **Settings → Hover animations** for static controls. This preference is saved in Stratanote and works independently of Windows animation settings.

## Keep projects separate

Click **Projects** at the top left or press **Ctrl+Shift+P**. Choose **New private project**, enter a name and press **Enter**. Start typing in the blank note. Repeat for each project. Use **Projects** to switch back by name or open an existing folder. Each project has its own search, graph and folder sync settings.

New projects live in separate folders under `Documents\Stratanote Projects`. Stratanote sync starts off and invitations to other notes grant no access. A subfolder inside a synced notebook can sync with its parent. Use a separate project for private work. Back up local projects separately, including their attachments. Windows folder permissions and other services such as OneDrive still apply.

## Connect notes and add photos

- In a note, click **Link** or press **Ctrl+K**. Search by name or path. Select text first to use it as the label. In a local notebook you can also type a new name and choose **Create and link**.
- Open **Graph view** with **Ctrl+G**. Right-click empty space, choose **Create note here**, type a name and press **Enter**. The dot is a Markdown note you can link immediately. Creating a dot reveals the global graph so a filter cannot hide it. Dots you place or drag keep their positions when you reopen the project. Stratanote saves these positions and your global pan and zoom on this PC, separately for each project. **Fit graph** reframes the view without moving pinned dots.
- Turn on **Link notes**, then click two dots or drag between them. Keep making connections until you click **Linking** again or press **Esc**. You can also right-click a dot and choose **Link from here**, then click the destination. Each connection adds a wiki link at the end of the first note. Open that note and use **Ctrl+Z** to undo the edit.
- Right-click a dot to open it beside the graph. Right-click notes in the sidebar, search results, backlinks and tabs for actions on that note. Right-click folders to create a note inside them, or right-click in the editor for text and insertion commands. Actions depend on your permissions.
- Choose **New note** in the graph or double-click empty space to start writing beside the graph. The label button switches between automatic, more labels and focused labels.
- Drop up to 16 image files from File Explorer into the note, click **Photo** or paste a screenshot with **Ctrl+V**. Import PNG, JPEG, WebP or BMP files up to 24 MiB. Stratanote keeps the original untouched and adds a copy up to 960 pixels on its longest side and 512 KiB. Camera metadata is stripped. Large photos may lose detail.

- In live preview, drag a photo left or right in the writing column and up or down between lines. Drop below the last line to add space. Press **Esc** to cancel or **Ctrl+Z** to undo. Switch modes with **Ctrl+E**. Each image occupies its own Markdown line. Version 0.1.4 and later read the horizontal position from an optional image title such as `"stratanote-x:5000"`.

Local notebooks store imported copies under `Attachments`. Keep that folder when moving or backing up the notebook. Markdown-only backups and folder sync skip separate files. Photos inserted after connecting sync or while editing shared notes are embedded in Markdown so they travel with the note. Sharing a local note embeds its imported photos in the Markdown after confirmation. If connecting an existing local folder, reinsert earlier photos after connecting to make them available on other devices. Use version 0.1.3 or later to preview photos. Source mode shows embedded image data as a single selectable item.

Choose **Share** on a note to invite a friend. For a connected vault, the app checks the saved server revision first. For a private project, **Share and keep in sync** connects only that note to your server. Keep editing the original while the project is open. If you shared a separate copy with an older version, enter its existing server name and compare the two versions before reconnecting. Your friend keeps their existing access. For selected notes, check **Allow edits** to let your friend write. If you choose **Invite editor to all notes**, that person also gets every future server note. Share the one-use invitation privately. See [Shared notes](sharing/README.md) for setup and access controls.

The insertion caret blinks for five cycles, then stays visible until you type, click or refocus the window. Once the graph settles and local saves finish, the workspace waits for input. Connected sync, sharing, indexing and update checks can still do background work.

Charcoal is the default theme. Use the gear or **Ctrl+,** to switch between Charcoal, Midnight and Paper. Updates preserve your saved choice. The bundled Inter typeface works offline. Change the width of the file pane or split by dragging its divider. Hover over a note to expose its actions. Right-click also opens them.

| Shortcut | Action |
| --- | --- |
| Ctrl+Shift+P | Create or switch projects. |
| Ctrl+N | Open a blank note and type immediately. Use F2 to name it later. |
| Ctrl+Shift+N | Enter a name or a path such as Research/Map before creating a local note. |
| Ctrl+O | Find a note by name or path. Use arrows and Enter. |
| Ctrl+Shift+F | Search filenames and full text for all entered words. |
| Ctrl+K | Link a note or create a linked note. |
| Ctrl+Shift+I | Add a photo. |
| Ctrl+E | Toggle Markdown source and live formatting. |
| Ctrl+B, Ctrl+I | Bold, italic |
| Ctrl+Z, Ctrl+Y | Undo, redo |
| Ctrl+Enter | Follow the wiki link under the cursor. Shift-click to edit a link. |
| Ctrl+G, Ctrl+Shift+G | Toggle the graph tab or a resizable graph split. |
| Ctrl+Alt+B | Toggle linked mentions. |
| F2 | Rename or move the current note using a vault-relative path. |
| Ctrl+Delete | Confirm moving the current note to Trash. |
| Ctrl+S, F5 | Save immediately or save and rescan. |
| Ctrl+W | Close the active tab. |

Start a link with [[ and accept a suggestion with Tab or Enter. Use [[Places/Ridge|the trail]], [[/Ridge]] for a root note or [[../Ridge]] relative to the current folder. Simple alias lists in frontmatter also resolve. Ambiguous links offer a choice and are left out of the graph until qualified. An unresolved local link creates a note when followed. Heading fragments are retained on rename. Link indexing covers wiki links, not ordinary Markdown web links. Live formatting handles common headings, emphasis, tasks, lists, quotes and code. HTML and remote resources are not rendered.

In the graph, select Local for one hop, filter paths, drag the background to pan, scroll to zoom or drag nodes to pin them. Hover a node to highlight its neighbors and click to open. On the focused canvas use arrows, +/-, Home, [ and ] and Enter.

For large folders the title list and a writable note can appear while the rest of the text is being indexed. The status bar reports progress. You can switch notes and search filenames immediately. Full-text results, link resolution, graph views, renames and synchronization need the complete index. If there are pending crash drafts, recovery takes priority before editing.

## Saving and recovery

A background writer journals local edits in the Windows profile. Markdown files are saved after 320 ms of inactivity, on blur and before normal close. A stale write is refused. Use **Keep drafts as copies** to save separate recovered files and reload the disk versions. Stratanote watches the open local project for Markdown changes, including edits from MCP, while you work. Unsaved drafts stay protected. Switch projects with **Ctrl+Shift+P** to view a different notebook. Refocusing the window or pressing **F5** also rescans the folder. The index is rebuilt in memory. Use one app instance per folder.

The Trash button restores removed notes to their original paths. Move aside any occupying file first. Hidden .stratanote/trash holds removed notes and displaced rename sources. Before a multi-file change, Stratanote records the expected versions in the Windows profile. On reopening the same folder it keeps a complete change or rolls back a partial one. If another program changed a file, Stratanote preserves the external edit and identifies the recovery record to review. This plaintext journal requires the original Windows profile and folder path. Drafts and cached shared notes are plaintext in the Windows profile. A sudden power loss can interrupt an in-flight draft write. Keep independent backups.

### Switching from a WebView preview

Resolve any outstanding conflicts and save your local drafts in the old app. Synchronize or copy pending shared edits before closing it. The native app opens the same Markdown folders, recognizes the old last-folder selection and uses the same Trash format. It leaves the old WebView profile intact. Preferences, unsent browser drafts, shared sign-ins and vault sync approvals do not transfer automatically. Reconnect only after reviewing the selected vault and server. Avoid running both versions against one folder.

Hidden files, linked directories, non-UTF-8 files and non-Markdown attachments are excluded. Case-only renames are rejected. Mixed line endings normalize on editing. A file that changes at the instant Windows replaces it can leave the displaced version in Trash. Review any warning before continuing.

## Optional connections

For your own devices, open **Settings → Vault sync**. [Review a private server and enable sync](sharing/VAULT-SYNC.md) only if you want all eligible Markdown in this folder to go to that server. The second device can start from an empty folder. Simultaneous changes and deletions can require your decision.

[Shared notes](sharing/README.md) run in a separate workspace with invitations, scoped access, attribution, history and conflict review. Open **Settings → Sharing & MCP agents** to manage access. **[Connect MCP agent](sharing/MCP.md)** creates a protected Windows connection for one client. Choose selected notes or authorize editing across all current and future notes you can access. The owner controls these options in **Sharing permissions**. Unconnected local folders stay private. For local notebook management, the native [Windows MCP mode](sharing/MCP.md#local-windows-notebooks) supports separate read, edit and management permissions per folder. Only the optional server and legacy bridge require Node 24. No service starts with the app. Grant only the access needed. A shared note includes everything typed into its contents. Check it before sharing.

Use **Settings → Backups and export** to make an [encrypted incremental backup](backup/README.md) or restore to a separate, empty folder. Choose a dedicated local or mirrored folder, Google Drive API or WebDAV. The native backup worker starts on demand. Keep the passphrase separately. Use **Version history → Verify** to check a whole version. Private GitHub export is a separate, plaintext snapshot. A local save, successful synchronization and the last backup time describe independent events.

[Windows updates](UPDATES.md) use a signed release channel. Automatic checks and installation on quit require opt-in. Development builds without a distributor key and channel show that updates are unavailable.

## Build and check

Use Windows x64, stable Rust MSVC, Visual Studio C++ Build Tools, the Windows SDK, Node 24 and npm. Run these commands from the project root.

```powershell
npm ci
npm run desktop
cargo test --release --locked --manifest-path native/Cargo.toml -j 2 -- --test-threads=1
cargo test --release --locked --manifest-path native/Cargo.toml -j 2 -- --ignored --exact archive::tests::legacy_round_trip --test-threads=1
powershell -NoProfile -ExecutionPolicy Bypass -File tests/native-desktop.ps1
npm test
node --test --test-concurrency=1 "sharing/*.test.mjs" "backup/*.test.mjs"
```

Run `native/target/stage/Stratanote.exe`. The build regenerates the Windows cloud icon from `src-tauri/icons/mark.svg`, prepares icon masks, checks the font and collects third-party licenses. The native editor, graph, and backup tools run in the desktop process. The optional MCP bridge and self-hosted server run separately.

### Desktop checks

The desktop test runs offscreen with isolated folders under `artifacts` and deliberately terminates one test instance to check recovery. The test prints its scratch path. After reviewing results remove only that run's temporary data. Never set `STRATANOTE_TEST_VAULT` to a real folder or start test builds with a personal profile.

For rendering checks run `powershell -NoProfile -ExecutionPolicy Bypass -File tests/measure-native.ps1 -ScreenshotsOnly`. The complete benchmark accepts `-OldExe` for a previously built WebView comparison and uses fresh synthetic vaults. Start with an empty `artifacts/native/run`. The former implementation remains available via `npm run desktop:webview` for regression comparisons. It is excluded from the native package.

See [Windows updates](UPDATES.md) for packaging, signing and upgrade checks.

For a matched native comparison, first run `node tests/native-fixtures.mjs` with an empty `artifacts/native/run`. Pass two fixture-aware executables to `powershell -NoProfile -ExecutionPolicy Bypass -File tests/idle-native.ps1 -Before <old.exe> -After <new.exe> -Cases "editor,background,bench1000,bench10000" -Output <new.csv>`. The test runs offscreen, simulates focus and records process CPU time, cycle deltas, working set and private commit. Use `-ResponseOnly -Repeats 3` for alternating timing runs and `-Capture` for screenshots. Remove only the generated fixture tree after the runs. CPU percentages cover the sampling interval. A zero CPU time delta alone can miss small amounts of work.
