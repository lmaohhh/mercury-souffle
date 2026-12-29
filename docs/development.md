# Build, test, and ship Mercury

[Mercury documentation](INDEX.md)

## Purpose

Run the smallest useful check for a local change and find the checks a pull request or release will run.

## Overview

The [contributor guide](../CONTRIBUTING.md) starts with a local library test. Use the [maintainer map](maintainer-map.md) to find other focused tests and [Build from source](../README.md#build-from-source) for the platform dependencies and the bundled Python runtime.

## Publish a group of tested ports

The [port publisher](../.github/workflows/mercury-port-publish.yml) runs on demand on protected `main`. It is disabled until a maintainer sets the repository variable `MERCURY_PORT_BROKER_ID` to the numeric **bot user ID** of the approved GitHub App. Removing that variable blocks new jobs. Keep the App restricted to this repository with Actions write access. Keep its key outside the porting and build environments.

The broker dispatches one group per request. Use the reviewed parent commit for `base`, the tested index's `git write-tree` for `tree`, a short plain-text `subject`, comma-separated full commit IDs for `upstream` and optional comma-separated target issue numbers for `issues`. Send the full staged diff as single-line base64 in `patch`, with its original SHA-256 in `digest`. Only send public, secret-scanned material. Keep oversized changes private for review. Never truncate the patch.

A group may contain up to 100 related upstream commits, 80 files and 40 KiB of patch data. Include new files in the index. The [Rust validator](../scripts/port-publisher.rs) accepts regular Rust source under crates, supporting Markdown under docs, desktop translations and complexity metadata. It rejects build scripts, removals, mode changes, binary patches and workflow edits. It never checks out or runs the proposed tree.

The workflow has a five-minute timeout. Its own job token creates one immutable branch at `port/auto-<digest>` and one unmerged PR per group. The broker can exit after dispatch and proceed to the next group. Reconcile pending submissions against the PR author, branch and head before retrying. A closed PR stays closed. A dispatch receipt alone does not establish publication.

In **Settings → Actions → General → Workflow permissions**, enable **Allow GitHub Actions to create and approve pull requests**. The job only creates PRs. Keep the default token read-only. On retry the publisher compares the complete PR body, including sorted upstream and issue references and the patch digest. A mismatch stops publication and leaves the existing PR untouched.

Run the validator tests with `rustc --edition=2021 --test scripts/port-publisher.rs -o /tmp/port-tests && /tmp/port-tests`.

## What CI runs

The [desktop regressions](../.github/workflows/desktop-slash.yml) exercise no-reporting startup, affirmative guest signup, fork-only release URLs and checksums, the provider picker, local costs and the gateway inventory on Windows and Linux. Plugin updates stay on by default. Test registration paths use isolated profiles, not a live signup. A passing check is not a release build. The gateway tests need the separate `mercury-python-host` executable, not just a Python interpreter. The workflow builds it and sets `MERCURY_PYTHON_HOST` so a clean runner can discover the fixture provider. The same job checks Markdown system placement across reopen and refresh, MCP coexistence, approval and private review, and post-commit provider callbacks against the pinned Python host.

The same workflow exercises the registered Python provider with and without an explicit context reference. It also checks the consent argument in the RPC suite, Teams classification for every advertised method and backup isolation for each supported provider.

### Owner-agent Rust validation rule

For agent work on the owner's machine, Rust compilation and executable tests run in GitHub Actions, not locally. This includes `cargo check`, `cargo test`, `cargo build`, `cargo clippy`, `cargo run`, `cargo bench`, and release builds. Keep the Actions jobs and test selectors focused in workflow YAML; do not locally compile the broad ~3,000-test suite. If a hosted run would require a push or PR that has not been authorized, report validation as blocked instead of substituting a local Cargo run. Local formatting and other non-compiling static/documentation checks are allowed. Run `cargo clean` only when the owner explicitly asks to reclaim storage; do not rebuild the cleaned target directory locally.

The [Code execution focused checks](../.github/workflows/code-execution.yml) workflow runs selected Rust regressions on Ubuntu 24.04 and Windows 2022 when covered source or test paths change (and on manual dispatch). Its `cua::` selector covers the gateway computer-use schema, parser, refusal and authority regressions; it also checks that a Responses API reasoning summary reaches the subscribed chat and desktop fold renderer. This focused workflow is not the full workspace test suite.

The [Responses reasoning deadline focused checks](../.github/workflows/responses-deadline.yml) workflow runs the Mercury engine provider test module on Ubuntu 24.04 and Windows 2022 for matching pull requests and pushes to `main`, and on manual dispatch. It checks provider expiry handling without running the full workspace suite.

The [desktop backdrop checks](../.github/workflows/desktop-slash.yml) use temporary profiles and a headless slider on Ubuntu and Windows. They exercise image replacement, fallback, texture refresh and blend persistence without opening a native file picker.

[Durable turn publication](../.github/workflows/turn-publication.yml) runs on Ubuntu for pull requests that touch the writer, compaction, or selected gateway publication paths, and on manual dispatch. The **Measure synthetic logical publication work** step reports per-phase test-only counts and WAL file growth. **Observe SQLite writes and flush syscalls** reports whole-fixture Linux `write*`, `pwrite*`, `fsync`, and `fdatasync` totals, including setup and reopen rather than just the sampled commits. Neither WAL growth nor syscall totals measure physical SSD traffic. The focused engine tests cover settled-history compaction, selected-route summary transport, configured spending limits, and server-confirmed recovery. They check that a retry keeps the current question after checkpoint rejection and that a smaller fallback model receives a summary before the conversation. The workflow also selects writer, admission, restricted-reply, hosted-lease, streaming-checkpoint and failed-commit recovery tests without running the full engine or gateway suites.

The [desktop slash workflow](../.github/workflows/desktop-slash.yml) also runs `window_bounds::tests::` and `settings_surface_tests::` on Ubuntu and Windows. These tests exercise scaled work areas and the settings surfaces in Current, Classic and Reading without opening a real desktop window. Its manual-compression regression checks that the desktop forwards `/compress` with a scoped deadline. The Portal user-bubble regression checks the theme-aware outline and fill in both light and dark palettes. The Reading checks exercise layout persistence, project navigation without creating a chat, delayed startup replies during browsing, draft and request ownership, and shortcut placement and recovery through the command palette. Its Linux job renders a new chat, project, light conversation, narrower window and interface settings with the native renderer. The `mercury-reading-screens` artifact uses a temporary profile and sample data, not a live provider.

The [Reading greeting catalog](../crates/desktop/assets/reading-greetings.tsv) is a UTF-8 asset: 600 tab-separated rows, each a context tag and three versions of one title (English, Simplified Chinese, Traditional Chinese). Keep rows in order: the last 256 choices are stored locally by row number in `reading-greetings.json`, not by title, name or session. The optional name and custom list live in the existing appearance preferences. Up to 32 custom entries, each bounded to 96 grapheme clusters and 384 bytes, use `|` as a separator and accept one `{name}` each. Edits can change the meaning of a custom slot. A missing or unreadable history starts a new rotation; failed writes only lose restart protection. The `reading_` checks cover all three languages, time boundaries, name substitution, fixed and custom modes, history across restarts, and stable typing without a send. No model or network participates in title selection.

The [native layout timings workflow](../.github/workflows/desktop-layout-timings.yml) compares Current (Ascend artwork), Classic and Reading in one release-profile desktop test binary per OS. It runs when the timing harness or workflow changes, or on manual dispatch. Use the raw `layout-samples` CSV artifacts for comparisons. For each light and dark new chat and 16-turn sample conversation, it applies a shared composer edit and presents the resulting state in all three layouts at 1220 × 800. Each has its own warmed widget cache and tiny-skia renderer. Every possible order runs equally often. After 12 warmups per layout, two passes of 36 samples record view, layout and draw preparation (`prepare_ns`) and the total through software raster readback (`full_ns`). The latter includes preparation; do not add the columns. Compare paired rounds on the same runner, not totals between operating systems. This is a synthetic redraw cost, not interactive GPU FPS, memory use, startup, model time or a speed gate.

The [Desktop local chat search](../.github/workflows/desktop-local-search.yml) workflow runs only the local search coalescing and semantic regressions on Ubuntu 24.04 and Windows 2022 when their source, tests or catalog dependencies change.
The [Native catalog focused checks](../.github/workflows/native-catalog.yml) workflow runs catalog hot-path, snapshot and migration regressions on Ubuntu and Windows for matching pull requests. Look in the hot-path test log for [logical work counts](../crates/library/README.md#storage-and-concurrency), not disk I/O measurements.

The [CUA Windows installer](../.github/workflows/cua-installer.yml) workflow is the focused product path for the pinned computer-use payload. A push to `feat/mercury-cua-driver` or a manual run builds the existing per-user Mercury installer with the exact x64 `cua-driver` `0.76.3` archive, verifies its archive digest and signed runtime files, writes the owned receipt, runs the Windows package smoke (including the driver's version probe), and uploads the installer plus portable archives. It is deliberately separate from the broad workspace Build suite.

The [CachyOS x86-64-v3 standalone](../.github/workflows/cachyos-v3.yml) workflow builds one desktop ELF in the official digest-pinned CachyOS v3 image, applies Rust's x86-64-v3 target, and smoke-tests the visible window, version and embedded license notice. Pull requests upload a short-lived Actions artifact. A manual run with `windows_run_id` can publish the binary with the Windows installer into a fork-only `souffle-test-<version>` prerelease, deriving the tag and title from the checked-out workspace manifest. It checks the Windows run and refuses a mismatch in product or packaging inputs. Leaving that input empty is build-only. This existing opt-in publisher is not the manual Windows attachment path and must not be dispatched during the CI hold.

The [Terminal unknown-admission recovery](../.github/workflows/terminal-resolve.yml) workflow runs focused interactive CLI chat regressions on Ubuntu 24.04 and Windows 2022 for matching pull requests and pushes, and on manual dispatch. It checks `:resolve ADMISSION` without running the full workspace suite.

The [PR activity workflow](../.github/workflows/pr-activity.yml) signals PR opens, reopens, draft changes, pushes and CI requests. It has no token permissions and checks out no code. [PR triage](../.github/workflows/pr-triage.yml) runs on the default branch and verifies the source repository, branch and commit through the API before updating one comment with the change size and review prompts. Only the [trusted script](../scripts/pr_triage.py) can write the comment or clear the request label.

To refresh a missing summary, run `gh workflow run pr-triage.yml --ref main -f pr=NUMBER`. This works even when a merge conflict or pending fork approval prevents the activity workflow from running. Refreshing triage does not start CI.

After reviewing the current diff, apply the **run-ci** label in GitHub or run `gh pr edit NUMBER --add-label run-ci`. This starts the label-gated Standards and Security workflows on the PR merge revision, including for forks. Their jobs use the merge revision or explicit head/base SHAs as defined in each workflow; use PR-triggered checks, not workflow-dispatch runs, as merge evidence. Build is currently tag-only and is not started by this label; path-filtered focused workflows follow their own triggers. A fork may also need GitHub's **Approve and run workflows** action. Triage removes the label so it can be applied again. A new push always needs another review and request. If the label is still present, remove and reapply it. Resolve merge conflicts before requesting CI.

Only the label added in that event starts the label-gated checks. GitHub may show skipped jobs for other labels. They cannot replace required checks or cancel a reviewed run. Verify the checks for the latest commit before merging. The Actions tab's **Run workflow** runs an individual workflow against a branch or tag and omits PR-only checks. Use the label for PR verification.

At this revision, the Build workflow runs only on pushes of tags matching `v*` or `souffle-build*`. It has no pull-request, `main`-push, or manual trigger. Some conditional PR and main-branch logic remains in the job definitions, but those branches are dormant and are not current PR checks.

- [Build](../.github/workflows/build.yml) currently runs only on matching tag pushes. In the reachable tag path, the `build` matrix selects Windows 2022 only. The Ubuntu `build-macos` job reports the required `build (macos-15)` check as successful and deferred when macOS checks are not selected; tag pushes do not run a macOS build. The workflow retains conditional PR/main package and test logic, but the current trigger does not execute it. The Linux, macOS, and pull-request details below describe those dormant branches, not current checks.

  The [Rust size check](../scripts/check-rust-size.sh) compares the pull request's merge commit with its first parent. It rejects a new Rust file over 2,000 lines or a change that crosses the limit after merging with `main`. Main push checks use the previous branch tip.

  In the dormant pull-request branch, [the macOS check](../scripts/needs-macos.sh) skips the macOS build only for known documentation and repository metadata; Rust, build inputs, cross-boundary moves, and an unreadable diff require it. The source's `build-macos` reporter names `build (macos-15)` and is included in `Build passed` when that branch is enabled. Under today's tag-only trigger, those PR/main conditions do not run and the build matrix selects Windows 2022 only. Run `scripts/needs-macos.sh origin/main HEAD` to inspect path classification, not to infer a scheduled Build job.

  The current Build tag path skips its pull-request-only cache restore and is not cancelled by main-push or PR concurrency rules. Warm cache runs on `main` pushes or manual dispatch, saves only Ubuntu and Windows cache entries, and publishes nothing. Because Build has no PR trigger, there is no current PR Build consumer for those caches. If a PR trigger is restored, its cache, mutation and `Build passed` checks apply; include new Build jobs in that job's `needs` list.

  On a pull request, `Changed code is tested` runs [cargo-mutants](https://mutants.rs/) on the Rust lines the pull request changes. Lint lists the mutants for the same merge diff and requests one job per 16 mutants, up to eight jobs per platform. Windows-only modules named `*.windows.rs` run on Windows. All other Rust files keep their existing Linux coverage. Each mutant goes to one job. An empty list needs no mutation runner. The lint summary records both counts. It builds with the `mutants` profile, which keeps incremental compilation on so each mutant rebuilds only what changed. When a CLIProxyAPI launcher entry point changes, its feature is enabled so the mutation tests run the corresponding binary. The job installs Bun 1.4.5 for the linked WhatsApp tests. It breaks each changed function in small ways, such as returning a default value or flipping a comparison, and fails if the tests still pass with the code broken. When it fails, the job summary lists each surviving change: add a test that fails on it, or remove the code if nothing needs it. Include the bundled Python host when running this check locally so the engine tests can find it in the isolated build directory. Warlock-owning packages enable the optional feature in their test builds. Build and mutation jobs verify and unpack Warlock v0.5.5 so both transports run the approval fixtures. Put the same Bun version on PATH or set the MERCURY_BUN environment variable.

  Ubuntu Build and Warm cache jobs use the runner's apt sources first. If updating indexes or downloading packages fails or exceeds its time limit, they retry through the official Ubuntu archive with normal signature verification before starting package installation.

  Linux Build and mutation runners also provision the pinned Whisper assets with `scripts/fetch-native-voice-test-model.sh`. The download is checksum-verified before any inference tests start. The tests use checked-in [synthetic neural speech](../crates/native-speech/tests/fixtures/README.md); neither a microphone nor a text-to-speech installation is needed. To run the same speech checks locally on Linux, fetch the assets into an absolute path of your choice, then run `MERCURY_TEST_WHISPER_MODEL=/path/to/model RAYON_NUM_THREADS=2 cargo test --locked --profile mutants -p mercury-native-speech --lib`. For a local mutation run, export the same model variable first.

  ```sh
  git diff "$(git merge-base origin/main HEAD)" -- '*.rs' > pr.diff
  cargo mutants --workspace --in-diff pr.diff --profile mutants --cargo-arg=--locked --cargo-arg=--package=mercury-python-host
  ```

  Desktop tests that need a fresh process-wide profile start with `if !crate::interaction_tests::in_isolated_profile() { return; }` instead of being `#[ignore]`d (sync tests can wrap their body in `isolated_ui_test`). The call reruns that one test in a child process with a new empty profile, so CI runs it with the rest of the suite. Keep `#[ignore]` only for a test that needs a real account or network service, and say which in its reason.

  The [Discord heartbeat recovery fixture](../crates/plugins/discord/src/fixtures.rs) requests a heartbeat after disabling acknowledgements. Each connection uses the regular fixture interval. Run `cargo test --locked -p mercury-discord-plugin --lib discord_missing_heartbeat_ack_resumes_then_invalid_session_reports_gap` to reproduce the scenario.

  The [Discord delivery regressions](../.github/workflows/discord-delivery.yml) workflow runs the Discord delivery test module on Ubuntu 24.04 and Windows 2022 for matching pull requests and pushes, and on manual dispatch. It covers caption-only upload fallback without running the full workspace suite.

  The [Desktop slash command regressions](../.github/workflows/desktop-slash.yml) workflow runs `slash::skill_tests`, `chat_view::quick_entry_tests` and focused transcript resend cases on Ubuntu 24.04 and Windows 2022. It runs for changes to selected Desktop and skill catalog sources, manifests and CI setup files, or on manual dispatch. Isolated fixtures verify request counts, filtering and installed skill eligibility. They also check that a failed skill submission keeps the typed command and attachments, and that a successful one clears only its own unchanged draft.

  Before packaging, the `Fetch Herdr Zig dependencies` step checks the [bundled translate-c source](../vendor/herdr-translate-c/README.md) against the hash in the pinned Ghostty manifest. A new pin without a bundle uses a 30-second Codeberg Git prefetch. On Windows, the step also downloads Wuffs' lazy archives over HTTPS with bounded retries and verifies their Zig package hashes against the pinned manifest. The step makes up to five attempts to fetch the non-lazy Zig dependencies, with a 75-second timeout per attempt. Zig stores verified packages in the Ghostty checkout selected by `Cargo.lock` for the packaging build to reuse.

  Packaging requires Bun 1.4 or newer. The workflow installs Bun 1.4.5, and [the WhatsApp bridge staging script](../scripts/stage-whatsapp-bridge.py) runs `bun install --frozen-lockfile` before each package script bundles the bridge. A local package build needs the same Bun version on `PATH`, or `MERCURY_BUN` set to its executable.

  Windows packaging copies the [license and source notices](../scripts/reliquary-notices.py) with `--no-verify`: it does not probe `Mercury.exe --licenses` or enforce the source-offer validation, and a staging error warns instead of stopping the installer. The license files and source notice remain in the payload. Explicit audits and other platforms retain the checked path. `python -B scripts/test_standards.py GovernanceNotices` exercises copy-only staging and the separate checked mode without compiling the application.

- The Build workflow's `rust-only` job runs [the Rust-only check](../scripts/check-rust-only.sh). It fails a change that adds source in another language, another ecosystem's package manifest, or a crate from a different UI or runtime stack. A non-Rust file that is genuinely needed goes in [the allowlist](../.github/rust-only-allow) with why. Run `scripts/check-rust-only.sh origin/main HEAD` to reproduce it. The same job runs [the Rust size check](../scripts/check-rust-size.sh): a change that takes a Rust file past 2,000 lines, or adds one over it, fails. A file that was already over the limit gets a warning when it grows; split it into a module folder when you next work in it. Run `scripts/check-rust-size.sh origin/main HEAD` to reproduce it.
- A tag matching `v*` or `souffle-build*` runs the Build workflow. The Windows build job uploads `Mercury-<version>-windows-x86_64-znver4` after its own package checks and smoke pass; inspect the overall `Build passed` result separately before using it. It does not create a GitHub Release. The manual prerelease publisher is separate and described below.
- The [Manual prerelease publisher](../.github/workflows/daily-prerelease.yml) runs only on manual dispatch; it is not scheduled. It looks for the latest successful `build.yml` push on `main` and exits if none exists or the run is not newer than the latest `v<version>-main.<run>` tag. The current tag-only Build trigger creates no new main-push runs. On its current path, Build uploads `Mercury-<version>-windows-x86_64-znver4`, not the `Mercury-Linux`, `Mercury-macOS` and `Mercury-Windows` artifacts the publisher requires; there is no current workflow producer for those required inputs. The publisher can proceed only from an eligible historical run that already has them. When the required artifacts are present, it validates expected package files and publishes `v<version>-main.<run>` from the source build's commit.
- [Upstream sync](../.github/workflows/upstream-sync.yml) runs manually and opens one draft PR at a time with up to 1,200 upstream mainline commits. In GitHub Actions, choose **Upstream sync**, **Run workflow**, the `main` branch and a batch size. You can also run `gh workflow run upstream-sync.yml --repo itsflownium/mercury-hermes-rust-rewrite -f batch=1200`. If the brief is too long for the PR description, the description links to the full file written by [the brief script](../scripts/upstream-brief.sh). The Rust-only check requires a Rust change or a line in the brief that starts with `Port: none needed` and gives a reason. The separate Hermes Cloud publisher, broker and porting schedule continue independently of this manual audit workflow.
- The Build workflow's `bot-screen` job installs TigerVNC and the Xfce core on Linux and runs the bot Screen tests against a real screen: it starts one, takes its thumbnail, hides it while a viewer holds control, and stops it. Run `cargo test --locked -p mercury-engine bot_desktop -- --include-ignored` on a Linux host with those packages to reproduce it.
- [Security](../.github/workflows/security.yml) checks dependency sources and licenses, credentials and workflows. CodeQL scans GitHub Actions, JavaScript and TypeScript, Python and Rust. The workflow pins `init` and `analyze` to the same commit for [CodeQL Action v4.39.7](https://github.com/github/codeql-action/releases/tag/v4.39.7). Update both pins together. The scans use `build-mode: none`, so they do not verify that Mercury compiles. See the [security policy](../SECURITY.md) for reporting.
- [CI review](../.github/workflows/ci-review.yml) keeps one comment on a pull request when a Build, Standards or Security job or workflow fails or is cancelled. For each failed job it lists what [the failure reader](../scripts/ci-failures.sh) finds in the log: failed tests and where they panicked, compiler and Clippy errors with their file and line, missed or timed-out mutants, Rust-only findings, and audit or secret findings. The comment updates as jobs finish and says so once everything passes. It runs from `main`, so a change to it takes effect after merging. Run `DRY_RUN=1 scripts/ci-review-comment.sh <owner/repo> <head-sha> <pr>` to print the comment. When a commit has pull requests in multiple repositories, the job reports only on an open pull request targeting the repository running the workflow and checks its current head.
- [Main red tracker](../.github/workflows/main-red.yml) listens for completed Build runs on `main` and can also be dispatched manually with a run ID. Because Build currently has no `main`-push trigger, its automatic main-red path is dormant. Run `DRY_RUN=1 scripts/main-red-tracker.sh <owner/repo> <run-id>` to preview an update.
- [Standards](../.github/workflows/standards.yml) checks documentation policy and PR impact, local links, heading anchors and orphan pages with Archivist, Cargo dependency direction, the [macOS notarization preflight](../scripts/test-notary-preflight.sh), Mercury naming, Rust dependencies and cyclomatic complexity. Both jobs use the same [checksum-verified Warlock release](../scripts/fetch-warlock.sh) as the MCP tests. See [documentation checks](documentation-procedure.md#verify-the-change) and [Pitlord operations](../tools/pitlord/README.md) for local commands.

The Rust source boundaries job checks the whole tree, then compares [module dependencies](../tools/pitlord/README.md#layer-regressions) and [architecture findings](../tools/pitlord/README.md#architecture-scan-ratchet) against the PR base. Follow each new forbidden import or call to its source. For a newly cyclic dependency, look for the return path that closes the cycle. New named Rust functions must score at most 25. For a reduction in an existing high score, record [the lower ceiling](../tools/pitlord/README.md#cyclomatic-complexity) with `--tighten` and commit the resulting diff. Use the [local checks](../CONTRIBUTING.md#run-the-standards-checks-locally) before requesting CI. Download `architecture-advisories` for the scan evidence.

Update this page when a workflow change alters what CI runs, when it runs, or how a contributor diagnoses a failure. The PR change-impact check maps workflow files to this development guide. A new analysis tool revision must be available from its upstream repository before hosted CI can check it out.

Configure branch protection on `main` to require both Standards jobs (`Documentation and crate direction`, `Rust source boundaries`) and the Security checks. `Build passed` is not available on pull requests under the current tag-only Build trigger; require it only if a PR Build trigger is deliberately restored. Enable the setting that requires branches to be up to date before merging. Wait for the applicable checks to pass on the current pull request. A test that fails without a code change is a bug: fix its cause rather than rerunning it.

The Build workflow passes the repository variable `MERCURY_GOOGLE_DESKTOP_CLIENT_ID` when compiling packages. Set it to the registered Mercury Desktop OAuth client ID for a build that offers Google gateway sign-in. For a local package, set the same environment variable before compiling. See [Teams gateway setup](../crates/gateway/README.md#teams-member-profiles).

## Refresh the gateway inventory

The [Rust inventory test](../crates/gateway/src/gateway_inventory.rs) compares the [method table](../FEATURE_PARITY.md#gateway-contract-inventory) and [counts](../API_PARITY_REPORT.md#advertised-methods) with the compiled registrations used by `rpc.discover`. The default gateway does not contain the native memory adapter. The inventory excludes runtime adapter registrations and caller-specific filters. A matching name still needs a client test for its request, response and effects.

The workspace test suite runs this check. To check just the inventory, run the following command from the repository root.

```sh
cargo test --locked -p mercury-gateway-core --lib gateway_inventory
```

After changing a registration, refresh both report sections and review the diff.

```sh
MERCURY_UPDATE_GATEWAY_REPORTS=1 cargo test --locked -p mercury-gateway-core --lib gateway_inventory::reports_are_current
git diff -- API_PARITY_REPORT.md FEATURE_PARITY.md
```

The test checks a digest of the [pinned method names](../crates/gateway/src/gateway_inventory/pinned.rs) offline. To verify them against the [original OpenRPC file](https://github.com/NousResearch/hermes-agent/blob/a428f5344f777ccafe389c79d5b09384abef1437/apps/shared/src/gateway-contract.openrpc.json), set `MERCURY_OPENRPC` to the file's absolute path before running the check.

## Cut a named release

**Soufflé 0.5.6 is release preparation, with CI held.** The [preparation notes](../releases/v0.5.6.md) do not assert a built or published package. Before tagging or publishing, obtain authorization and run the locked metadata check and the full workspace checks and tests in GitHub Actions on the integrated revision. The linked 0.5.0 Windows download does not include Reading. Changing a version or making a local commit grants no permission to push, dispatch, tag or publish.

Update the workspace version in `Cargo.toml`, the workspace packages in `Cargo.lock` and `CFBundleShortVersionString` in `packaging/macos/Info.plist`. Verify the lockfile with `cargo metadata --locked --format-version 1`. Keep the Linux upgrade fixture on the previous version.

Put the release title on the first line of `releases/v<version>.md` as `# <name>` and the release notes below it. Use that reviewed text when manually creating a release. The current tag-only [Build workflow](../.github/workflows/build.yml) does not read the notes file or publish a release; its PR mutation logic remains dormant.

After integration and authorized validation, a separately authorized `v<version>` tag push starts Build and uploads Actions artifacts, **not a GitHub Release**. Attach the verified files manually if publication is approved. The updater orders `v<version>` before that version's `-main.<run>` builds.

### Prepare Windows Release attachments

The manual [Zen 4 workflow](../.github/workflows/zen4-windows.yml) and tag Build both use `-C target-cpu=znver4` for `x86_64-pc-windows-msvc`. After the existing package script finishes, [the staging helper](../scripts/stage-windows-release.py) reads `[workspace.package].version` from `Cargo.toml`, checks that the installer and portable archive exist and are nonempty, and copies them into a fresh `dist/release/` directory. It neither builds nor launches the payload, and refuses to overwrite an existing stage. Their Actions artifact name is `Mercury-<version>-windows-x86_64-znver4`.

For a later authorized 0.5.6 build, that artifact contains these files, ready to attach individually to GitHub Releases:

| File | Purpose |
| --- | --- |
| `Mercury-0.5.6-windows-x86_64-znver4-setup.exe` | Per-user installer; **Zen 4**, not generic x64 |
| `Mercury-0.5.6-windows-x86_64-znver4.zip` | Portable archive; retains `Mercury/Mercury.exe` internally |
| `Mercury-0.5.6-windows-x86_64-znver4-SHA256SUMS.txt` | SHA-256 for both downloads, both updater aliases and provenance |
| `Mercury-0.5.6-windows-x86_64-znver4-BUILD-INFO.txt` | Manifest version, source commit, run ID, target triple, CPU, profile and both payload hashes |
| `Mercury-windows-AMD64-setup.exe` | Byte-identical installer alias required by existing Mercury updaters |
| `Hermes-windows-AMD64-setup.exe` | Same installer bytes for older pre-rename updaters that request this exact asset |

Extract the Actions artifact first; its outer download ZIP is not the portable app ZIP. Inspect the overall workflow result and match the build-info commit to the reviewed source, then run `sha256sum --check Mercury-0.5.6-windows-x86_64-znver4-SHA256SUMS.txt` from the extracted directory. The checksum file uses UTF-8 without a BOM and hashes the actual staged filenames; it does not hash itself. A checksum proves byte identity, not runtime compatibility or test success.

Include both compatibility installer aliases when manually publishing an updater-compatible release. Current and pre-rename updaters select their exact asset names and GitHub's SHA-256 asset digest, not the text checksum file. Do not relabel a Zen 4 build as generic x64 or attach different CPU builds under the same alias. `Mercury.exe`, the portable root, installer AppId, per-user install path and protocol handler remain unchanged. Package/smoke scripts retain their unversioned and legacy compatibility inputs. The CUA workflow and its CachyOS publisher keep the existing `Mercury-CUA-Windows-Installer` container and installer filename; the dormant daily publisher still requires historical cross-platform artifact names and is not redirected to this stage.

Run `python -B scripts/test_windows_release.py` for offline metadata and synthetic file/version/hash checks. These fixtures never execute their synthetic `.exe` bytes or build an app. Real packaging and `scripts/smoke-windows.ps1` stay held. The manual Zen 4 workflow intentionally does not smoke tuned payloads on an unknown hosted CPU; existing tag/CUA smoke behavior still needs a suitable CPU and has not been verified here. Windows notice staging stays advisory with `--no-verify`; Build does not add a blocking Windows license-verification step.

### What a later push or dispatch would start

No trigger is changed by this preparation. Version edits and local commits alone start nothing. With these changed manifests, a push to an ordinary branch (including `prep/release-056`) matches `code-execution.yml`, `desktop-local-search.yml`, `desktop-slash.yml`, `discord-delivery.yml` and `terminal-resolve.yml`. A `main` push additionally starts `responses-deadline.yml`, `standards.yml`, `security.yml` and `warm-cache.yml`. Pushing the same changes to `feat/mercury-cua-driver` also matches `cua-installer.yml`. This is why **no push** is part of the CI hold.

A `v*` or `souffle-build*` tag push starts Build (Rust-only, lint, bot-screen, Windows workspace/package/smoke and status jobs; no PR mutation jobs). It also starts the five unrestricted focused push workflows above **and** `desktop-layout-timings.yml`: [GitHub ignores path filters for tag pushes](https://docs.github.com/en/actions/writing-workflows/workflow-syntax-for-github-actions#onpushpull_requestpull_request_targetpathspaths-ignore). Those six run even for other tag names. Branch-only push workflows do not run for a tag. Build has no manual dispatch, main-push or PR trigger.

Opening a PR for this diff would also start the path-matching CachyOS, native catalog, Responses deadline and durable publication workflows, plus the five focused workflows and PR activity. PR activity then starts triage. Standards/Security PR jobs require a `run-ci` labeling event. CI review listens to Build/Standards/Security run events but its comment job requires an associated PR run; the main-red tracker only follows Build on `main`.

A manual dispatch of `zen4-windows.yml` builds/checks/tests/packages and uploads only; it does not publish. Dispatching the existing `daily-prerelease.yml` can publish from an eligible historical main build. Dispatching `cachyos-v3.yml` on fork `main` with `windows_run_id` can create `souffle-test-<manifest version>` after its existing validation; omitting that input is build-only. Neither publisher is authorized during this hold.

## Refresh the desktop guide captures

For Chinese captures, start with a separate empty `MERCURY_DATA_DIR` for each script. Put `{"language":"zh-Hans"}` or `{"language":"zh-Hant"}` in its `appearance-preferences.json`, set `MERCURY_SHOTS` to an empty output directory and `HERMES_HOME` to a disposable upstream home. Run `cargo test --locked -p mercury-desktop --lib -- screens::capture_screens --exact --ignored`. Compare the welcome screen, model setup, command picker and compact settings layout in both sets.

Keep the [Chinese catalog](../crates/desktop/assets/zh.json) sorted by exact English key. Each row contains English, Simplified Chinese and Traditional Chinese in that order. Use `tr` for application labels and `tr_format!` for formatted text. Keep data and command IDs separate from their display labels. Run `cargo test --locked -p mercury-desktop --lib i18n::` to check lookup, ordering, both translations and preference recovery.

Run `python3 scripts/check-zh-catalog.py` to check literal lookups and format arguments against both scripts. For PR #470 only, lint runs this check and compares Rust tokens outside translation wrappers before selecting mutations. Changes to conditions, arguments and other behavior remain eligible. Native speech cases run on their target OS. Linux runs the shared cases with CJK fonts and eSpeak installed. This PR can use up to 24 jobs per platform. Other PRs retain the default mutation workflow.

Run the desktop with a disposable profile and a test provider. Follow [the first-chat guide](first-chat.md) and capture the welcome screen, a chat reply, a pending tool approval, and **Settings → Keyboard Shortcuts**. Use a scratch workspace for the approval example. Replace the matching PNGs in [the documentation assets](../assets/docs) after checking that the captures show no credentials or personal data.

## Publish and verify a package

Check the Windows installer with `/LANG=zhHans` and `/LANG=zhHant` in a clean test environment. Verify shortcut and launch choices and the uninstall dialog. Untranslated installer diagnostics use the English defaults. On macOS, verify the localized microphone and speech permission prompts under both system languages. On Linux, check the launcher description. These follow operating system settings independently of the in-app picker.

The [build instructions](../README.md#build-from-source) list the package scripts and version-tag behavior. Run the focused test and the applicable startup smoke before relying on a binary distribution. The workflow records package and smoke artifacts for each runner. Use a clean temporary profile when reproducing first-launch issues.

Compare the [package names](../README.md#downloads) with the release assets and verify checksums before installation. During the upgrade window, test both the Mercury filenames and the legacy aliases expected by older updaters. Launch `Mercury.exe` on Windows, `Mercury.app/Contents/MacOS/mercury` on macOS and `mercury` on Linux. The bundle and Linux desktop ID are `io.github.itsflownium.mercury`. Test the `mercury://` sign-in callback and verify that the `mercury-desktop` Debian package upgrades `hermes-rust`. Check the [profile migration and rollback procedure](local-runtime.md#upgrade-an-existing-installation) separately with a disposable copy of an older profile.

A signed macOS package with `NOTARY_KEY` set first runs [the notarization preflight](../scripts/notary-preflight.sh), before compiling. It fails at once on a malformed `.p8` or on Apple rejecting the key (HTTP 401 or 403), naming the setting to check. A timeout, network error or other server error only warns, and notarization proceeds as before. Unsigned builds skip it.

## Related docs

- [Current limits](limits.md)
- [Implementation coverage and behavioral contracts](verification.md)

## Notes

Use `cargo test --locked --workspace --features mercury-cliproxyapi-launcher/gateway --no-fail-fast` from the repo root after the setup in the README. The CLIProxyAPI launcher feature runs the gateway startup and local environment precedence tests. Live third-party service checks are described with the relevant adapter.