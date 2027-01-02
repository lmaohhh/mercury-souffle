# How a chat runs

[Mercury documentation](INDEX.md)

## Purpose

Follow a native desktop chat from Send to a saved reply so you can find the owner of a change.

## Overview

The desktop runs the Iced interface. Each local profile has a gateway process that manages chats for that profile and can outlive a desktop window. The engine runs a turn, which is one prompt and the resulting model and tool work. The session library supplies the profile's catalog of chats and projects.

```mermaid
flowchart LR
    Desktop["Desktop chat window"] -->|Send and reconnect| Gateway["Profile gateway"]
    Adapter["Messaging adapter"] -->|Normalized intake| Gateway
    Gateway -->|Run an admitted turn| Engine["Agent engine"]
    Engine -->|Persist turn and authority| Database["Profile mercury.db"]
    Gateway -->|Read and update catalog| Library["Session library"]
    Library --> Database
    Gateway -->|Events and snapshots| Desktop
```

## Send, run, and save

1. **Connect to a profile.** The [desktop's local connection](../crates/desktop/src/local_gateway.rs) finds or starts the profile owner. The [desktop client](../crates/desktop/src/remote.rs) sends `prompt.submit` with the chat and a stable submission ID. The [gateway client and API reference](../crates/gateway/README.md#connect) describe authentication and compatibility for other clients.
2. **Admit the prompt.** The [gateway's authority code](../crates/gateway/src/authority.rs) checks the profile, chat and request identity, captures the model settings, and commits the admission before starting work. Reusing an admitted submission ID with the same input returns its existing receipt. A conflicting input returns `admission_conflict`. A busy chat can accept queued work. The gateway requires both submission and interruption permissions for an interrupting send. A message that names the running turn with `interrupt_admission_id` is admitted beside it and stops it once stored, so it takes the next execution slot ahead of the work already waiting, alone, and a retry of it replays the same admission instead of stopping a turn twice.
3. **Run the turn.** The [gateway](../crates/gateway/src/lib.rs) drives [the engine session](../crates/engine/src/lib.rs), which builds model requests, handles tools and streams progress. The gateway tracks the live turn and routes approval and cancellation to that execution. A channel adapter supplies normalized input to the same owner through [the messaging contract](../crates/gateway/ADAPTER_CONTRACT.md).
4. **Persist the result.** The [engine writer](../crates/engine/src/history.rs) uses the [SQLite store](../crates/engine/src/db.rs) for the transcript and gateway authority. The [library](../crates/library/src/lib.rs) owns catalog entries such as titles and project membership. Settings, drafts, and attachments have their own files. The [storage guide](../crates/library/README.md#storage-and-concurrency) covers layout, locks and migration.

Desktop `/steer` and `/s` bypass prompt admission entirely: [steering state](../crates/desktop/src/chat_view/steering.rs) captures the selected connection, profile root, chat epoch/session, execution generation and composer revision, then the [desktop client](../crates/desktop/src/remote.rs) sends `session.steer` only on the already-attached native socket. It never reconnects, changes model settings, translates to a stock dialect or falls back to `prompt.submit`. The existing [gateway turn control](../crates/gateway/src/turn_control.rs) validates the native route, active controller and generation and accepts text into the turn's bounded correction channel. An optional request ID deduplicates an identical retry within that execution. This acknowledgement is not a durable per-message consumption receipt. Terminal frames, snapshots and chat/connection retirement cancel pending desktop work; late replies cannot consume another draft. See [steering and follow-ups](first-chat.md#steer-a-running-reply-or-queue-a-follow-up).

Each conversation keeps its request history in `usage.jsonl`. The [usage reader](../crates/engine/src/usage/ledger.rs) keeps up to 128 summaries in memory for token totals and adaptive prompt caching. It verifies the open file's identity, size and timestamps under the ledger lock. On Windows it streams the locked file through SHA-256 before trusting cached totals, so a same-length edit anywhere in the ledger is detected even if the write time is restored. A restart, replacement or changed stamp causes a fresh read one complete record at a time. A crash can leave an unfinished final line. Readers ignore it and the next append removes only that tail.

The engine saves the system instructions and ordered tool definitions before a conversation's first model request for each acting profile and access scope. Later turns and gateway restarts reuse that snapshot. Recall, attachments and channel context follow the current turn. Owner-authored channel policy and explicitly selected skills can supply instructions for that request. A selected skill is read to its last line from the same unchanged document within the channel size limit, or the turn refuses before inference. Each tool call still needs a current implementation and permission to run. The private profile client can request a fresh snapshot at an idle boundary. A committed summary or explicit refresh starts a new prompt. The engine stores the two scanned note blocks and the selected Python provider’s static block separately from the host instructions. Each request filters those blocks by current authorization, orders agent notes before user notes, then appends the eligible provider block before plugin sections. Per-turn recall stays on the user message. An inline summary can refresh memory during the turn without discarding the original tool pin before the handoff commits.

The native `web_search` and `web_extract` tools use the acting profile's sealed Exa key pool; smart approval asks before sending requests outside the host, and profiles can disable them under **Advanced → Exa web tools**. Import caller-supplied source text with `mercury import-exa-keys [--profile <name>] <key-file>` (omit `--profile` for the default profile; named profiles use their exact profile name), or through `mercury_engine::tools::import_exa_keys(profile_root, source_text)`. The command reports only the imported count. The importer accepts JSON arrays, `keys`/`api_keys` objects, or delimited text, and stores keys only after the credential service seals and verifies them. Authenticated ciphertext contains the profile's stable identity, so copying a named profile's pool into another named profile fails closed. The pool is at `providers/exa-pool.json`, is excluded from named-profile archives and native backups, and is not readable through workspace file tools. Web results are scrubbed of configured keys. Native `search_files` requires an explicit workspace `path` for new prompt snapshots and reports the normalized `search_root`; its parser preserves the workspace-root default for older pinned snapshots that omitted `path`.

Plugin prompt text joins this snapshot before the first model request. A fresh snapshot collects the current prompt sections and context reference registrations. A saved reference resolver can run only while its registered plugin generation is still active.

The [engine route resolver](../crates/engine/src/inference.rs) keeps endpoint, model, group, and transport together for native and nested inference. The [gateway](../crates/gateway/src/provider_catalog.rs) supplies the saved profile or session choice and fences queued work against changed endpoint authority. Each provider request shares classified recovery for a rejected managed credential, a short transient failure, or a pre-output input-size refusal. Explicit context/input overflow can compact once and update the learned token window; whole-request byte caps can compact once without changing that window. Response/output or component-specific caps, malformed requests, authentication, quota, rate-limit and unrelated 4xx failures do not trigger compaction. The conversation driver checks a fallback's context window before sending and retains partial output in the terminal receipt when a turn stops.

## Local speech ownership

Windows/Linux microphone recognition and gateway voice notes on every platform use the engine's [TinyASR speech service](../crates/engine/src/transcribe.rs) and the [native adapter](../crates/native-speech/src/lib.rs). Desktop Voice settings own explicit language-pack installation and application; the gateway only recognizes with the applied language's extracted pack and shared VAD already available in its profile. Inference does not download, repair assets or choose another backend.

The applied `tinyasr_language` in `voice-settings.json` is separate from macOS Apple Speech microphone `locale`. Supported nonempty TinyASR selection takes precedence; supported legacy locale, saved app language and system language are migration fallbacks. macOS Voice settings expose TinyASR pack management for gateway notes without replacing Apple Speech microphones. See [local voice setup](native-voice.md), the [gateway contract](../crates/gateway/README.md#local-speech-recognition) and [speech notices](../SPEECH-NOTICE).

## Responses model-turn-limit recovery

A conversation can fit the token window and still reach the provider's limit
on model replies. The [Responses classifier](../crates/engine/src/provider.rs)
already recognizes the exact observed bilingual HTTP 400 messages for **100 or
105 model turns**, including the full 105-turn message with `/compact` and
`/new` instructions. The numbers are counts, not API error codes. A local row
count or similar wording does not trigger recovery. Token overflow and request
byte limits follow the separate rules above.

The engine already allows at most one turn-limit recovery per user turn,
before the provider commits output and only if the engine has not already
delivered text in this turn. A second such rejection stops recovery.
The [engine session](../crates/engine/src/lib.rs) checks cancellation and
reloads the compression setting before publishing a candidate. Cancellation
or opting out while the summary is being prepared stops that recovery.

The engine summarizes only [settled earlier turns](../crates/engine/src/context/rejection.rs).
It can reuse a [prepared summary](../crates/engine/src/context/prepared.rs)
for the same conversation, history, route and settings, or wait for matching
work in this process with a timeout. Absent, stale or failed preparation can
lead to a bounded inline summary. A fallback note is not enough. The candidate
must advance the summary and shrink the estimated conversation without
changing the raw turns. A generated summary can miss details; it does not
replace the transcript or profile notes.

Recovery keeps the assembled system instructions and appends the current
request and tool exchange in order, including the original call IDs, results
and continuation data. Responses sends the summary and the pending question
as separate user items. The engine removes the synthetic acknowledgement; it
needs no blank assistant between them. Only inference is retried, not the
completed tool calls. This does not guarantee exactly-once external effects
across crashes or new calls from the model.

Two fixes close gaps in that existing path:

- The [final count](../crates/engine/src/context/active.rs) now includes
  nonempty [phased assistant text](../crates/engine/src/provider/responses_reasoning.rs)
  stored as an array. Previously, removing such a reply could look like no
  progress. A row with parallel calls still counts once. The complete request
  **after** the join must have fewer assistant rows, not necessarily fewer
  than 100 or 105.
- The provider returns a recognized Responses turn-limit rejection to the
  engine after one physical request. Even `api_error` metadata cannot trigger an unchanged
  resend. Command Code cannot look up the catalog or switch protocols first.
  Credential renewal and checkpoint or reasoning rewrites also stay out of
  this path. Ordinary transient retries and genuine unsupported-model
  correction still apply to their own errors.

The retry need not be byte-identical to the failed request. Authorization is
checked again, and one-shot recall added only to the first send may be absent.
The Session installs the candidate in memory before a fallible save. A save
error stops the retry; a transactional write does not imply in-memory rollback.
See the [recovery tests and their limits](verification.md#responses-model-turn-limit-regression-selectors).

## Stable compaction openings on Responses

The [Responses wire adapter](../crates/engine/src/provider/compaction_opening.rs)
adds a deterministic `[ctx-xxxxxxxx]` label to the first outgoing user text
when it is a recognized compaction handoff. The label hashes that complete
original text. Identical summaries keep identical labels across retries and
appended turns; a changed summary can change the label. The existing Mercury
summary envelope and compatible compaction headers are recognized without
rewriting the saved summary, raw transcript, system instructions, tool results,
reasoning sidecars or session/cache identity.

Stamping happens only on the final selected Responses payload, after checkpoint
selection and credential revalidation. A checkpoint-first payload is unchanged;
an eligible readable fallback is stamped only if selected. Auxiliary Responses
summary requests use the same payload rule. Chat Completions and Messages are
unchanged. An existing immediate `[ctx-` marker is preserved rather than stacked.
This short content label is not a global identifier or a guarantee that a relay
will accept rewritten history. It adds no item-count truncation or new summary
reuse policy; all recovery and active-request fences above still apply. See the
[focused compaction checks](verification.md#compaction-opening-and-boundary-regressions).

## Provider format belongs to the endpoint

Three decisions travel together, but they are not the same setting:

| Decision | Owner | Boundary |
| --- | --- | --- |
| Provider identity and managed authentication | [`ProviderKind` and `Config::endpoint_protocol_editable`](../crates/engine/src/provider.rs) | Generic/API-key endpoints can choose their wire format. Subscription, Portal and specialized providers keep their own protocol/authentication rules; an official OpenAI or Anthropic API key is still a generic endpoint. |
| Generic request format | [`Config.endpoint_protocol`](../crates/engine/src/provider.rs) and the [saved endpoint record](../crates/engine/src/credentials.rs) | `chat-completions`, `responses` and `messages` select the native request body, path, authentication and stream parser. An absent value preserves legacy automatic routing; it is not a new provider kind. |
| Model/group-specific managed route | [`NativeRoute`](../crates/engine/src/credentials.rs) and the [inference route resolver](../crates/engine/src/inference.rs) | Catalog routing stays separate from the generic setting. Carry the endpoint, model, group and options together into native and nested inference. |

The shared [endpoint resolver](../crates/engine/src/provider/endpoint_protocol.rs) replaces only a known terminal wire suffix, preserving a custom base path. Its preview exposes the effective protocol and path, never the key, URL credentials, query or fragment. Request-option validation rejects incompatible saved controls rather than silently clearing them. The [provider implementation](../crates/engine/src/provider.rs) owns body construction and authentication; choosing Messages does not turn a managed bearer credential into an ordinary API key.

The [gateway update parser](../crates/gateway/src/provider/endpoint_protocol.rs) distinguishes an omitted field, explicit `null` and an explicit format. Omission retains the current choice only for the same endpoint; `null` clears the explicit choice. The [admission binding](../crates/gateway/src/provider_catalog.rs) includes an editable explicit format, so queued work cannot silently switch wire after admission. Older absent-field bindings keep their original identity. Desktop endpoint forms and their Save acknowledgements are owned by [models](../crates/desktop/src/models.rs); the [format control](../crates/desktop/src/endpoint_format.rs) is presentation, not another route resolver. See the [format regression selectors](verification.md#endpoint-api-format-regression-selectors) for owner, restart and stale-acknowledgement tests.

The private [SSE input gate](../crates/engine/src/provider/sse_input.rs) keeps an unfinished physical line outside the locked event decoder, which would otherwise reparse that growing prefix on every small input. Ordinary replies and foreground summaries use the same gate after their existing byte admission and timing owners. It preserves byte order and leaves fields, UTF-8 errors, event dispatch and EOF to the decoder. Cooperative yields bound the gate's scanning and source polling, not total downstream parsing or JSON latency; the gate is not constant-memory buffering or a new response-size limit.

## Repetition guards and turn settlement

The engine owns separate [output slots](../crates/engine/src/output_runtime.rs) and [tool guard state](../crates/engine/src/tool_runtime.rs) for each admitted user turn or structured job. No counter is global policy shared by chats. Tool admission is frozen for an advertised batch before siblings run, native leaf results are observed before display transformations, and authenticated nested helpers retain the parent's evidence. Approval, execution-generation, cancellation and work-budget fences still decide whether a call may execute. A refusal is not a landed effect.

Keep these three views distinct:

| View | What it contains | What it does not promise |
| --- | --- | --- |
| Durable raw history | Original assistant entries, recorded tool outcomes and the turn's [bounded, serde-default guard receipts](../crates/engine/src/loop_guard/receipt.rs). | A stop does not rewrite earlier turns or undo effects that already landed. |
| Accepted history | The [receipt-selected projection](../crates/engine/src/history/accepted.rs): a UTF-8-safe visible prefix plus the stop notice, with that entry's tool calls and continuation removed. | It is not a second raw transcript. It is the view used for later model/context/memory input and presentation. |
| Live text | Pieces delivered only after the output guard accepts them. | Earlier accepted pieces cannot be recalled if a stop is detected at finalization. A newly rejected piece is not emitted as live `Text`. |

The [Session coordinator](../crates/engine/src/lib.rs) binds a request's output slot to its raw assistant-entry index before streaming. The slot keeps only the **first newly rejected visible delta** and that original index. When cancellation or redirect drops the inner request future and the Session coordinator reaches normal settlement, settlement drains the slot once before terminal persistence. This is not a persistence guarantee after an outer-task abort or process loss. A missing or non-assistant target fails closed instead of appending to whichever entry happens to be last. Already accepted pieces are not copied into this retention slot. Hidden reasoning, cache-refresh output and unbound direct/structured streams are watched without copying their bodies into raw assistant history. A summary uses a non-entry binding in [summary streaming](../crates/engine/src/provider/summary_stream.rs), so its text cannot trim an unrelated chat row.

An output stop remains a typed, nonretryable partial result through [provider failure classification](../crates/engine/src/provider/output_guards.rs); it does not authorize a retry, route fallback or automatic continuation. Session settlement records the receipt and any observed usage against the physical route that produced it. If a foreground summary stops before chat inference, including while fitting a smaller fallback, that summary's route owns its bill—not the previously selected chat route. Usage that was never received is not invented. Tool settlement separately distinguishes completed, dispatched-but-unconfirmed and not-started work. Cancellation and redirect preserve those identities rather than replaying an uncertain effect. The [lifecycle and output fixtures](verification.md#repetition-guard-regression-selectors) check one receipt/bill across reopen, original-entry retention, no duplicate raw delta and a fresh next turn.

The [gateway projection](../crates/gateway/src/lib.rs) applies accepted text to snapshots and paged transcripts and carries guard metadata through its existing warning/terminal lifecycle. It does not change row, admission or execution identity to disguise a stopped turn.

## Computer-use ownership and cancellation

The [gateway adapter](../crates/gateway/src/cua.rs) owns the pinned driver
contract, attended-local eligibility, approval preview, exact target and capture
bindings. The [engine's trusted stdio session](../crates/engine/src/mcp.rs) owns
the generic MCP process and wire exchange; it does not expose a raw computer-use
tool to the model. The profile gateway, not an individual desktop window, owns
that transport's lifetime.

The state mutex serializes actions. A fresh capture binds both coordinate-only
and token input to the profile, session, actor, route/execution generations,
connection, target and capture serial. Public `som_...` tokens map privately to
the validated driver token. A reconnect invalidates the old binding before
initialization can suspend. Initialization's first `tools/list` and the gateway's
second real refresh remain separate observations; there is no cross-session
schema shortcut.

The [gateway’s pending-read reservation](../crates/gateway/src/cua.rs) removes
the old target and tokens from shared state. Only a successful pure listing on
the same connection can restore them; failure, cancellation or dropping the
read cannot publish a late capture. Input takes the session and invalidates
bindings before its first dispatch await. Cancellation/drop retires the owned
stream. An uncertain or malformed acknowledgement is not proof of no effect:
there is no rollback or automatic replay. A dropped future need not return a
receipt. Recovery requires fresh state and a new decision, not reuse of the old
coordinates or tokens.

The gateway retains both compact serialized-byte checks for captures (8 MiB
before raw-token redaction), the 4096-element cap, and unknown non-token payload
fields. The engine's 2 MiB stdio-line bound is distinct and checked after reading
the line; it is not a pre-read memory bound. The owned-value changes remove
intermediate copies, not public result fields, approvals, limits or RPCs. See
[the user contract](computer-use.md) and [verification](verification.md#computer-use-verification).

## Reconnect and recover

- At startup, the [desktop](../crates/desktop/src/session_catalog.rs) uses one [catalog snapshot](../crates/library/src/catalog_snapshot.rs) for onboarding, project selection, local tabs, the active chat and the sidebar. An explicit window request takes priority over the saved tab and last active chat. Each refresh reads fresh metadata. Remote connections restore their own chat lists.
- The [sidebar](../crates/desktop/src/chat_view/listing.rs) dispatches local catalog searches to a blocking worker immediately, keeping one search active and replacing its single pending query with the newest input. For remote chats it waits 150 ms after the last edit, then requests one listing. Clearing the search or changing the archive filter starts an immediate refresh. A reply can update chats, projects, profiles or errors only while the connection, chat and listing request are still current.
- For a hosted gateway with cursor paging, the [desktop client](../crates/desktop/src/remote.rs) keeps the first occurrence of each chat ID and passes the next cursor back when it reaches the requested limit. A repeated cursor or a page with no new chats ends that listing.
- When replaying a saved Responses turn, the engine preserves the phase of each assistant message, including a progress update before a tool call. Older turns that lack phase information can still be replayed.
- A client disconnect releases its connection. The gateway can continue a turn and serve a reconnecting client. Fetch a current session snapshot if the event cursor falls out of the replay window or belongs to a previous gateway instance.
- Reconnecting does not transfer approval authority. The gateway checks the actor, profile, session, route, workspace and execution generation before accepting an answer. If a queued turn belongs to another workspace, restore that workspace before resuming it. A session's own workspace moves with its profile; an external project directory does not.
- Reopening a chat loads saved native admissions and turn history. A retry of a completed submission can return the original admission ID and terminal receipt. If the gateway can no longer prove the outcome of an in-flight admission, it marks it `unknown` and holds queued work. The attached native client can settle it using the admission and execution generation after checking any external effects. [Recovery procedure](local-runtime.md#recover-a-chat-without-resending)
- Catalog and conversation writers have distinct locks. A busy conversation can return `session_busy` if another process still holds its exclusive conversation lock. [The restart test](../crates/gateway/tests/websocket.rs) exercises these client-facing contracts. Look for `native_turn_survives_reconnect_approval_and_restart_with_rust_history`.

The engine reads `skills.index_desc_limit` from the active profile’s `config.yaml` when listing skills or checking a new description. The default is 60 characters and the maximum is 1024. Full skill reads preserve the original description. Existing descriptions remain usable after the setting changes.

The gateway and desktop launchers consume deployment reporting credentials before registering plugins or starting workers. Only the standalone default-profile gateway starts the sender. It reports the owner’s cached readiness to the configured receiver. [Deployment status reports](../crates/gateway/README.md#deployment-status-reports)

## Dependency direction

The [language resolver](../crates/engine/src/language.rs) supplies locale defaults for desktop and terminal help. Desktop owns the [translation catalog](../crates/desktop/src/i18n/catalog.rs) and applies it at presentation boundaries. Keep identifiers, credentials, model names and user text out of translation lookups. System instructions ask the model to follow the script of a Chinese request unless the user specifies otherwise. This avoids imposing a desktop preference on other clients of the same gateway.

[History search](../crates/engine/src/history_search.rs) uses literal substring matching for queries containing Han characters. This can scan more rows than the normal full-text index. The same authorized conversation list, role filters, page limits and snippet boundaries apply. The two scripts are searched as written without conversion.

- The desktop and the gateway bundler assemble features. The bundler registers the stock adapters in [bundled.rs](../crates/gateway/src/bundled.rs). The core target starts at [lib.rs](../crates/gateway/src/lib.rs), although its manifest lives in [gateway/core](../crates/gateway/core/Cargo.toml).
- Engine and storage are foundations. They can use focused lower-level crates and shared support. They stay independent of the desktop, gateway, Python host, Telegram transport, and concrete plugins, including through a helper crate.
- Stock messaging adapters can use shared support and the gateway messaging API. The gateway core and stock adapters stay independent of concrete stock adapter crates. The shared Telegram transport is distinct from stock message delivery. Teams access checks use the governance library, not a native memory engine. The bundler is the place to connect multiple stock adapters. A crate nested inside one adapter can serve that adapter. Shared lower-level code can live under `crates/support/`.
- The optional [ACP adapter](../crates/plugins/acp/src/lib.rs) translates editor messages and runs editor-provided MCP children. The gateway binds their tool requests to the submitting connection. The engine checks that grant on each call and keeps the editor's frozen tool list separate from ordinary native chat.
- The [CLIProxyAPI provider](../crates/providers/cliproxyapi/Cargo.toml) registers through the engine provider catalog and runs independently of the desktop and gateway hosts. A concrete provider builds on the foundations only: [the crate boundary check](../scripts/check_crate_boundaries.py) fails one that reaches the desktop, the gateway, an adapter or another integration. Its [launcher crate](../crates/providers/cliproxyapi-launcher/Cargo.toml) composes each host with the provider.
- The [profile importer](../crates/library/src/import/preview/messaging.rs) records messaging sources for review. It checks package availability and provenance against the destination profile through the engine. A [platform registration](../crates/python-host/README.md#contribution-lifecycle) describes a plugin contribution. Only a gateway transport can accept or deliver a message. See [package migration and Labs](../crates/gateway/ADAPTER_CONTRACT.md#package-migration-and-labs).
- The Python host owns the direct PyO3 dependencies. It runs separately for embedded CPython plugins. The desktop and gateway use the existing process boundary.
- Source ownership follows responsibility. The desktop and bundled gateway entry points assemble the runtime. Profile ownership and shared messaging live in gateway core, and platform implementations stay in their adapter crates. A focused split can live beside its owner or under the existing adapter or shared support area.

Split a responsibility inside its owning crate first. The gateway resolves a session and captures its transcript. [Session export](../crates/gateway/src/session_export.rs) receives that data and renders or redacts it without calling back into the runtime. Both save and export use the same document builder. A new crate makes sense when a component needs independent consumers or a separate build boundary.

The [layer checks](../tools/pitlord/README.md#layer-regressions) protect selected modules inside gateway, engine and desktop. Keep server transport and dispatch above gateway services, execution above engine protocols and persistence, and desktop views above state and gateway communication. Update the module paths and tests when moving a boundary. During review, check whether an optional feature belongs in a plugin and whether disabling it leaves native chat usable. The graph cannot decide this from file size or imports.

The optional Warlock feature links the repository operations through engine support. The engine provides the selected checkout and profile approval. Opt-in MCP runs through a gateway-owned stdio process that receives that same checkout and uses the same approval dialog. The gateway exposes the command and capability inventory. [Use Warlock](warlock.md)

## Related docs

- [Find the code and test for a change](maintainer-map.md)
- [Profile configuration and operational recovery](local-runtime.md)
- [Architecture decisions](decisions/INDEX.md)
- [Implementation and test coverage](verification.md)
- [Architecture checks](../tools/pitlord/README.md)

## Notes

Cargo supplies declared production and build dependency edges, including aliases and optional or target-specific declarations. Source-level rules use specific Rust relationship evidence. Tests cover authority and state transitions such as reopen and retry.
