# Mercury Soufflé

[Downloads](#downloads) · [Desktop highlights](#desktop-highlights) · [First chat](docs/first-chat.md) · [Moving from Hermes](docs/migrate-to-mercury.md) · [Build from source](#build-from-source)

Mercury Soufflé is our fork of [Mercury](https://github.com/itsflownium/mercury-hermes-rust-rewrite), the native Rust desktop app and agent engine for [Hermes Agent](https://github.com/NousResearch/hermes-agent). With Soufflé, the agent can reuse Python variables across calls, search the web with your profile’s Exa key and work with Windows apps while you’re there to approve input.

[简体中文入门](docs/first-chat.zh-CN.md) · [繁體中文入門](docs/first-chat.zh-TW.md) · [Choose your language](docs/first-chat.md#choose-your-language)

## Downloads

**Platform scope:** Windows and Linux remain the supported CI targets. macOS is deferred in this fork: no macOS runner lane, required success reporter or release package is scheduled. Existing macOS implementation and local build scripts are retained, but are not claimed as current verified platform support.

**Source version: 0.5.6 (release preparation; CI held).** [Mercury Soufflé 0.5.6 preparation notes](releases/v0.5.6.md). No 0.5.6 binary has been built or published by this preparation. The Windows download below is still **0.5.0**. It predates Reading and the new greetings.

### Windows x64 for AMD Zen 4

**[Download Mercury Soufflé 0.5.0 for Windows](https://github.com/lmaohhh/mercury-souffle/actions/runs/51962195586/artifacts/17920983844)** (GitHub sign-in required) · [Build log](https://github.com/lmaohhh/mercury-souffle/actions/runs/51962195586) · [Source `9c52b234`](https://github.com/lmaohhh/mercury-souffle/commit/9c52b234a914ecb4c7115e32a78f411e9322ead6)

The filenames say `AMD64`, but both packages target **AMD Zen 4** (`znver4`), not generic x64. For other CPUs, [build from source](#build-from-source).

Extract the download, then choose one:

- **Installer:** run `Mercury-windows-AMD64-setup.exe` to install for your account. No administrator rights needed.
- **Portable:** extract `Mercury-windows-AMD64.zip` and launch `Mercury\Mercury.exe`. Keep the folder together.

To verify the installer, compare its SHA-256 with `SHA256SUMS.txt`. `BUILD-INFO.txt` lists the source commit and CPU target.

The December 26, 2026 build is a GitHub Actions artifact, not a tagged release. Its download expires on **January 25, 2027**. For later authorized builds, open the successful run in the [Zen 4 workflow](https://github.com/lmaohhh/mercury-souffle/actions/workflows/zen4-windows.yml) and select `Mercury-<version>-windows-x86_64-znver4` under **Artifacts**. The [release attachment guide](docs/development.md#prepare-windows-release-attachments) describes the versioned installer, portable archive, checksums and provenance. The older download linked above retains its original filenames.

### Earlier Windows and CachyOS test builds

The [souffle-test-0.4.1 prerelease](https://github.com/lmaohhh/mercury-souffle/releases/tag/souffle-test-0.4.1) predates the v0.5.0 merge. Its Windows installer has the same filename as the one above, but it’s an older build. Use the prerelease’s `SHA256SUMS` to verify these files.

| Platform | File | Requirements |
| --- | --- | --- |
| Windows x64 | `Mercury-windows-AMD64-setup.exe` | [AMD Zen 4](https://github.com/lmaohhh/mercury-souffle/commit/b44e6c396c5540418e31d3b7c374bbfebee89925). Includes the computer-use driver. |
| [CachyOS x86-64-v3](https://github.com/lmaohhh/mercury-souffle/commit/f0668c047e6c6d153ee9dd14d81ddc548f8fec33) | `Mercury-linux-x86_64-v3` | Single executable. Requires an x86-64-v3 CPU, GTK 3 and WebKitGTK 4.1. Run `chmod +x Mercury-linux-x86_64-v3` before launching. |

[Soufflé releases](https://github.com/lmaohhh/mercury-souffle/releases) are separate from [upstream Mercury’s stable builds](https://github.com/itsflownium/mercury-hermes-rust-rewrite/releases/latest).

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

<a name="desktop-changes-on-main-since-souffle-test-041"></a>

## Desktop highlights

**0.5.5 source:** Choose [Reading](docs/first-chat.md#choose-a-layout-and-arrange-your-shortcuts) in **Settings → Appearance** for a narrower conversation and serif replies. New chats can rotate through 600 greetings in English, Simplified Chinese or Traditional Chinese. Prefer a familiar “Hello”? Choose **Fixed** under **Reading greeting**.

The Windows 0.5.0 build includes these changes since `souffle-test-0.4.1`:

- **Chat backdrop.** In **Settings → Appearance**, turn on **Chat Backdrop** and select **Choose image…**. Soufflé [copies a JPG or PNG into your profile](docs/first-chat.md#choose-a-chat-backdrop), so you can move the original. Drag **Backdrop blend** to preview the effect and release to save it.
- **Window size.** On Windows, the [first window fits the available screen space](https://github.com/lmaohhh/mercury-souffle/commit/b57b33a4d1e7547745b65ab01b9f1c72a3a7747b) even with display scaling, leaving the taskbar clear.
- **Settings.** In the classic layout, Settings opens as a card over the dimmed chat. Its close button no longer overlaps the window’s **×**. In the portal, Settings still opens as a page.
- **Long chats.** As a reply streams in, the transcript [reuses tool summaries](https://github.com/lmaohhh/mercury-souffle/commit/b9ae0b13a07d999565c027096467d8719a6847a8) instead of parsing the same results on every redraw. If two identical requests to [resume a chat](https://github.com/lmaohhh/mercury-souffle/commit/28cef6f5db322967f31a6b11bebeeb56b68e31eb) overlap, Soufflé fetches the conversation once.
- **Composer.** Created a file while the `@file:` or `@folder:` picker was open? [Reopen the picker](https://github.com/lmaohhh/mercury-souffle/commit/122345baa2d04841d6eecf06cb9d0a5f88b80591) to refresh the list. [Slash completions](https://github.com/lmaohhh/mercury-souffle/commit/ec1a07b98a7e0564cadb23622308c64802022ae1) refresh after a turn installs a skill.
- **Profiles.** Search [filters a cached list](https://github.com/lmaohhh/mercury-souffle/commit/7c6647e25960d0da857a18c6900b737ee27aff57) instead of scanning the library on every keystroke.
- **Star map.** Soufflé [reads the skill store once](https://github.com/lmaohhh/mercury-souffle/commit/0c5e329818333e4817d8c090690f133e65468ea2), not once per skill.
- **Tools.** Soufflé [loads skills in the background](https://github.com/lmaohhh/mercury-souffle/commit/c90c25236bef8c348fa390f64611931a8684231f) and applies **Enable all** or **Disable all** in one batch.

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
<a name="profile-memory"></a>
<a name="layout"></a>
<a name="credentials"></a>
<a name="not-done-yet"></a>

[Package requirements](docs/configuration-reference.md#about-the-downloads) · [Moving a chat](docs/configuration-reference.md#moving-a-chat-between-projects) · [Profile memory](docs/configuration-reference.md#profile-memory) · [Team gateways](docs/configuration-reference.md#team-gateways)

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

Mercury's own source is MIT; see [LICENSE](LICENSE). The app is derived from Hermes Agent by Nous Research, also MIT. Its notice is in [LICENSE-UPSTREAM-AGENT](LICENSE-UPSTREAM-AGENT). The linked TinyASR runtime and its separately installed language packs are Apache-2.0; the shared Silero VAD is MIT. See [SPEECH-NOTICE](SPEECH-NOTICE) for pinned provenance and complete license copies. Teams uses the MPL-2.0 Reliquary governance library (not its memory engine); see [RELIQUARY-NOTICE](RELIQUARY-NOTICE) for the pinned source and license. Existing third-party notices remain applicable. The Hermes name, wordmark and icon belong to Nous Research.
