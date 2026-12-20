# Workspace OS: status

Against `Nexdra_Workspace_OS_Engineering_Specification_v1.11.md`. Audit and reuse map: [WORKSPACE_OS_AUDIT.md](WORKSPACE_OS_AUDIT.md). The version is the one in `VERSION`.

Everything lives in the crate `nexdra-workspace` (a domain layer over the existing memory engine, in `<state>/workspace-os/`), reached by three doors that share the same validated calls: the model's `workspace` tool (through the permission engine), the person's web window (bridge route `/v1/settings/wos` → host command `wos`), and tests. There is no second database, task system, permission system or event store.

## Built and tested
| Spec | What exists | Where it is tested |
|---|---|---|
| BN-01 identity | stable `ws_`/`dev_` ids; the device id lives beside the data; `create_replica` makes another device of the same workspace | `domain.rs`, `sync.rs` |
| BN-06/09 objects and types | project, folder, note, idea, decision, task_ref (reference only), resource (secret_ref only), collection, milestone, file_asset, inbox_item, rule, sync_conflict; custom types with versioned schemas | `domain.rs` |
| BN-07 relationships | fixed vocabulary + `x_` relations + `member_of`; cycles refused; single parent; blocking vs informational | `domain.rs` |
| 5.3, 6.2 provenance, adaptive complexity, resolver | labels (an agent never writes `user_confirmed`); structure caps; reuse-before-create, minimal change, "new" is not "new project" | `domain.rs`, `tool_e2e.rs` |
| BN-02/04 storage | managed content-addressed blob store (staged, hashed while streaming, atomic rename), revisions, import (copy) and reference (in place), create/replace content, rename, move, copy (shares the blob), trash, restore (never silently replaces a name), permanent delete (needs the id as confirmation), export (never overwrites, re-hashed), integrity check, duplicate suggestions (identical / probable / similar name; never acted on), blob GC with a young-blob grace period; provider capability declarations | `storage.rs` |
| Folder grants | a path must lie inside a granted folder (symlinks resolved, `..` refused, filesystem root refused); read-only or writable; revoking makes referenced files `unavailable`, never deletes | `storage.rs`, `tool_files.rs` |
| BN-10 safe command engine | plan → validate → preview (affected items, collisions, dependents, "coverage may be incomplete") → approve (person only, bound to the plan hash) → execute (each step revalidated; stops at the first failure and reports ran / failed / not run) → verify by reading back → record → undo of reversible steps. Permanent delete and bulk (>5 files) need approval; through the tool that is the DELETE permission prompt | `plan.rs`, `tool_files.rs` |
| BN-09 search | lexical, relationship-aware, says why each result matched; filters by type, project, tag, status, storage, field values, dates; optional text-file content (≤ 1 MiB); paging; saved searches as collections | `discover.rs` |
| BN-05/07 collections, Inbox | collections group without moving (members flagged when unavailable); Inbox capture decides nothing; suggestions carry a reason and confidence; filing is explicit and keeps the item; user-written rules (disabled when an agent proposes them; their work is labelled `inferred`) | `discover.rs` |
| BN-11/12/13 continuity and attention | context packages (sourced, `unconfirmed`/`outdated` marks, possible contradictions flagged), resume, handover text, deterministic explainable health (stale per review interval, past target date, overdue milestones, stale proposals, blocked work, unavailable files, sync conflicts; on-hold/completed projects are not nagged), portfolio, attention center | `insight.rs` |
| BN-14 watcher | `watch_tick` runs when a session, a command or the person asks; it records that it ran. **There is no background process** | `insight.rs`, `tool_files.rs` |
| BN-17 sync | per-write change journal and version vectors; exchange by cursor (relay through a third device works); idempotent apply; concurrent edits keep both versions, pick the same winner on both devices and open a conflict the person resolves; files keep both revisions and both blobs; deletes replicate; content moves in 128 KiB hash-verified chunks and resumes after a cut; HTTP/1.1 over TCP (std only) with HMAC-SHA256 signed requests and responses, timestamp window, one-time nonces | `sync.rs` (two devices, real TCP on loopback) |
| BN-16 backup | folder with manifest, records, content; verify without restoring; restore into an empty folder as the same device or as a new device of the workspace; snapshots with retention (only folders carrying our manifest are removed) | `backup.rs` |
| Sync encryption | every sync message is encrypted and authenticated with ChaCha20-Poly1305 (`kernel/src/aead.rs`, our own code, checked against the RFC 8439 vectors) under a key derived from the shared secret; plaintext is refused; a recording relay sees no readable content | `kernel/src/aead.rs` tests, `workspace/tests/sync.rs` |
| Pairing | `nexdra-host wos-serve` (listens) and `nexdra-host wos-join` (new device: learns the workspace id, builds a replica, first sync); two real processes tested; joining over a used folder is refused | `host/tests/wos_cli.rs`, `workspace/tests/sync.rs` |
| Autonomy mode | `suggest` / `ask` / `auto_safe`, set only by the person, per device, enforced in the tool; the registry has `workspace.mode` | `workspace/tests/tool_files.rs` |
| Simulation | `simulate`: the checks and preview of a plan with nothing stored, recorded or runnable | `workspace/tests/tool_files.rs` |
| Restore (person) | `backup_restore` into a new folder, verified, never over the live workspace; the registry has `workspace.restore` | `workspace/tests/tool_files.rs` |
| BN-19/20 integration and UI | `workspace` tool actions (see `workspace/skills/workspace.md`); operations registry entries; web window with Home, Projects (+ project detail), Storage, Inbox, Search, Collections, Activity, Sync, Settings, in English and Arabic | `tool_files.rs`, `bridge.test.ts`, `web_ui.test.ts` |
| Engine | batch delete, `page_ns` paging, `unrelate` fix; SHA-256 streaming and HMAC in the kernel | `memory/tests/unrelate.rs`, `kernel/src/checksum.rs` |

## Limits and what is NOT built (stated plainly)
- **Sync is encrypted and signed, but without forward secrecy.** ChaCha20-Poly1305 (our own implementation, checked against the RFC 8439 vectors and a recording-relay test) under a key derived from the shared secret; anyone who obtains the secret file can read recorded traffic. Sizes and addresses are visible. The secret is a file readable only by the owner; it is shown once when created. There is no discovery of devices (you type the address), no NAT traversal, **no automatic background sync** (`wos-serve` runs only while you leave it running; nothing starts it by itself), and no relay server. Pairing: `nexdra-host wos-serve` on one device, `nexdra-host wos-join` on the other (the Sync tab shows the commands; the app cannot start a long-running listener itself). Cloud providers (Drive, S3, WebDAV) are **not** built; `local_fs` and `managed` are the only providers. File *watching* of external folders is not built (referenced files are checked when you ask).
- A sync conflict on one object keeps the later change as the winner; field-level merging is not done. Structure shared by two devices that both create the same name while apart is not merged.
- Referenced files are not copied and are **not in backups**; grants, the sync secret, peers and plans are per device and not in backups.
- Search reads at most 50,000 objects per call and recomputes per query (no index; stated in `truncated`). Text search covers text files up to 1 MiB only; no PDF/Office extraction, no vectors or semantic search.
- Files up to 4 GiB are accepted by import; reading through the tool is capped at 8 MiB.
- Workspace Evolution (restructuring with impact preview) exists only as the plan engine for files plus `define_type` (add-only versions). The workspace "intelligence graph" beyond relations is **not built**. Simulation (`simulate`: the plan checks and preview with nothing stored) and the three autonomy modes (`suggest`, `ask`, `auto_safe`; person-only, per device, enforced in the tool) are built and tested; `auto_safe` only removes the prompt for ordinary in-workspace edits, never for deletion, file moves, folder access or sync. Trash retention is reported (`trash_due`) but never deletes by itself.
- Undo covers plan steps (trash, restore, move, rename). A permanent delete, a restored revision's removal and a resolved conflict are not undoable.
- The web window was checked by static tests (labels in both languages, bridge route validation); it has **not been exercised in a real browser session** in this environment, and its layout is not visually reviewed.
- Not run on macOS, Windows, Termux or ARM32. Sync was tested between two workspaces in one process over loopback, not between two machines.

## Running it
- Model: the `workspace` tool is registered in every session. Files in the person's folders need a grant (`grant_add`) and the usual path permissions.
- Person: the sidebar entry "Projects and files" (web). Host command for scripts: one JSON request on stdin, `nexdra-host wos --state DIR`.
- Sync two devices:
  1. On device A: Workspace window → Sync → Make a secret (shown once; stored in a file only you can read).
  2. On device A run `nexdra-host wos-serve --bind 0.0.0.0:7788` (or `127.0.0.1:7788` for a local test). It runs until you stop it; nothing starts it for you.
  3. On device B (empty state folder) run `NEXDRA_SYNC_SECRET=<secret> nexdra-host wos-join --address <A's address>:7788`, or pipe the secret on stdin. The secret is never an argument. B becomes a replica of A's workspace and does the first sync.
  4. Later syncs: "Sync now" in the Sync screen, or the person-only `sync_now` action with A's address.
  A wrong secret, an old clock (more than 5 minutes) or a used state folder is refused with a reason.
- Autonomy mode: Settings → "How much the model may do on its own". `suggest` = read, search, simulate, propose; `ask` = every model change prompts (default); `auto_safe` = ordinary create/update/link run without a prompt. Deleting, moving files, folder access and syncing are never automatic.
- Backup: Settings → Back up now (a folder you allow for writing). Restore: Settings → Restore a backup (backup folder + a NEW folder); the live workspace is not touched, and you point the app at the restored folder yourself.

## Troubleshooting
- "the message could not be decrypted" / "the answer could not be decrypted": the two devices have different secrets (or a program in between changed the bytes).
- `wos-join` says "already has a workspace here": use an empty state folder; joining never merges two histories.
- "the workspace is in 'suggest' mode": the model tried to change something; change the mode in Settings if that is what you want.
- "outside every granted folder": add the file's folder under Storage → Folders Nexdra may use.
- "the folder grant for this file was revoked": the reference is unavailable until the folder is granted again.
- A file shows `corrupt` or `missing`: the stored content no longer matches its hash; restore from a backup or from another synced device.
- "request too old or clock too far off": the two devices' clocks differ by more than 5 minutes.
