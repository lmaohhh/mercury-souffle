# Mercury Soufflé

[Soufflé downloads](#downloads) · [First chat](docs/first-chat.md) · [Moving from Hermes](docs/migrate-to-mercury.md) · [Build from source](#build-from-source)

Mercury Soufflé is our fork of [Mercury](https://github.com/itsflownium/mercury-hermes-rust-rewrite), the native Rust desktop app and agent engine for [Hermes Agent](https://github.com/NousResearch/hermes-agent). With Soufflé, the agent can reuse Python variables across calls, search the web with your profile’s Exa key and work with Windows apps while you’re there to approve input.

[简体中文入门](docs/first-chat.zh-CN.md) · [繁體中文入門](docs/first-chat.zh-TW.md) · [Choose your language](docs/first-chat.md#choose-your-language)

<a name="why-mercury"></a>
<a name="the-soufflé-fork"></a>

## What’s different from upstream?

Memory, background chats, voice and skill review come from [upstream Mercury v0.5.0](https://github.com/itsflownium/mercury-hermes-rust-rewrite/releases/tag/v0.5.0). The changes below are relative to [the version we merged](https://github.com/lmaohhh/mercury-souffle/commit/11e3aeef1b2443e1c961e6f8698bc890f332f4ae).

### Ask a follow-up without reloading the CSV

> Load `sales.csv` into `rows` and total the sales by month.
>
> Now use those same rows, but leave out refunds.

In an interactive chat with terminal tools enabled, [`execute_code`](https://github.com/lmaohhh/mercury-souffle/commit/5321a22fb3433e6b098a45f2d69d412319ca9344) keeps a Python session alive between calls. The second call can reuse `rows` and the imports from the first. No need to paste a CSV back into the chat. A reset, timeout or interruption clears that state.

Python runs as your local user, **not in a sandbox**. Soufflé looks for `python.exe` on Windows and `python3` elsewhere. Set `MERCURY_CODE_PYTHON` to use a different interpreter.

### Search the web from a profile

Soufflé uses Exa for two [built-in tools](https://github.com/lmaohhh/mercury-souffle/commit/7d82b2aafd3cbd76705d7d701355c86c6f4b76b6): `web_search` finds public pages and `web_extract` reads their text. [Import your Exa keys](docs/architecture.md#send-run-and-save) into the profile you want to use. Each profile has [its own encrypted key pool](https://github.com/lmaohhh/mercury-souffle/commit/c27258339554cf635c56b030294c8b6de3a80f60) and an **Advanced → Exa web tools** switch.

### Use a Windows app from a local chat

The Windows installer [bundles `cua-driver` 0.76.3](https://github.com/lmaohhh/mercury-souffle/commit/917caff32427014ec5768fb3016e89f3dc87bda2). The agent can inspect a window and ask you to approve a click or keystroke. `computer_use_batch` [checks every step’s arguments](https://github.com/lmaohhh/mercury-souffle/commit/71ebda3be76a554c80fc126f3659161f823d3245) before running any of them. These [computer-use tools](docs/computer-use.md) are for attended local chats only. Scheduled jobs and subagents don’t get them.

## Chat and messaging

| When you… | What Soufflé does | Commit |
| --- | --- | --- |
| Type `/compress` or `/compact` in an idle desktop chat | Sends the command to the gateway to summarize the conversation in place. | [`7cbf4dc4`](https://github.com/lmaohhh/mercury-souffle/commit/7cbf4dc449c157674f2446ebddc32bfb7502ecb7) |
| Hit a supported Responses API turn limit | Can summarize older turns and retry once if the provider rejects the request before sending any output. | [`a1fab536`](https://github.com/lmaohhh/mercury-souffle/commit/a1fab536693c4ded9ea364154c24fbb83b78acaf) |
| Use a Responses provider that returns a reasoning summary | Shows the readable summary in Mercury’s existing collapsible section. | [`3d8c5948`](https://github.com/lmaohhh/mercury-souffle/commit/3d8c59484854c364dc83275eab84c14c7521f090) |
| Search local chats by title or session ID | Searches in the background. If you keep typing, only the newest query stays queued. | [`878400cc`](https://github.com/lmaohhh/mercury-souffle/commit/878400cca4c0c225a01cc877d532d912447702d3) |
| Send a skill command with attachments | Keeps the draft until the gateway accepts that submission. A late reply won’t clear a newer draft. | [`a0ee1cbb`](https://github.com/lmaohhh/mercury-souffle/commit/a0ee1cbbdd5b74c3b3ae1d3e4c62726f15eb1507) |
| Use a CLIProxyAPI preset from a config file | Keeps the file’s selection even if the desktop saved an older choice for that model. | [`4dd5c37c`](https://github.com/lmaohhh/mercury-souffle/commit/4dd5c37cb9178b1fa218c57afe1fdfe06917ff72) |
| Send a Markdown file through Discord | Falls back to text if Discord’s upload response lacks attachment metadata. A caption alone doesn’t count as delivery. | [`0607f765`](https://github.com/lmaohhh/mercury-souffle/commit/0607f7655b4210786f0f72e51d62f25d3f9d093d) |

## Downloads

[Soufflé releases](https://github.com/lmaohhh/mercury-souffle/releases) are separate from [upstream Mercury’s stable builds](https://github.com/itsflownium/mercury-hermes-rust-rewrite/releases/latest). The [souffle-test-0.4.1 prerelease](https://github.com/lmaohhh/mercury-souffle/releases/tag/souffle-test-0.4.1) includes these two files and `SHA256SUMS` to verify them.

| Platform | File | Requirements |
| --- | --- | --- |
| Windows x64 | `Mercury-windows-AMD64-setup.exe` | Built for [AMD Zen 4](https://github.com/lmaohhh/mercury-souffle/commit/b44e6c396c5540418e31d3b7c374bbfebee89925), not generic x64. Includes the computer-use driver. |
| [CachyOS x86-64-v3](https://github.com/lmaohhh/mercury-souffle/commit/f0668c047e6c6d153ee9dd14d81ddc548f8fec33) | `Mercury-linux-x86_64-v3` | Single executable. Requires an x86-64-v3 CPU, GTK 3 and WebKitGTK 4.1. Run `chmod +x Mercury-linux-x86_64-v3` before launching. |

### Desktop changes on `main` since `souffle-test-0.4.1`

That prerelease predates the v0.5.0 merge. [Build from source](#build-from-source) for these desktop changes:

- The **Profiles** screen [filters a cached list](https://github.com/lmaohhh/mercury-souffle/commit/7c6647e25960d0da857a18c6900b737ee27aff57) instead of scanning the library on every keystroke.
- The **Star map** [reads the skill store once](https://github.com/lmaohhh/mercury-souffle/commit/0c5e329818333e4817d8c090690f133e65468ea2) to build the graph, not once per skill.
- The **Tools** screen [loads skills in the background](https://github.com/lmaohhh/mercury-souffle/commit/c90c25236bef8c348fa390f64611931a8684231f) and applies **Enable all** or **Disable all** in one batch.
- The **composer** [caches `@file:` and `@folder:` listings](https://github.com/lmaohhh/mercury-souffle/commit/ec1a07b98a7e0564cadb23622308c64802022ae1) and refreshes slash completions after a turn installs a skill.

<a name="mercury-vs-stock-hermes-desktop"></a>
<a name="benchmarks"></a>
<a name="how-close-is-mercury-to-hermes-parity"></a>

## Docs

- [First chat](docs/first-chat.md) · [Local voice](docs/native-voice.md) · [Upgrade and recovery](docs/local-runtime.md#upgrade-an-existing-installation)
- [Hermes compatibility](FEATURE_PARITY.md) · [Current limits](docs/limits.md) · [Gateway reference](crates/gateway/README.md) · [All docs](docs/INDEX.md)
- [Upstream benchmarks](https://github.com/itsflownium/mercury-hermes-rust-rewrite/blob/v0.5.0/README.md#benchmarks) compare Mercury with Hermes Desktop. They don’t measure Soufflé.

<a name="about-the-downloads"></a>
<a name="whats-in-it"></a>
<a name="team-gateways"></a>
<a name="moving-a-chat-between-projects"></a>
<a name="reliquary-memory-context-retrieval"></a>
<a name="layout"></a>
<a name="credentials"></a>
<a name="not-done-yet"></a>

[Package requirements](docs/configuration-reference.md#about-the-downloads) · [Moving a chat](docs/configuration-reference.md#moving-a-chat-between-projects) · [Reliquary](docs/configuration-reference.md#reliquary-memory-context-retrieval) · [Team gateways](docs/configuration-reference.md#team-gateways)

<a name="cliproxyapi"></a>
<a name="command-code"></a>
<a name="zero-data-retention"></a>
<a name="provider-fallbacks"></a>
<a name="using-a-devin-subscription"></a>
<a name="live-quota-and-messaging"></a>

[CLIProxyAPI](docs/configuration-reference.md#cliproxyapi) · [Command Code](docs/configuration-reference.md#command-code) · [Provider fallbacks](docs/configuration-reference.md#provider-fallbacks)

<a name="python-plugins"></a>
<a name="catalog-plugin-provenance"></a>

[Python plugins and catalog policy](docs/configuration-reference.md#python-plugins)

## Build from source

Start from this repository’s `main` branch and follow the [platform build instructions](docs/configuration-reference.md#build-from-source). For tests and pull requests, see [Contributing](CONTRIBUTING.md).

## License

Mercury Soufflé is an independent community fork, not an official Nous Research release.

MIT; see [LICENSE](LICENSE). The app is derived from Hermes Agent by Nous Research, also MIT. Its notice is in [LICENSE-UPSTREAM-AGENT](LICENSE-UPSTREAM-AGENT). Official binaries embed MPL-2.0 Reliquary; see [RELIQUARY-NOTICE](RELIQUARY-NOTICE) for the pinned source and license. The Hermes name, wordmark and icon belong to Nous Research.
