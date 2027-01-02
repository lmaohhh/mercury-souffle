# Mercury configuration and build reference

[Mercury documentation](INDEX.md)

## Purpose

Find detailed platform setup, provider, plugin, and build instructions after getting started with Mercury.

## Overview

Start with [first chat](first-chat.md) or [switch from Hermes](migrate-to-mercury.md) for basic setup. Use this page when you need to configure or build the app.

## About the downloads

Mercury’s updater is in **Settings › About**. When enabled, automatic checks run at startup and every six hours, including scheduled prereleases if selected. The app checks the downloaded package’s SHA-256 before opening it; you finish installation. See [upgrade and recovery](local-runtime.md#upgrade-an-existing-installation).

The tag-triggered [Build workflow](../.github/workflows/build.yml) is check-only; the gated Zen 4 workflow owns the Windows installer. Separate [PR checks and focused workflows](development.md#what-ci-runs) supply Windows/Linux evidence; a successful workflow title does not establish that a packaged window was tested. macOS CI and release packages are deferred in this fork. Its implementation and local signing/notarization scripts remain in source, not a current release promise. Windows signing depends on the release credentials available to CI. For the Linux tar archive, install WebKitGTK 4.1, GTK 3, and the X11 keyboard library (`libxkbcommon-x11-0` on Ubuntu). The Debian package declares these dependencies.

Soufflé does not collect or upload activity counters or frame timings. Token and cost totals stay in the local usage ledger. The Teams access-control library remains covered by the [governance notice](../RELIQUARY-NOTICE); the native memory engine and its stores are not part of Soufflé.

**Settings → Providers → Accounts → Create Nous guest account** requests an optional trial on eligible installations. Launching the app checks eligibility locally; it does not register a guest. Existing sign-ins remain separate. Plugin catalog updates are still **on** by default at launch and daily. Change **Settings → Advanced → Update plugins automatically** to opt out. **Settings → About** checks [Soufflé releases](https://github.com/lmaohhh/mercury-souffle/releases), not the upstream application.

### Moving a chat between projects

Close the chat before using the gateway’s [`catalog.session.move`](../crates/gateway/README.md#supported-operations). Choose a destination project or pass `project_id: null` to move out of all projects. Mercury checks both scopes and preserves the transcript, files and branch history.

### Profile memory

**Settings → Memory & Context** controls two independent Markdown files: `memories/MEMORY.md` for agent notes and `memories/USER.md` for preferences. **Automatic** and **Markdown notes** use only those files. Choosing an installed Python provider or **External (MCP)** keeps enabled notes available alongside that provider. Turn off either target to withhold it, or choose **Off** to disable persistent memory without deleting notes, history or the persona.

A chat pins its notes on the first request. Saving a note does not rewrite that prompt, even after restart. Start a new chat or refresh the idle chat’s context to pick up edits. Compaction also refreshes the notes. Disabling a target takes effect without a refresh.

**Ask before saving notes** (`memory_write_approval`) defaults to off. Manual tool mode still asks; **Memory tools** off makes the notes read-only to the model. Unattended edits and removals wait for private review. A selected Python provider can receive committed agent edits, including the previous entry for a replacement or removal. No existing file is copied wholesale and MCP tools are not invoked automatically. See the [gateway provider guide](../crates/gateway/README.md#profile-memory-provider).

## What's in it

- **Chat:**
  - streamed Markdown, tool approvals;
  - `@file`, `@folder`, `@diff` and `@url` references;
  - attachments (text, images, and WAV or MP3 clips for models that accept audio), a prompt queue, branches, group chats and subagents;
  - chats in their own windows, with the chat list kept in sync across windows.
- **Long chats:** older messages are summarized when a chat outgrows the model. The saved chat stays whole.
- **Accounts and models:**
  - Nous Portal, OpenAI Codex, xAI, MiniMax and Qwen device sign-ins;
  - API keys, custom endpoints;
  - model picker, reasoning presets;
  - configure the remote gateway's provider from the connected desktop over its authenticated JSON-RPC connection.
- **Capabilities:**
  - skills and MCP servers (HTTP, stdio, OAuth 2.1);
  - the plugin catalog, with Agent Plugins v1 packages running natively;
  - Python plugins, run in the built-in Python interpreter.
- **Routines (cron):** templates, scripts that collect data or are the whole job, monitors that run only on a change, a sidebar section with countdowns, and one chat per routine that streams its run live. **Save paused** keeps a new routine without scheduling it until you resume it.
- **Pages:** artifacts (with HTML preview in the OS webview), messaging, webhooks, profiles, agents, command center, star map.
- **Floating windows:**
  - HUD mode with native frosted glass, idle fade and click-through;
  - quick entry (⌘⇧Space);
  - a desktop pet with AI pet generation.
- **Voice:** Windows/Linux microphone dictation, conversation and wake recognition use [TinyASR](native-voice.md). Gateway voice notes use TinyASR on every platform, including macOS; select and explicitly install/apply the profile's pack and shared Silero VAD under **Settings → Voice** before recognition. Inference never downloads or repairs assets. The applied `tinyasr_language` in `voice-settings.json` is independent of macOS `locale`, which continues to control installed Apple Speech microphone recognition. Existing custom wake phrases are preserved. Per-language custom wake phrases are stored in the bounded `wake_phrase_overrides` map; an empty value selects that language's localized default. Existing global custom fields remain an unassigned fallback until explicitly adopted or overridden for a language.
- **Connections:** local and remote gateways (token or OAuth), SSH, Hermes Cloud discovery.

[Feature parity](../FEATURE_PARITY.md) compares desktop workflows and gateway methods with upstream. A local feature can work even when the corresponding stock RPC is unavailable.

The [backend parity plan](../BACKEND_PARITY_PLAN.md) gives contributors the implementation order and acceptance checks for Mercury’s gateway, runtime, and clients.

## Computer-use driver

The [computer-use guide](computer-use.md) describes the attended local-chat
surface and its approvals. Source builds target `cua-driver` **0.88.2**. With no
owned packaged receipt, set all three values before starting the gateway:

```text
MERCURY_CUA_DRIVER_PATH=C:/path/to/cua-driver.exe
MERCURY_CUA_DRIVER_PACKAGE=cua-driver
MERCURY_CUA_DRIVER_VERSION=0.88.2
```

Use an absolute path to the existing executable. Mercury does not search PATH,
accept arbitrary MCP arguments, or fall back to another version. The fixed
argv is `mcp --legacy-mcp`; the child receives a cleared environment. An adjacent
owned receipt takes precedence over inherited metadata, and an invalid receipt
fails closed rather than selecting the environment's binary.

The Windows package places these files in `Mercury/cua-driver/`, adjacent to the
app. The [payload stager](../scripts/cua_payload.py) owns the exact archive
SHA-256, release commit, member sizes, and notice provenance.

| Files | Purpose |
| --- | --- |
| `cua-driver.exe`, `cua-driver-uia.exe` | Main driver and UI Automation helper; signed PE files |
| `cua_driver_sdk.dll`, `cua_driver_node_runtime.node` | SDK and Node runtime; also signed PE files |
| `cua_driver_abi.h` | Required archive ABI header |
| `LICENSE`, `THIRD_PARTY_NOTICES.md` | Required supplier notices |
| `mercury-cua-supplier.json` | Archive size, required-member inventory and notice source/blob/hash/size provenance |
| `mercury-cua-driver.json` | Owned package receipt |

Staging verifies the whole pinned archive, all four PEs' valid Cua AI, Inc.
Authenticode signatures, the notices, and the exact version output. The receipt
retains the six top-level fields `package`, `version`, `binary`,
`archive_sha256`, `release_commit`, and `files`. Its file hashes cover the five
archive members, both notices, and the supplier record. The gateway checks the
pin, required coverage, safe relative paths and every recorded file hash before
enabling the packaged driver; it does not repeat the stager's signature probe.
The old cursor-theme directory is not part of the 0.88.2 required layout.

These are the checked-in migration and packaging contracts, not evidence that a
new installer is available. PR55 native, performance, and release checks remain
pending. See [check-only versus release evidence](development.md#check-the-pinned-driver-without-building-an-installer).

## Local video previews

Build Desktop with `cargo build --locked -p mercury-desktop --features video-frames`. For the desktop launcher use the same feature on `mercury-cliproxyapi-launcher`. Install FFmpeg on PATH. Both builds leave video support off by default.

In a local chat, select a model whose current catalog entry confirms image input. Attach or drop an MP4 up to 4 MiB. The [optional video plugin](../crates/plugins/video/src/lib.rs) samples up to six frames about two seconds apart from the first twelve seconds. It builds one JPEG in chronological order from left to right, then top to bottom. Short clips can yield one frame. The preview omits audio, later footage and motion between samples. Some MP4 codecs and large frames are unsupported. Decoding has a ten-second timeout.

Review the image and selected model before sending. [Desktop](../crates/desktop/src/attachments/video.rs) adds the JPEG to the draft under the normal file and message limits. Preparation sends no request. The source video stays local. Sending uses the normal image route, including eligible Responses models and the configured provider policy. A model or draft change during sampling discards the result.

## Team gateways

Desktop can connect to multiple gateways. Each gateway accepts its enrolled owner's OAuth login. The stock Teams plugin adds member enrollment and role-based access over General, project, Bot and Group chats. An owner must enable member admission. Grants apply to specific scopes. Host shell access and unrestricted tool execution stay outside ordinary member access. Teams works independently of persistent memory. [Gateway setup](../crates/gateway/README.md#teams-member-profiles) · [Teams and governance spec](../docs/teams-governance-spec-2026-12-02.md)

## Endpoint API format

Choose the API your endpoint actually serves. A model name is not an API contract. Ordinary custom endpoints and API-key providers, including official OpenAI and Anthropic keys, expose **API format** under **Settings → Providers → Custom Endpoints** or **API keys**.

### Choose a format and check the path

| API format | Request suffix | What the choice means |
| --- | --- | --- |
| **Chat Completions** | `/chat/completions` | Use the endpoint's Chat Completions wire. |
| **Responses** | `/responses` | Use the generic Responses wire, not a Codex subscription. |
| **Messages** | `/messages` | Use the Anthropic Messages wire. |
| **Automatic (unchanged)** | Existing URL-based default | Keep the previous routing rules; no explicit override is stored. |

**Reset to automatic** clears an explicit choice. Opening the form or saving it unchanged does not force Chat Completions. The preview shows the effective format and `POST` path, never a credential. An explicit choice replaces only a terminal `/chat/completions`, `/responses` or `/messages` suffix; it preserves custom prefixes and does not rewrite the saved base URL or key scope.

For example, with **Responses** selected:

| Saved base URL | Previewed request path |
| --- | --- |
| `https://example.test` | `/v1/responses` |
| `https://example.test/custom/v9/messages` | `/custom/v9/responses` |
| `https://example.test/responses` | `/responses` |

A host-only address gets `/v1`; an explicit root path stays at the root. Generic Responses uses optional Bearer authentication and discovers sibling `/models`, not the Codex subscription catalog. See the [route implementation](../crates/engine/src/provider/endpoint_protocol.rs) and [format regression cases](../crates/engine/src/provider/tests/endpoint_protocol.rs).

### Test, save, or leave the form

1. Enter the endpoint URL, key and model ID. A loopback server may accept an empty key.
2. Choose the format and inspect the path preview. **Test connection** on Custom Endpoints, or **Discover models** on API keys, reads the model catalog; neither tests inference. **Choose model** fills the draft. If discovery is empty or unavailable, type the model ID yourself.
3. Choose **Save**. Format buttons, model picks and connection tests alone do not save or switch the endpoint. Choosing an existing saved endpoint is different: it intentionally puts that endpoint in use.

When Save applies settings to a gateway, Desktop commits the saved record and preferences only after the matching successful acknowledgement. A connection-test result is not that acknowledgement. A refused apply leaves the previous saved record intact; another catalog refresh does not make the failed Save succeed. If the gateway is busy, let running and queued work finish before saving again. Work already admitted is not silently moved to another wire, and a changed explicitly selected endpoint can require reselection.

**Cancel**, leaving the form or changing settings pages discards unsaved edits and retires late Save acknowledgements. It cannot undo a gateway write that already landed. If you cancelled a Save already in flight, check the provider in use before sending; do not treat Cancel as a remote rollback. The [Save/Cancel tests](../crates/desktop/src/models/save_tests.rs) and [busy-save cases](../crates/desktop/src/models/save_task_tests.rs) cover these boundaries.

If Save reports an unsupported generation control, change the named control before retrying. Mercury reports the conflict rather than erasing saved settings to make the new format fit.

### Managed formats and saved choices

OAuth/subscriptions, OpenCode Go, Command Code and CLIProxyAPI keep their own routing, authentication and specialized controls. Their generic format buttons are read-only. An unresolved CLIProxyAPI format is labeled as model/group-managed until its catalog resolves it; use [proxy groups and overrides](#cliproxyapi), not a generic format override.

**Agents → Providers** for the current window uses the same draft lifecycle. Another agent's form writes only that agent's store with **Add endpoint**; Cancel/reopen discards its draft without changing this window's provider.

A saved explicit choice belongs to the endpoint and survives key rotation, reopening and gateway restart. Its optional typed `endpoint_protocol` field is separate from catalog `NativeRoute` metadata and model generation options. Old records without the field retain Automatic and opaque native metadata; there is no need to resave them to preserve their route.

## CLIProxyAPI

Mercury releases use the desktop launcher from the `mercury-cliproxyapi-launcher` crate. It registers the stock provider plugin with the engine and starts the Mercury desktop. The stock `mercury-gateway` and `mercury-desktop` crates build independently.

Under **Providers → Custom Endpoints**, choose **CLIProxyAPI** under **Add an endpoint**. Enter the proxy URL and its client API key, then choose **Test connection**. The default URL is `http://127.0.0.1:8317/v1`. Mercury reads the proxy's public catalogs for context and output limits, image input, and supported reasoning levels. The model picker groups models by provider and uses the appropriate Chat Completions, Anthropic Messages, or Responses protocol.

For a **Local** connection, saving or selecting a CLIProxyAPI endpoint applies its typed settings through the private same-user native owner control, not generic `provider.set`. For a provider-changing apply, the owner refuses active or queued work and saves the active selection before acknowledging it. An already-matching owner keeps its existing typed routing state without a rewrite. An explicitly empty client key stays empty across restart; ordinary reconnect does not restore an older key. The desktop commits a Save only on its matching acknowledgement. Cancel discards the form and any late acknowledgement, but does not roll back a gateway write that has already landed.

Add a **Management key** to group models by the upstream providers that serve them. A shared model appears under each provider. The management pass reads credential listings, sampled model lists, and model definitions. Mercury falls back to public grouping if management is unavailable and stops checking a key after the proxy rejects it with HTTP 401.

Use **Group overrides** to name a group, replace its membership with case-sensitive shell patterns, or choose its protocol. Apply the override in the group editor and save the endpoint. Select a model in a specific group to use that group's protocol. The **Default route** uses Chat Completions when the model's providers use different protocols.

Set a **Billing gateway URL** and key to route inference through that gateway. Mercury continues to discover models from the proxy, then filters each group against the billing gateway's model list for its key. A group can have its own billing key. When that group declares a key variable in YAML, its route needs that variable even if the default billing key is available. Groups with their own working keys can still serve when the default key is unset. CLIProxyAPI source and billing endpoints accept HTTPS and private-network HTTP addresses.

For a headless gateway with CLIProxyAPI, run the launcher crate's gateway binary with the standard Mercury gateway arguments.

```bash
cargo run --locked -p mercury-cliproxyapi-launcher --features gateway --bin mercury-cliproxyapi-gateway -- gateway
```

Set `MERCURY_PROVIDER_KIND=cliproxyapi` along with `MERCURY_BASE_URL`, `MERCURY_API_KEY`, and `MERCURY_MODEL`. Optional settings go in the `MERCURY_CLIPROXYAPI_SETTINGS` environment variable as JSON.

```json
{
  "management_api_key": "your-management-key",
  "billing": {
    "base_url": "https://gateway.example/v1",
    "api_key": "your-billing-key"
  },
  "groups": {
    "xai": {
      "api_mode": "codex_responses",
      "billing_api_key": "your-xai-billing-key"
    },
    "fast": {
      "display_name": "Fast models",
      "models": ["gpt-*-mini", "claude-haiku-*"],
      "api_mode": "chat_completions"
    }
  }
}
```

All three settings sections are optional. You can also use the upstream plugin's `cliproxyapi.instances` section in the Mercury profile's `config.yaml` and supply its key variables through the profile's `.env`. Named instances are available as `cpa-<name>`, with a provider group suffix such as `cpa-main-devin`. Use `model.provider` and `model.default` to select a named default. The imported selection also honors `model.api_mode` and `model.base_url` when supplied. Set `model_overrides` or `catalog_provider` under `providers.<CPA profile name>` to override or fill in model metadata. Set `CPA_LOCAL_API_KEY` and optionally `CPA_LOCAL_BASE_URL` for the `cpa-local` instance. An unset key keeps that endpoint visible for setup.

CLIProxyAPI reads the profile’s `.env` each time it loads settings. The `reload.env` RPC rereads that file and reports how many values are new or changed since the last reload for this profile. It leaves running sessions, the process environment and child processes unchanged.

Native clients can list the current provider and saved CLIProxyAPI endpoints with `model.options`. Pass a provider or group handle from that response to `session.create` or the session model update. Clients can also use `generation_options.provider_group` to choose a group on the selected endpoint. Provider-admin clients save a provider key with `model.save_key` (sealed in the credential store, never echoed back; the reply carries the refreshed provider row and the at-rest storage policy) and clear one with `model.disconnect`, which refuses when nothing is stored for the slug. Both writes share `provider.set`'s provider-admin gate and, for the active provider, its busy gate.

Mercury saves the catalog after discovery, including group membership, model limits, and routing metadata. Startup loads it from disk. A new billing route can reuse the source catalog when it shares the proxy URL, client key, and management key. Opening the model picker or calling `model.options` refreshes a catalog after 30 seconds, with the saved list available if the refresh fails. A successful empty catalog clears the old models. When moving from Python, run discovery once to warm Mercury's credential-scoped cache. Choose **Refresh** in the model picker or pass `{"refresh":true}` to `model.options` to reload immediately.

## Command Code

Under **Providers → Accounts → Command Code** (or **API keys → Command Code**), paste a Command Code API key and choose **Discover models**. The catalog at `https://api.commandcode.ai/provider/v1/models` is public, so discovery works before a key is entered; inference still requires one. Each model lists `supported_endpoints` (`/chat/completions`, `/responses`, `/messages`) and Mercury routes to the matching native wire — Responses for `gpt-*`, Messages for `claude-*`, Chat Completions otherwise — and saves that route with the endpoint so compaction, plugin inference, and remote sessions reuse it. A `400 unsupported_model` re-resolves the route once from the catalog. Command Code takes `Authorization: Bearer` on every route, including Messages, and Mercury adds `anthropic-version` there.

### Zero Data Retention

Command Code only enables Zero Data Retention per request through an `x-cmd-zdr: 1` header; without it the default retains prompts for up to 30 days and free models may be used for training. Mercury therefore exposes a labeled **Zero Data Retention** switch, **on by default** for a new endpoint, and sends the header on every inference, compaction, plugin-structured, and delegated request. The provider label and model rows show **ZDR enforced** or **ZDR off**. Because ZDR is fail-closed, a model with no ZDR-capable upstream refuses the request with `422 cmd_zdr_no_providers`; Mercury names the model, links the ZDR docs, and lets you turn ZDR off for that model or pick another — it never silently downgrades. On some models ZDR routes to a pricier upstream at pass-through cost and meters at default plan usage, and it only accepts client-executed `function` tools (all Mercury sends). The setting travels to a remote gateway through `provider.set` and survives a restart.

```bash
# Headless: ZDR is on unless disabled.
MERCURY_PROVIDER_KIND=commandcode
MERCURY_API_KEY=...                     # or COMMAND_CODE_API_KEY / CMD_API_KEY
MERCURY_MODEL=claude-sonnet-5-5         # default: deepseek/deepseek-v4.1-flash
MERCURY_COMMANDCODE_ZDR=0               # or CMD_ZDR=0 to accept the default retention posture
```

`MERCURY_COMMANDCODE_ZDR` wins over `CMD_ZDR` for an environment-configured provider. A saved endpoint keeps its own retention setting. There is no usage or credits API; `provider.usage` reports that it is unavailable and billing lives in Command Code Studio (`https://commandcode.ai/studio`). A `403 upgrade_required` is surfaced with that link.

### Provider fallbacks

In **Settings → Model → Provider fallbacks**, add backup models in priority order for chat, messaging, and scheduled jobs. Room model pins and scheduled job provider pins take precedence. A messaging chat opened in Desktop names the model its route runs: the pinned room model, otherwise the chat's own `/model` pick, otherwise the profile default. When a saved pick's endpoint no longer loads, the composer keeps that pick's name and says the endpoint changed instead of showing the profile default. Reading it starts no turn and leaves the profile's model alone. A fallback can use the current provider or a saved endpoint with its own credentials. For CLIProxyAPI routes, choose a provider group to use its credentials and routing settings. Leave the protocol on **Discover automatically** to use model discovery or choose the protocol explicitly. Delegation can inherit the chat chain or have its own.

Mercury tries the next route on authentication, quota, connectivity, or provider availability failures before the current request has streamed text. Completed tool calls stay in the conversation. A new turn starts with the primary route again unless the provider has declared a rate-limit window through `Retry-After`.

Headless clients can set `fallback_providers` and `delegation_fallback_providers` in the profile's `agent-settings.json`. Each entry contains a `provider` target (`chat`, `endpoint:<saved ID>`, `account:<managed account ID>`, or a named `cpa-<name>[-<group>]` route), a `model` ID, and optional CLIProxyAPI `provider_group`, `api_mode`, and `base_url` fields. Omit the delegation setting to inherit the chat chain, or set it to an empty list to use only the configured delegation provider. Mercury also imports named CPA entries from the profile's YAML `fallback_providers` and `delegation.fallback_providers`. A native chain configured for the same scope takes precedence.

### Using a Devin subscription

Sign in to Cognition from CLIProxyAPI. On Windows, run the login command from your CLIProxyAPI installation and use the config file that the proxy normally runs with.

```powershell
.\cli-proxy-api.exe -config .\config.yaml -devin-login
```

Start the proxy with the same config, then enter its URL and client API key in Mercury. Choose **Test connection** and select a `devin/...` model under **Devin**. CLIProxyAPI holds the Cognition login and sends requests through the Devin credentials configured in the proxy. Your Cognition plan governs model access and usage. Leave the billing gateway URL blank for a direct connection to CLIProxyAPI. Add a separate **Management key** to check account health and quota from local chat.

| Command | Result |
| --- | --- |
| `/cpa` | Account health by provider for each configured CLIProxyAPI instance |
| `/cpa current devin` | Devin account state, cooldowns, request counts, and last recorded quota for the current proxy |
| `/cpa quota current devin` | Live Devin daily and weekly usage, resets, and plan when the vendor supplies them |

Use a saved endpoint's name with spaces replaced by hyphens, or its endpoint ID, in place of `current`. Devin live quota requires CLIProxyAPI v7.3.2 or newer so the proxy can fill in the provider token in the request body. Account reports show short labels, quota, and plan. The provider token stays in CLIProxyAPI.

### Live quota and messaging

`/cpa quota` shows usage. Run `/cpa quota <endpoint> [provider]` to check one proxy, optionally limited to one provider. Available adapters include Claude, Codex, xAI, Antigravity, Devin, Kimi, and quota plugins advertised by CLIProxyAPI, such as Kiro. Use `plugin` to select all quota plugins or the specific provider name to select one. Set `status_enabled: false` under `cliproxyapi` in the profile's `config.yaml` to disable `/cpa` while keeping model discovery and inference active.

Operators can run the same `/cpa` commands through Mercury's stock Discord, Telegram, Slack, and WhatsApp connections. Discord takes the arguments in its optional `args` field. Slack uses the `/cpa` command from Mercury's app manifest and also accepts `!cpa` in messages. Update the Slack app manifest to add the slash command to an existing installation. Discord and Slack slash results are private to the requester. Telegram and WhatsApp reply to the command in the source conversation.

On stock Telegram, `/model` opens the endpoint and provider-group picker. `/model --refresh` reloads the current proxy catalog and refreshes a saved endpoint when you open it from that picker. Use `/model show <saved endpoint ID> --refresh` to reload a saved proxy. Selection applies to the conversation where you opened the picker. An operator can set the profile default for new conversations with `/model <model ID> --provider <route> --global`.

For Telegram configured through the desktop's manual setup, add the allowed users who can run `/cpa` to **CLIProxyAPI operators** under **Messaging → Telegram**. The headless setup accepts the same grants through `gateway telegram configure --cpa-operator-id ID`.

## Optional model runtimes

| Adapter | Support |
| --- | --- |
| [Named mixtures](../crates/plugins/moa/src/lib.rs) | Optional Rust adapter and [one-shot runner](../crates/plugins/moa/examples/mixture.rs) for saved endpoints with structured output. No chat command or automatic startup. |
| Codex app-server runtime | Unavailable in this adapter. |
| Subscription proxy | Unavailable. This adapter starts no listener. |

Create `moa.json` in the selected Mercury profile. Replace each example ID with a saved endpoint ID from that profile and each model with a model available there. Use reviewed presets, explicit `endpoint:<id>` targets with saved keys, and model IDs without `opencode/` or `opencode-go/` prefixes. Endpoint groups and keyless routes are excluded.

```json
{
  "default_preset": "review",
  "presets": {
    "review": {
      "reference_models": [
        {"provider": "endpoint:first-id", "model": "first-model"},
        {"provider": "endpoint:second-id", "model": "second-model"}
      ],
      "aggregator": {"provider": "endpoint:first-id", "model": "summary-model"}
    }
  }
}
```

Run from the checkout. Each advisor receives the question, then the aggregator receives the question and successful answers. These requests may incur provider charges. Leave out the final name to use the default preset.

```sh
echo "Compare these alternatives" | cargo run --locked -p mercury-moa-plugin --example mixture -- /path/to/profile review
```

The runner accepts one to eight distinct advisor slots, a question up to 32 KiB and answers up to 16 KiB each. It offers no tools. It prints ordered advisor outcomes, aggregation status and the final answer as JSON. No usable advice skips aggregation. A missing final answer returns a nonzero exit code. Outcomes count logical slots. Token costs and provider retries are outside this report. Rust callers can cancel in-flight work through `Presets::run`. Cancellation cannot undo a request already accepted by the provider.

## Python plugins

Mercury runs compatible Python plugins (`plugin.yaml` and `__init__.py` with `register(ctx)`) using the bundled interpreter. Check the [plugin SDK contract](../crates/engine/assets/plugin-sdk-contract.json) or `plugins.list` for supported registrations and when they take effect.

- `mercury-python-host`, a small Rust program, embeds CPython through [PyO3](https://pyo3.rs). Each enabled Python plugin runs in its own host process, so a crashing plugin can't take the app down.
- Each package ships a pinned, checksummed CPython 3.13 runtime from [python-build-standalone](https://github.com/astral-sh/python-build-standalone), with tests, IDLE, Tk and headers removed:

  | Platform | Interpreter library | Where it ships |
  | --- | --- | --- |
  | Windows | `python313.dll` | `python\` next to `Mercury.exe` |
  | macOS | `libpython3.13.dylib` | `Mercury.app/Contents/Resources/python` |
  | Linux | `libpython3.13.so.1.0` | `lib/mercury/python` |

- A plugin can register tools, slash commands, hooks, a memory provider, system prompt sections and `@` references. Prompt sections and references take effect at the next prompt snapshot. Mercury records a Python messaging platform registration without starting a native adapter.
- Mercury keeps its own provider API key and CLIProxyAPI settings out of plugin processes, including when a plugin's own configuration names one of those variables. Python plugin code sees the rest of the app's environment, so a tool whose `requires_env` names a variable you exported still appears. A stdio MCP server that a plugin declares starts with less, as in Hermes Agent: `PATH`, `HOME`, `USER`, `LANG`, `LC_ALL`, `TERM`, `SHELL`, `TMPDIR`, `XDG_*`, the Windows system and location variables, `HERMES_HOME` for the profile, and the `env` and settings the plugin configures.
- Its tools run beside each other, so a slow one does not hold up other chats. Cancelling a reply stops an async tool at its next `await`; Python cannot interrupt one that blocks.
- A desktop page (`desktop/plugin.js`) opens from **Capabilities › Plugins** in a web view without network, files or access to your chats. It gets React and the page part of the plugin SDK. Docked panes, themes, command palette and composer extensions remain unsupported.
- Tool hooks include `pre_tool_call` (which can block a call), `transform_tool_result` and `post_tool_call`. The host also supports `on_session_end` and `on_session_delete`.
- Approved Python dependency declarations are installed as wheels into a package generation in the plugin's data folder. Plugin entry points load when the harness uses the plugin.
- An import of an unavailable private Hermes module fails activation. Check the reported compatibility details or run that plugin through a compatible upstream installation.

The [Python host reference](../crates/python-host/README.md) documents process startup, protocol versioning, framing, cancellation, and verification.

With the catalogue's **Plan mode** plugin enabled, new chats start with Plan Mode off. Use `/planmode on` in the chat you want to plan in, `/planmode status` to check its state, and `/planmode approve` or `/planmode off` to leave it. While it is on, write the plan under that chat's workspace `.hermes/plans/` directory.

**Google Workspace via gwscli** uses a standalone `gwscli` install. If the app cannot find it, set `gwscli_path` to the executable's absolute path in the plugin settings. Use `/gwscli` to check the accounts the plugin sees. Mercury asks for a one-time confirmation for the writes and reads the plugin marks for approval.

### Catalog plugin provenance

Mercury records each catalog plugin's HTTPS repository, pinned commit, package subdirectory, and checkout fingerprint. For Python plugins it also records the requirements and the selected wheel installation's fingerprint. The profile owns the admission policy at `plugins/policy.json`. A profile without this file has no dependency approvals or revocations.

To approve Python dependencies, add a `dependency_approvals` entry for the reviewed plugin name, repository, commit, subdirectory, and exact requirement list from the package manifest. Use an empty `subdir` for a package at the repository root. A dependency approval covers the declared requirements at that pin. The wheel installer resolves them and Mercury fingerprints the resulting generation.

```json
{
  "dependency_approvals": [
    {
      "name": "example",
      "source": {
        "repository": "https://github.com/example-org/example-plugin",
        "commit": "0123456789abcdef0123456789abcdef01234567",
        "subdir": ""
      },
      "requirements": ["example-lib==1.0"]
    }
  ],
  "revocations": [
    {"kind": "plugin", "name": "retired-plugin"}
  ]
}
```

A source revocation uses `{"kind":"source","repository":"https://github.com/example-org/example-plugin"}`. Add `commit` to restrict it to one revision across that repository's plugin packages. Write policy changes with an atomic file replacement or the engine's `plugins::write_policy` API. The gateway's `plugins.list` reports the policy and artifact status separately from the saved enabled preference.

In **Capabilities › Plugins**, open a plugin review and choose **Check compatibility**. Mercury inspects the pinned package in temporary storage. The review names unavailable desktop contributions and offers installation when the package has a supported part.

The desktop checks the catalog at launch and the gateway checks daily. Automatic updates require matching provenance and a reviewed catalog pin for the same repository and subdirectory. A failed update keeps the installed copy. Disabled plugins stay disabled. A withdrawn package stays installed and stops receiving updates.

In **Messaging**, Feishu / Lark, Weixin / WeChat and QQ Bot point to catalog packages. Review each package and authorize it again in the destination profile where supported. These entries provide no native connection. Mercury skips upstream Labs settings and credentials for DingTalk, WeCom and Yuanbao. See [migration limits](../docs/limits.md#boundaries-that-affect-operators).

Reinstall a legacy plugin from a reviewed catalog pin to record its evidence. Back up any local source edits before reinstalling a drifted plugin. If a package moves to a new repository or subdirectory, review the new source and uninstall the old package before installing from the new pin.

## Build from source

Install the latest stable Rust (`rustup update stable`), Git, and [Zig 0.16.0](https://ziglang.org/download/). Put `zig` on `PATH`, or set `ZIG` to its absolute executable path. The `embedded-herdr` feature builds the pinned Herdr terminal core into Mercury; the Python plugin host is a separate binary that must be built beside the desktop executable.

Platform prerequisites:

- **macOS (Apple Silicon):** install Xcode Command Line Tools with `xcode-select --install`.
- **Linux (x86_64):** install a C/C++ compiler, `pkg-config`, `curl`, `rsync`, and the development libraries used by the [CI workflow](../.github/workflows/build.yml). On Ubuntu 24.04:

  ```bash
  sudo apt-get update
  sudo apt-get install -y build-essential pkg-config curl rsync \
      libxkbcommon-dev libxkbcommon-x11-0 libwayland-dev libdbus-1-dev libasound2-dev libfontconfig1-dev \
      libgtk-3-dev libwebkit2gtk-4.1-dev libsoup-3.0-dev libjavascriptcoregtk-4.1-dev libxdo-dev
  ```

- **Windows (x64):** install Visual Studio 2022 Build Tools with **Desktop development with C++** and a Windows SDK, use the `stable-x86_64-pc-windows-msvc` Rust toolchain, and install the Microsoft Edge WebView2 Runtime. Git for Windows must provide `sh.exe` on `PATH` for shell commands. Run the Windows commands below in PowerShell.

From the repository root, use the pinned CPython runtime shipped in releases. On macOS and Linux, import both environment settings one line at a time so paths containing spaces stay intact:

```bash
python_settings=$(scripts/python-runtime.sh)
while IFS= read -r setting; do
    export "$setting"
done <<EOF
$python_settings
EOF
cargo build --locked -p mercury-python-host
cargo run --locked -p mercury-cliproxyapi-launcher --features embedded-herdr --bin mercury-cliproxyapi-desktop
```

On Windows, add the Python DLL directory to this shell's `PATH` and stage the pinned ConPTY helpers next to the debug executables:

```powershell
$env:PYO3_PYTHON = ./scripts/python-runtime.ps1
$env:PATH = "$(Split-Path -Parent $env:PYO3_PYTHON);$env:PATH"
cargo build --locked -p mercury-python-host
$fixture = ./scripts/prepare-herdr.ps1
$target = (cargo metadata --locked --no-deps --format-version 1 | ConvertFrom-Json).target_directory
Copy-Item -LiteralPath (Join-Path (Split-Path -Parent $fixture) "conpty") -Destination (Join-Path $target "debug") -Recurse -Force
cargo run --locked -p mercury-cliproxyapi-launcher --features embedded-herdr --bin mercury-cliproxyapi-desktop
```

To launch the desktop without the CLIProxyAPI provider, run `cargo run --locked -p mercury-desktop --bin mercury` in the same shell.

For local PDF page rendering, install Poppler's `pdftoppm` on your PATH and add the optional `pdf-pages` feature to the Desktop build. For example, run `cargo run --locked -p mercury-desktop --features pdf-pages --bin mercury` or use `--features embedded-herdr,pdf-pages` with the launcher.

Choose a vision model and use **Attach file** or drop a PDF on the chat. The document plugin renders pages locally as numbered PNG attachments. Check the draft before sending. The PDF must fit the 4 MiB file limit. All rendered pages must fit the available slots and byte limits together (eight files, 4 MiB each, 8 MiB combined). A missing renderer or oversized batch shows an error and leaves the draft intact. Rendering times out after 20 seconds.

Run the workspace tests in the same shell after setting up Python:

```bash
cargo test --locked --workspace
```

The local packaging scripts are `scripts/package-linux.sh` and `scripts/package-windows.ps1`; `scripts/package-macos.sh` is retained for deferred macOS source builds. Tag pushes run the check-only [Build workflow](../.github/workflows/build.yml), not three-platform publication. The Windows x64 `znver4` installer is produced and published only through the explicitly dispatched, exact-source-gated [Zen 4 workflow](../.github/workflows/zen4-windows.yml).

The [manual prerelease workflow](../.github/workflows/daily-prerelease.yml) is opt-in and unscheduled. It can consume eligible historical Windows/Linux artifacts, but the current tag-only Build workflow does not produce its required artifact names. See [what CI runs](development.md#what-ci-runs) for this existing producer/consumer limitation; it is not the Zen 4 release path.

## Layout

| Path | What |
| --- | --- |
| `crates/engine` | Agent engine: providers (OpenAI-compatible, Anthropic, Responses), tools, MCP, subagents, accounts, plugins, references |
| `crates/library` | Local storage: sessions, projects, bots and groups, webhooks, profiles |
| `crates/gateway` | JSON-RPC gateway server and client, webhook receiver |
| `crates/desktop` | The Iced app, which also runs the gateway (`mercury gateway`) |
| `crates/python-host` | Embedded CPython that runs Python plugins |
| `benchmarks/` | Benchmark harness and results |

Chat history and the catalog live in `mercury.db`. The [session storage guide](../crates/library/README.md#storage-and-concurrency) explains the profile layout and migration of earlier JSON data.

## Credentials

Saved API keys and sign-in tokens are encrypted with a key kept in the macOS Keychain, Windows Credential Manager or the Linux Secret Service. Without one (a headless Linux host), they stay in files only your account can read. macOS may ask after an update whether Mercury may use the key.

## Not done yet

- **Live verification.** Packaged Windows and Linux smoke tests and [CLIProxyAPI fixtures](../crates/providers/cliproxyapi/PARITY_SPEC.md#local-acceptance-results) cover specific workflows. A reachable cloud agent, signed-in vendor accounts and live billing attribution need separate checks. SSH was tested against a local OpenSSH server with a stand-in for the remote Hermes.
- **Updates.** Installation requires user confirmation. Signing and notarization depend on the release environment.
- **Compatibility.** See the [stock gateway method inventory](../FEATURE_PARITY.md#gateway-contract-inventory) and [desktop plugin limits](#python-plugins).

## Related docs

- [Local runtime and recovery](local-runtime.md)
- [Gateway and headless operations](../crates/gateway/README.md)
- [Build and verification](development.md)

## Notes

Mercury is an independent community project. See [licenses and notices](../README.md#license).
