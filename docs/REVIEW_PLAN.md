# Rookla review plan

All 28 planned flows have been reviewed at `4914445`. The checkboxes record review coverage. The [open findings](#open-findings) describe outstanding behavior and link to the responsible code. Sessions 1B through 10D are based on source inspection. Session 1A also records its earlier runtime checks.

## Review checklist

### 1. Communities and permissions

- [x] **1A** Grant and revoke access to a private channel. [Session notes](#1a-private-channel-visibility)
- [x] **1B** Assign roles and apply channel permission overwrites. [Session notes](#1b-role-assignment-and-channel-overwrites)
- [x] **1C** Join via invite and inspect the resulting channel list. [Findings](#1c-joining-by-invite)

### 2. Accounts and sessions

- [x] **2A** Sign in, refresh the session across two tabs and sign out. [Findings](#2a-session-refresh-across-tabs)
- [x] **2B** Set up a second factor, sign in with it and recover access using a recovery code. [Findings](#2b-second-factor-and-recovery-codes)

### 3. Chat and real-time events

- [x] **3A** Send a message with Enter and continue typing. The [composer focus issue](open-points.html#L261) is already tracked. [Findings](#3a-send-and-continue-typing)
- [x] **3B** Reconnect after an interruption and check message ordering, duplicates and read state. [Findings](#3b-reconnect-and-message-history)
- [x] **3C** Check that search results respect channel visibility and history permissions. [Findings](#3c-search-and-history-permissions)

### 4. Federation

- [x] **4A** Use an account on server A to join a community on server B. [Findings](#4a-joining-a-remote-community)
- [x] **4B** Retry an action after the remote server recovers and check the effect on both servers. [Findings](#4b-delivery-after-a-remote-outage)

### 5. End-to-end encryption

- [x] **5A** Register and verify a new device. [Findings](#5a-device-registration-and-verification)
- [x] **5B** Reconcile encrypted group membership after a channel permission change. [Findings](#5b-encrypted-channel-membership)
- [x] **5C** Switch the active browser tab during an encrypted conversation. [Findings](#5c-encrypted-conversations-across-tabs)
- [x] **5D** Restore an encrypted backup on a new device. [Findings](#5d-restoring-encrypted-history)

### 6. Moderation and privacy

- [x] **6A** Follow a report through the decision and its audit entry. [Findings](#6a-report-decisions-and-audit)
- [x] **6B** Block a contact across servers. [Findings](#6b-blocking-a-federated-contact)
- [x] **6C** Export account data and then delete the account. [Findings](#6c-account-export-and-deletion)

### 7. Files and previews

- [x] **7A** Trace an attachment through upload, quota accounting, download and expiry or deletion. [Findings](#7a-attachment-storage-and-expiry)
- [x] **7B** Trace a link preview from fetch to display. [Findings](#7b-link-preview-display)

### 8. Voice and push

- [x] **8A** Join a voice channel, lose the connection and rejoin. [Findings](#8a-voice-disconnect-and-rejoin)
- [x] **8B** Follow a notification to an Android device and check the effect of muting. [Findings](#8b-android-push-and-muting)

### 9. Interaction and native apps

- [x] **9A** Open, use and close a dialog with the keyboard and check focus restoration. [Findings](#9a-keyboard-focus-in-dialogs)
- [x] **9B** Navigate back from an Android conversation to the channel list. [Findings](#9b-android-back-navigation)
- [x] **9C** Follow a desktop update from the offer through restart. [Findings](#9c-desktop-update-offer-and-restart)

### 10. Self-hosting and distribution

- [x] **10A** Set up a fresh instance with the server app and restart it. [Findings](#10a-fresh-server-app-setup-and-restart)
- [x] **10B** Restore a backup and verify data and server identity. [Findings](#10b-backup-restore-and-server-identity)
- [x] **10C** Update a Docker installation. [Findings](#10c-docker-installation-updates)
- [x] **10D** Follow a release from its Git tag to the downloads offered on the website. [Findings](#10d-from-a-release-tag-to-website-downloads)

## Open findings

### 1A Private channel visibility

In the test guild, Bob can see `#general`. An `@everyone` overwrite hides `#staff` from him. Both REST and the gateway apply the channel's overwrites in the same order. Bob gains `VIEW_CHANNELS` either through his own overwrite or through the moderator role. [Overwrite schema](../migrations/20261129000002_channel_overwrites.sql#L3) · [Permission calculation](../crates/rookla-server/src/api/perms.rs#L117)

| Bob's access to `#staff` | REST as Bob | Bob's open WebSocket |
| --- | --- | --- |
| Hidden | Guild detail omits the channel. Reading and posting messages return 404. | Messages from `#staff` are filtered. |
| Granted | Guild detail includes the channel. History returns 200 and posting returns 201. | A personal grant emits `CHANNEL_CREATE` with Bob's permissions. Role assignment emits `MEMBER_UPDATE`. Both paths deliver new channel messages. |
| Revoked | Guild detail omits the channel again. Reading and posting both return 404. | Removing the personal overwrite emits `CHANNEL_DELETE`. Deleting the role emits `ROLE_DELETE`. On both paths Bob still receives messages from `#general` while new messages from `#staff` are filtered. |

**Open findings**

- **Role changes can leave the client on a hidden channel.** The protocol promises a channel event for a visibility change. On role changes the gateway updates its filter and forwards the role or member event. The client then fetches guild detail. A successful fetch removes `#staff` from the sidebar but leaves it selected, so the chat pane shows the empty state. A failed fetch silently leaves the previous channel list and view in place. The personal `CHANNEL_DELETE` path selects a remaining channel, `#general` in this fixture. [Protocol](PROTOCOL.md#L895) · [Gateway role handling](../crates/rookla-server/src/gateway.rs#L457) · [Guild refresh](../client/src/store/session.ts#L145) · [Chat view](../client/src/components/ChatView.tsx#L685)
- **Cached history and unread mentions survive both removal paths.** The store retained the previously loaded message and its unread mention after `#staff` disappeared. That mention can still count toward the window title. On a later grant the cached page also suppresses the initial history fetch, so edits or deletions missed while hidden can leave stale messages on screen. [Channel removal](../client/src/store/chat.ts#L543) · [Mention total](../client/src/store/notifications.ts#L358) · [History loading](../client/src/components/ChatView.tsx#L488)
- **An open guild search can keep showing old hits.** If the search stays open in `#general`, removing `#staff` updates the channel name lookup but leaves previously returned excerpts and filenames in the results. This concerns hits already on screen. Session 3C covers fresh search requests. [Search result rendering](../client/src/components/SearchModal.tsx#L185)

**Verification at `4914445`.** The two linked integration tests, six permission unit tests and 23 chat-store tests passed. An additional temporary PostgreSQL integration test ran both access paths for Bob on one socket. It published a message in `#general` after the post-revocation message in `#staff` and checked which message arrived next. The existing gateway test uses a heartbeat acknowledgement, which can arrive before a queued guild event. A separate store check exercised selection, history and mentions with synthetic events. Rendering and search findings were traced in source. [REST test](../crates/rookla-server/tests/channel_permissions.rs#L117) · [Gateway test](../crates/rookla-server/tests/channel_permissions.rs#L555) · [Heartbeat assertion](../crates/rookla-server/tests/channel_permissions.rs#L548) · [Chat-store tests](../client/src/store/chat.test.ts)

### 1B Role assignment and channel overwrites

Source review at `4914445`. Role assignment requires `MANAGE_ROLES`, membership of the recipient and a role below the editor's highest role. The server updates `member_roles` and publishes `MEMBER_UPDATE`. For a channel overwrite it also checks channel visibility, the target's rank and the editor's effective rights in that channel. Replacing an overwrite checks both the stored and submitted permission bits. For the recipient, the server applies the `@everyone` overwrite first, combines role denies followed by role allows, then applies the personal overwrite last. [Assignment](../crates/rookla-server/src/api/roles.rs#L334) · [Overwrite checks](../crates/rookla-server/src/api/channels.rs#L338) · [Effective permissions](../crates/rookla-server/src/api/perms.rs#L117)

**Open findings**

- **A role change can grant channel rights the editor lacks.** Assignment checks the role's guild permission mask. Channel overwrites also affect the recipient's rights, and the handler never compares those effective rights before and after the membership change. Enforcing the project's delegation rule requires checking newly gained channel rights for both assignment and removal. [Assignment authorization](../crates/rookla-server/src/api/roles.rs#L351) · [Channel permission calculation](../crates/rookla-server/src/api/perms.rs#L117)
- **Concurrent overwrite edits can invalidate the authorization decision.** Replacement and deletion each read the existing overwrite, authorize its bits, then issue a separate write. A concurrent edit can change the stored rule between those operations. The write needs to be conditional on the state that was authorized, including the case where the row was initially absent. [Replacement](../crates/rookla-server/src/api/channels.rs#L369) · [Deletion](../crates/rookla-server/src/api/channels.rs#L419)
- **A channel can reappear in its editor's sidebar after an edit hides it.** The server omits `my_permissions` when its value is `None`. The client checks for explicit `null` and treats the omitted field as a channel update. If the REST response arrives after the gateway's removal event, the store adds the channel back. The wire response and the client need to agree on the hidden outcome. [Response](../crates/rookla-server/src/api/channels.rs#L534) · [Wire type](../crates/rookla-proto/src/api.rs#L169) · [Client handler](../client/src/components/settings/ChannelSettings.tsx#L35) · [Store update](../client/src/store/chat.ts#L529)
- **The settings dialogs offer actions the server rejects.** A role manager sees every missing role except `@everyone` in the assignment picker. The channel editor likewise offers roles and members regardless of rank and enables every channel permission switch. The server enforces the rank and permission limits only after submission, so a member can finish an edit and receive a 403. [Role picker](../client/src/components/settings/GuildSettings.tsx#L430) · [Overwrite targets](../client/src/components/settings/ChannelSettings.tsx#L232) · [Permission switches](../client/src/components/settings/PermissionControls.tsx#L65)

### 1C Joining by invite

**A committed join can miss its gateway subscription.** Acceptance locks the invite and commits the membership and use count together. It then reads the visible guild detail and member before publishing `GUILD_CREATE`, followed by `MEMBER_ADD`. If either read fails, membership persists but the socket misses the event that subscribes it to the guild. A retry of a still-valid invite can return detail without republishing the event because the member already exists. On the normal path the dialog selects from the returned visible channels. [Accept and publish](../crates/rookla-server/src/api/invites.rs#L170) · [Client selection](../client/src/components/modals/GuildModals.tsx#L30)

**The joining client can count the new member twice.** The guild snapshot already contains the post-join member count. Its following `MEMBER_ADD` increments that count again in the store. A later REST snapshot can correct the displayed total, so the final count depends on arrival order. [Snapshot count](../crates/rookla-server/src/api/mod.rs#L562) · [Publication order](../crates/rookla-server/src/api/invites.rs#L191) · [Client increment](../client/src/store/chat.ts#L564)

### 2A Session refresh across tabs

**Without Web Locks, two legitimate refreshes can sign out both tabs.** The fallback coordinates only within one client instance. Two tabs can submit the same stored token during rotation. The server interprets reuse as a reason to revoke the family. [Client lock fallback](../client/src/api/client.ts#L98) · [Rotation and family revocation](../crates/rookla-server/src/api/auth.rs#L343)

**Signing out offline clears one tab while another can keep its session.** Tabs share a persisted refresh token and use a Web Lock for rotation where available. Logout clears local storage and suppresses a failed revocation request. A second tab retains its in-memory token and the refresh path still uses it when the storage entry is absent. If the server never received logout, that tab can refresh and repopulate storage. [Refresh and shared state](../client/src/api/client.ts#L176) · [Client logout](../client/src/api/client.ts#L299) · [Server revocation](../crates/rookla-server/src/api/auth.rs#L419)

### 2B Second factor and recovery codes

**A failed sign-in can consume a recovery code.** Setup stages a secret, then activation verifies the authenticator code and commits the secret and replacement recovery codes together. At login, recovery verification deletes the matching code before the transaction that creates the session. A later database failure can leave the user with one fewer code and no session. [Activation](../crates/rookla-server/src/api/two_factor.rs#L253) · [Recovery code consumption](../crates/rookla-server/src/api/two_factor.rs#L124) · [Session creation](../crates/rookla-server/src/api/auth.rs#L239)

### 3A Send and continue typing

**The composer stops accepting input during send.** Enter starts an asynchronous send and the textarea receives `disabled={sending}`. The success path clears the draft and the completion path re-enables the control without restoring focus. Attachment upload extends the interval. This is the code path behind the existing composer issue. [Enter handler](../client/src/components/ChatView.tsx#L678) · [Completion](../client/src/components/ChatView.tsx#L645) · [Composer](../client/src/components/ChatView.tsx#L882)

### 3B Reconnect and message history

- **Reconnect can strand the selection or leave the active history empty.** READY replaces that server's read states and clears its message cache. For a guild selection it checks only that the guild still exists. If the first history request fails, its empty cache entry remains and suppresses another initial load on reopening. [READY](../client/src/store/chat.ts#L459) · [History retry condition](../client/src/components/ChatView.tsx#L469)
- **A late history response can undo a live edit.** Both paths sort messages by numeric ID and collapse duplicates. An older page arriving after a live edit replaces the existing item with the same ID without comparing revisions. A request begun before reconnect also has no connection-generation check when it writes back. [History request](../client/src/components/ChatView.tsx#L476) · [Replacement by ID](../client/src/store/chat.ts#L266) · [Page merge](../client/src/store/chat.ts#L369)

### 3C Search and history permissions

**Existing search results outlive a permission change.** A fresh server search limits its query to visible, unencrypted text channels with `READ_HISTORY`, including when the caller supplies a channel ID. The open dialog keeps its earlier results in component state and renders them without rechecking those channels. Losing history permission while retaining channel visibility can therefore leave excerpts on screen too. [Server search scope](../crates/rookla-server/src/api/messages.rs#L279) · [Stored results](../client/src/components/SearchModal.tsx#L106) · [Rendering](../client/src/components/SearchModal.tsx#L185)

### 4A Joining a remote community

**An unfinished remote connection can survive sign-out.** The join dialog obtains a host session before preview and acceptance. The host checks the home-server token and issues host-local credentials. The client persists the remote session, then starts its gateway when the connection promise resolves. Sign-out clears known sessions and gateways but does not invalidate a pending connection. Late completion can restore remote state after sign-out or during a subsequent login. [Join dialog](../client/src/components/modals/GuildModals.tsx#L99) · [Host session](../crates/rookla-server/src/federation/mod.rs#L440) · [Connection completion and sign-out](../client/src/store/session.ts#L359)

### 4B Delivery after a remote outage

**A profile update can remain stale after the retry window ends.** The home server queues the latest profile per peer and retries temporary failures. The remote receiver can apply the profile again. At the attempt limit the worker logs the failure and deletes the queued update. Recovery of the peer alone then cannot replay it. A failure to enqueue is also only logged by the profile-forwarding caller. [Sender and receiver](../crates/rookla-server/src/federation/mod.rs#L187) · [Durable enqueue](../crates/rookla-server/src/federation/outbox.rs#L72) · [Retry limit and removal](../crates/rookla-server/src/federation/outbox.rs#L194)

### 5A Device registration and verification

- **Interrupted registration can leave an unusable device in the account.** The server issues a certificate and inserts the device before the client imports the certificate and persists its private state. A failure in between leaves a server device that counts toward the limit. A fresh attempt generates another key. [Registration](../crates/rookla-server/src/api/e2ee.rs#L343) · [Local persistence](../client/src/store/e2ee.ts#L577)
- **The verification dialog can show a safety number for an earlier device list.** It recomputes the number asynchronously, leaving the old digits displayed during the calculation and when either list becomes empty. Scan comparison uses those digits while the verification action records the current contact keys. The displayed number and the keys acknowledged need to belong to the same snapshot. [Number calculation and acknowledgement](../client/src/components/e2ee/VerifyModal.tsx#L113)

- **Closing the QR scanner during camera startup can leave the camera active.** Unmount stops tracks already assigned to the component. If camera acquisition finishes later, the stopped branch returns without stopping the newly obtained stream. [Camera acquisition and cleanup](../client/src/components/e2ee/VerifyModal.tsx#L43)

### 5B Encrypted channel membership

- **A failed membership update leaves a channel marked ready.** The server derives participants from channel viewers. An active client invalidates membership on permission events and schedules an MLS update. It records the reconciliation timestamp before fetching devices, and a failure on the open path is only logged. The send path for an already active group can proceed while membership is stale. This is a gap in group-state freshness. The server's separate channel access checks still apply to message delivery. [Viewer calculation](../crates/rookla-server/src/api/e2ee.rs#L683) · [Reconciliation](../client/src/store/e2ee.ts#L896) · [Opening and sending](../client/src/store/e2ee.ts#L980) · [Permission events](../client/src/store/e2ee.ts#L1127)
- **The security policy understates encryption coverage.** DMs use E2EE and community text channels support opt-in encryption. The policy describes community messages as readable by the host without mentioning that option. [Policy](../SECURITY.md#L42) · [Channel enablement](../crates/rookla-server/src/api/e2ee.rs#L879)

### 5C Encrypted conversations across tabs

**Without Web Locks, multiple tabs can act as the same MLS device.** With locks, a follower mirrors state and forwards operations until it acquires the account lock. Switching focus alone keeps the existing leader. The fallback returns immediately when the lock API is absent and every tab proceeds to leadership and opens the same account store. Concurrent device-state writes can then diverge. [Lock acquisition and device startup](../client/src/store/e2ee.ts#L515) · [Follower calls and takeover](../client/src/store/e2eeTabs.ts#L75)

### 5D Restoring encrypted history

- **A transient failure can leave holes in the backup itself.** Upload removes the batch from the local queue before sending it. A failed request logs the error and discards that batch. A new device with a valid recovery key can therefore find some messages missing from the server backup. [Backup queue](../client/src/store/e2ee.ts#L1208) · [Recovery key check](../client/src/store/e2ee.ts#L1259)
- **Restore can stop early and still suppress another attempt.** It marks the channel restored before fetching page one. A failed page leaves that mark set. Even successful traversal stops after ten pages of up to 500 entries, without saving a continuation for older messages. [History restoration](../client/src/store/e2ee.ts#L1002)

### 6A Report decisions and audit

**The decision, optional message deletion and audit entry can disagree.** Resolution checks an earlier copy of the report, optionally deletes the message, then updates the decision by report ID alone. Concurrent decisions can both pass the open check. A later write failure can leave the message deleted while the report stays open. The guild audit insert also runs separately, so a successful decision can lack its audit entry. [Decision and side effects](../crates/rookla-server/src/api/reports.rs#L391) · [Guild resolution](../crates/rookla-server/src/api/reports.rs#L347) · [Audit write](../crates/rookla-server/src/audit.rs#L80)

### 6B Blocking a federated contact

**The home block list and the remote DM can disagree after a partial failure.** The handler commits the block list change, updates local DM participants, then enqueues the latest state for each remote DM. A database or process failure before enqueue leaves no retry item for that host. Once enqueued, temporary delivery errors are retried and the remote handler sets the participant's blocked flag. Unblocking has the same gap. [Block and unblock](../crates/rookla-server/src/api/privacy.rs#L120) · [Remote dispatch](../crates/rookla-server/src/api/privacy.rs#L179) · [Host application](../crates/rookla-server/src/federation/mod.rs#L581)

### 6C Account export and deletion

- **An export can appear complete when peer discovery failed.** The client records known peers that could not export, but turns a failure to load the peer list into an empty list. The resulting home-only file then has an empty list of unreachable servers too. [Export assembly](../client/src/components/account/MyData.tsx#L35)
- **Local erasure can complete without remote erasure being queued.** The home server checks the password and guild ownership, erases local data, publishes the changed profile and starts a background task to notify peers. Interruption between erasure and durable enqueue leaves remote copies outstanding after local credentials have already been revoked. [Deletion sequence](../crates/rookla-server/src/api/data.rs#L195) · [Local commit and revocation](../crates/rookla-server/src/api/data.rs#L315) · [Federated deletion](../crates/rookla-server/src/federation/mod.rs#L260)

### 7A Attachment storage and expiry

**Thumbnail failures can leave untracked blobs.** Upload writes the original and thumbnail before inserting the attachment under the quota lock. A thumbnail write failure returns before the compensation that deletes an unrecorded original. During expiry the inverse can happen: a failed thumbnail deletion is logged, but the row is still marked deleted or removed, ending normal cleanup retries. Quota totals and database-driven cleanup then miss the leftover bytes. Downloads of recorded attachments check access and expiry. [Upload](../crates/rookla-server/src/api/attachments.rs#L455) · [Quota and compensation](../crates/rookla-server/src/api/attachments.rs#L473) · [Download](../crates/rookla-server/src/api/attachments.rs#L539) · [Cleanup](../crates/rookla-server/src/api/attachments.rs#L928)

### 7B Link preview display

**A temporary failure can suppress a preview for the lifetime of the client.** The home server fetches and caches metadata and proxies eligible images. The client caches promises by URL, including failures converted to `null`. These maps have no eviction or home-server key, and successful image object URLs have no release path there. Reopening the link can reuse the failure even after the server recovers. [Metadata handler](../crates/rookla-server/src/previews/mod.rs#L267) · [Image handler](../crates/rookla-server/src/previews/mod.rs#L330) · [Client caches](../client/src/store/previews.ts#L50)

### 8A Voice disconnect and rejoin

**An old room can clear the new room's audio.** The client obtains a channel grant, connects a LiveKit room and reflects the SDK's reconnecting state. A terminal disconnect returns the active room to idle so the user can rejoin. The store checks which room disconnected, but the SDK handler first clears a shared audio element. A delayed disconnect from an earlier join can therefore detach playback for the current room even though its connection state is correct. [Voice grant](../crates/rookla-server/src/voice/mod.rs#L259) · [Room ownership check](../client/src/store/voice.ts#L204) · [Audio cleanup](../client/src/store/livekit.ts#L209)

### 8B Android push and muting

**An unmuted federated message can arrive without either notification path.** The hosting server checks channel and guild mute settings and visibility before sending. For a remote recipient it forwards to the home server, which encrypts per device. A forwarding failure is only logged. Android's FCM receiver decrypts before posting, while the connected web client suppresses its notification whenever a push device is registered. Registration alone cannot tell the client whether this particular notice arrived. [Mute and visibility](../crates/rookla-server/src/push/notify.rs#L183) · [Forwarding](../crates/rookla-server/src/push/notify.rs#L334) · [FCM receiver](../client/src-tauri/plugins/rookla-push/android/src/main/java/org/rookla/push/FcmService.kt#L18) · [Client suppression](../client/src/store/notifications.ts#L159)

### 9A Keyboard focus in dialogs

**A dialog can lose both its initial and return focus target.** The modal makes the app root inert, traps Tab for the top dialog and handles Escape. Initial focus picks the first input or textarea, even if it is hidden or disabled, without checking whether focus moved. On close, a removed trigger has no fallback. After a destructive action removes its trigger, keyboard users can end up at the document body rather than a surviving control in the same view. [Focus trap and restoration](../client/src/components/common.tsx#L67) · [Initial focus](../client/src/components/common.tsx#L102)

### 9B Android back navigation

**The native back handler can fall out of sync after rotation.** Opening a conversation on a narrow screen pushes a history entry. Back returns to the list through `popstate`. Native listener registration reads the screen width only when the pane changes. Rotating into or out of the one-pane layout while content stays selected can leave the Android callback missing or active at the wrong width. [Opening content](../client/src/store/mobile.ts#L41) · [Back handling](../client/src/store/mobile.ts#L57) · [On-screen back button](../client/src/components/BackButton.tsx#L7)

### 9C Desktop update offer and restart

**A failed update check has no retry in the running client.** A configured desktop build checks at startup, asks before installation, and restarts after success. Installation errors produce a dialog. A failure during the initial check goes to stderr and the only scheduled opportunity to check again is the next launch. An app kept open after an offline launch can miss the offer throughout that session. [Startup hook](../client/src-tauri/src/lib.rs#L25) · [Check failure](../client/src-tauri/src/update.rs#L55) · [Install and restart](../client/src-tauri/src/update.rs#L85)

### 10A Fresh server-app setup and restart

**Choosing closed registration prevents fresh setup from finishing.** The wizard offers closed registration, persists it and starts the server before creating the first operator through ordinary registration with an invite. In closed mode the server rejects registration before examining the invite. Setup returns before saving `setup_done`, the flag used to start the instance when the app next launches. [Wizard options](../server-app/src/Setup.tsx#L229) · [Setup sequence](../server-app/src-tauri/src/lib.rs#L184) · [Operator creation](../crates/rookla-host/src/host.rs#L709) · [Closed registration](../crates/rookla-server/src/api/auth.rs#L70) · [Restart](../server-app/src-tauri/src/lib.rs#L588)

**Setup accepts an existing operator name without proving that the wizard provisioned the account.** The server receives the configured operator name at startup. The wizard then uses an existence check to skip account creation and mark setup complete. That check cannot distinguish a legitimate resumed setup from an unrelated existing account. Operator bootstrap needs a durable association with the account created by setup. [Server configuration](../crates/rookla-host/src/host.rs#L368) · [Existence check](../crates/rookla-host/src/host.rs#L749) · [Completion](../server-app/src-tauri/src/lib.rs#L198)

### 10B Backup restore and server identity

- **An unsuccessful restore can destroy the previously working database.** Restore stops the service, unpacks the archive, then drops and recreates the live database before importing the dump. It swaps the server files and saves settings afterward. A bad dump or a later filesystem error leaves a mixed or partially restored installation without an automatic rollback. [Service lifecycle](../crates/rookla-host/src/host.rs#L597) · [Database replacement](../crates/rookla-host/src/postgres.rs#L154) · [File swap](../crates/rookla-host/src/backup.rs#L224)
- **Restore can report success with a different signing identity.** The archive writer includes the server data directory only when present. Restore accepts an absent directory and creates an empty one. On restart the server generates a signing key if none exists. The archive's format check does not verify the restored signing identity before replacing the current installation. [Archive creation](../crates/rookla-host/src/backup.rs#L87) · [Missing data handling](../crates/rookla-host/src/backup.rs#L232) · [Key loading](../crates/rookla-server/src/keys.rs#L45)

### 10C Docker installation updates

**An update can finish its command sequence before the new application is ready.** The installer rewrites deployment files, pulls the selected images and runs Compose detached. PostgreSQL has a health check, but completion of the script does not check the new application after its startup migrations or restore the previous deployment if they fail. An operator can have upgraded containers and persistent data with an unavailable service. [Compose dependencies](../deploy/install.sh#L171) · [Update sequence](../deploy/install.sh#L354) · [Startup migrations](../crates/rookla-server/src/lib.rs#L42)

### 10D From a release tag to website downloads

- **The checked-in website has no installer download path.** A version tag triggers version checking and builds platform installers for a draft release. Signed Android builds can also attach an APK. Both language versions of the landing page direct visitors to the web client and describe desktop apps as forthcoming. Publishing the draft does not change those pages. This finding concerns the repository's website source. [Tag and version check](../.github/workflows/release.yml#L42) · [Draft release](../.github/workflows/release.yml#L121) · [APK publication](../.github/workflows/release.yml#L306) · [English site](../website/index.html#L129) · [German site](../website/de/index.html#L135)
- **Server-app asset upload splits filenames containing spaces.** The tagged workflow collects installer paths as text and expands the result unquoted for upload. A bundle filename containing whitespace becomes several arguments. The configured product name is `Rookla Server`. The client and server-app artifacts have separate upload paths, so the presence of client installers says nothing about whether the server installer attached successfully. [Server-app upload](../.github/workflows/release.yml#L217) · [Bundle configuration](../server-app/src-tauri/tauri.conf.json#L3)
