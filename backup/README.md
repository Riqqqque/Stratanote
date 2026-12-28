# Backups and export

The native backup and export tools work on demand. Open **Backups and export** with the local Markdown folder you want to protect. The archive includes all readable notes in that folder. Attachments, hidden files, Trash, unsaved recovery drafts, application settings, sharing credentials and server history are outside its scope.

## First backup

1. Pick **Folder or Google Drive for desktop** and choose a new, empty directory outside your vault. Use a separate destination for each vault and only one writer per destination.
2. Enter a strong, unique backup passphrase of at least 12 characters. Store it separately in a password manager. There is no reset or recovery key.
3. Select **Back up now**. New encrypted objects are read back after upload. Later runs reuse unchanged content and add a new version manifest that records the names, moves and deletions in the current snapshot.
4. Open **Version history** and choose **Verify** on the new version. This reads and authenticates every referenced object, including ones reused from older versions.
5. Test **Restore** into a different empty folder. The app validates the recovered Markdown and checks the files after writing. Open the restored folder and inspect your notes before relying on the backup. A failed restore may leave partial files in the new folder. Keep the archive and repeat with a fresh destination.

Backups run on request. A local save, a successful sync and a verified backup are different events. Use **Verify** again after moving an archive or recovering it from remote storage. Keep every archive file together. Objects may be shared across multiple versions. Deleting individual files can break older or newer snapshots. The desktop worker uses the credentials you supply for the selected operation. Keep credentials out of URLs and command arguments.

## Google Drive

The simplest setup is an ordinary local NTFS folder already **mirrored** by Google Drive for desktop. Streaming drives, cloud placeholders, junctions and filesystems without hard-link support can fail the folder checks. If this happens, use a regular local folder or the direct API option. After a folder backup, check the Drive client for completed uploads. Stratanote can verify the local folder while remote synchronization is still pending. For a full recovery exercise, download a complete copy to a second regular folder and verify that copy. See [Google’s guide to mirroring and streaming](https://support.google.com/drive/answer/13401938).

For direct uploads, choose **Google Drive API**, an existing dedicated folder in My Drive and a current OAuth access token. Enter the folder ID alone. Use an authorization client you trust with [access to that folder and its archive files](https://developers.google.com/workspace/drive/api/guides/api-specific-auth). Prefer the narrow `drive.file` scope with a folder created by or explicitly shared with that application. A pasted folder ID alone does not grant access. Use the same authorization client and account for future runs. Never use a service-account key or refresh token in the access-token field.

The provider [lists the selected folder](https://developers.google.com/workspace/drive/api/reference/rest/v3/files/list), uses [reserved IDs](https://developers.google.com/workspace/drive/api/guides/create-file) and [resumable upload sessions](https://developers.google.com/workspace/drive/api/guides/manage-uploads) and downloads each newly written object for comparison. It retries transient errors. If the token expires, renew it outside Stratanote and rerun the operation. This version does not handle OAuth sign-in or token refresh. Drive allows duplicate names. Concurrent writers can create ambiguous archives, which the app refuses to load.

## WebDAV

Choose **WebDAV**, enter the final HTTPS URL of an existing dedicated collection, and supply your username and provider-issued app password. The server needs trusted TLS, Basic authentication, [Depth 1 PROPFIND](https://www.rfc-editor.org/rfc/rfc4918#section-9.1), GET and [conditional PUT](https://www.rfc-editor.org/rfc/rfc9110#section-13.1.2). The client expects HTTP 201 for creation and 412 for an existing object. Redirects and embedded URL credentials are refused. Test with a small, non-sensitive vault before relying on a new server.

## Private GitHub Markdown export

**This sends plaintext filenames and note text.** Repository readers, integrations, workflows and other authorized services can access them. Use a dedicated, initialized private GitHub repository with no untrusted workflows. Review the entire local vault, repository permissions and automation before selecting this option. Keep the repository private throughout and after the export. Repository visibility can change independently of Stratanote.

Enter `owner/repository` and a fine-grained token scoped to that repository with write access to Contents. Confirm the plaintext warning and select **Export Markdown**. The provider checks repository visibility, creates a [tree](https://docs.github.com/en/rest/git/trees#create-a-tree) and a [root commit](https://docs.github.com/en/rest/git/commits#create-a-commit), checks visibility again and creates a [new branch](https://docs.github.com/en/rest/git/refs#create-a-reference). Each export has a fresh `stratanote/<snapshot>` branch and a `Stratanote/<snapshot>/` folder. No existing branch is changed. An empty repository needs its first commit before GitHub will accept new branches. GitHub can reject oversized requests or commits under repository rules. Check the repository after an interrupted export before repeating it. Uploaded Git objects can remain even if branch creation failed. Exported notes do not appear in encrypted version history.

## Local verification

Run `node --test --test-concurrency=1 backup/archive.test.mjs backup/providers.test.mjs` with Node 24. The provider tests use simulated HTTP responses and synthetic notes. They do not connect to a personal account or confirm a particular live service configuration.
