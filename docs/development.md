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

### Rust toolchain selection

The repository selects the rolling `stable` channel in [rust-toolchain.toml](../rust-toolchain.toml). Rust-consuming workflows explicitly set `RUSTUP_TOOLCHAIN=stable` and update that channel before use; updating it alone would not override a hosted runner's older default compiler. CI records the resolved compiler and Cargo identity. Do not replace this with a fixed numeric compiler pin. Keep `Cargo.lock` locked; a minimum supported Rust version is a compatibility floor, not the build compiler selection. Local source builds should run `rustup update stable` before compiling. The Docker builder follows stable on Bookworm; use a fresh builder pull rather than a cached numeric-version image.

The [PR checks and tests](../.github/workflows/pr-check-tests.yml) workflow runs only for a pull request labeled `run-ci`. It checks the normal locked workspace configuration on Ubuntu 24.04 and Windows 2022, builds the provider host, and validates release-file contracts with synthetic payloads. It uses ordinary dev-profile code for the hosted CPU: no tuned release payload, installer packaging, tag, publication or installation. It is separate from the tag-only Build workflow and from the path-filtered focused checks. See [test execution and evidence scope](#full-test-execution-and-timing-evidence). The [0.5.6 rebuild note](rebuild-notes/0.5.6.md) records historical validation limits and packaging holds, not current authorization guidance.

The complete workspace jobs also build the locked, runner-safe `mercury` native executable and pass its absolute path in `MERCURY_TEST_DESKTOP_EXE`. The cold local-owner regression spawns it in gateway mode with an isolated profile, then verifies saved Chat/Responses/Messages wire selection after shutdown/restart. A package-only run must build and pass the same host explicitly; a missing host is an unmet test prerequisite, not a skipped assertion. This baseline fixture host is not the later Zen 4 release payload and does not enable packaging or publication.

### CI entrypoints at a glance

Use the trigger and the job's actual selection, not its name, to decide what evidence a run supplies. The workflow files are the executable inventory:

| Entry point | Workflows | Scope |
| --- | --- | --- |
| Reviewed PR `run-ci` labeling event | [PR checks and tests](../.github/workflows/pr-check-tests.yml), [Standards](../.github/workflows/standards.yml), [Security](../.github/workflows/security.yml) | Ordinary workspace coverage, repository policy and security are separate obligations. Standards also has main-push/manual triggers; Security adds main-push, weekly and manual triggers. |
| Path-selected regression or measurement run | [Desktop](../.github/workflows/desktop-regressions.yml), [Discord](../.github/workflows/discord-delivery.yml), [terminal](../.github/workflows/terminal-resolve.yml), [catalog](../.github/workflows/native-catalog.yml), [Responses](../.github/workflows/responses-deadline.yml), [publication](../.github/workflows/turn-publication.yml), [layout timings](../.github/workflows/desktop-layout-timings.yml) | Each keeps its own triggers, platforms and selectors; none supplies the full ordinary inventory. |
| Matching release tag | [Build](../.github/workflows/build.yml) | Tag-only code checks and dependent status jobs. Legacy Windows signing, packaging, staging, smoke and production upload are disabled; final packages use the gated manual paths. |
| Product packaging/smoke | [CUA installer](../.github/workflows/cua-installer.yml), [Zen 4 Windows](../.github/workflows/zen4-windows.yml), [CachyOS](../.github/workflows/cachyos-v3.yml) | CUA and Zen 4 are manual, production-default-off and exact-source gated. CachyOS retains its native build/check path, but legacy production export and its paired publisher are disabled. See the [production hold](#prepare-windows-release-attachments). |
| Explicit publisher | [Manual prerelease](../.github/workflows/daily-prerelease.yml), [tested ports](../.github/workflows/mercury-port-publish.yml) | Different inputs and write boundaries; neither follows from a passing check/test job. |
| Activity and reports | [PR activity](../.github/workflows/pr-activity.yml), [triage](../.github/workflows/pr-triage.yml), [CI review](../.github/workflows/ci-review.yml), [main red](../.github/workflows/main-red.yml) | Routing and diagnostics, not application test coverage. The automatic main-red path is dormant while Build has no main-push trigger. |
| Cache and upstream maintenance | [Warm cache](../.github/workflows/warm-cache.yml), [upstream sync](../.github/workflows/upstream-sync.yml) | Warm cache runs on main-push/manual triggers; upstream sync is a manual draft-port audit. Neither is a released payload. |

### Full test execution and timing evidence

Each platform builds its locked workspace test targets **once**, then eight jobs reuse that platform's archive and execute disjoint nextest partitions `slice:1/8` through `slice:8/8`. Ubuntu and Windows have independent producers, so one platform does not wait for the other's compilation. There is no full-workspace macOS lane. The sixteen execution jobs share the account-wide Actions concurrency allowance with other workflows; spare slots are not reserved, and queued jobs do not pool their CPUs into the compiler.

Builds and consumers use checksum-pinned **cargo-nextest 0.9.154**. The [CI profile](../.config/nextest.toml) retains CPU-count threads within each runner, no retries and no fail-fast. Existing fixture-owned profiles, child processes and deadlines stay in place; slow-test warnings do not shorten their deadlines. Normal-build checks remain because test dev-dependencies enable extra features. The producer updates rolling stable once and records its exact compiler stdout; consumers execute prebuilt binaries rather than rebuilding under another resolution of stable.

The [runtime fixture transport](../scripts/ci_fixtures.py) carries the complete pinned Python runtime, Python plugin host, native desktop/gateway owner host, Warlock executable and adapters, and prebuilt portable MCP peer. Each consumer materializes the peer in a new current-user-private directory, with a new private test-temp root and no local compilation. Producer and consumer absolute workspace paths must match: existing tests embed executable and manifest paths at compile time, which nextest metadata remapping cannot rewrite. Restore refuses changed existing files, escaping paths, links in transported archives and mismatched bytes.

The [inventory guard](../scripts/ci_inventory.py) reconciles identities, not a headline count. Counts can differ by OS and revision. Keep this chain complete **separately for each platform**:

| Phase | Required evidence |
| --- | --- |
| Compile | `workspace-artifacts.jsonl` contains Cargo's actual test artifacts from the single archive-producing compilation with the unchanged locked workspace feature selection. |
| Discover | The full unpartitioned `workspace-inventory.json` lists exactly those executable paths. Every suite is listed, counts agree, the ordinary selection is nonempty and no ordinary case is filtered out. |
| Execute | Eight disjoint ordinary partitions reuse the same archive and runtime fixtures. Existing ignored tests remain separate, not passed by omission. Every shard retains its raw JUnit and monotonic phase/exit receipt, including partial failure output when available. |
| Reconcile | The [fan-out verifier](../scripts/ci_fanout.py) authenticates the exact successful build and all eight execution jobs, their source/tree/ordered parents, workflow/run/attempt, upload IDs and digests. The union of the eight raw JUnits must contain each selected `(binary, test)` exactly once. Missing, unknown, duplicate, skipped, failed or retried cases fail, even if aggregate counts happen to match. |
| Doctests | The producer runs the separate full-workspace `cargo test --doc --no-fail-fast` once after test compilation. A late doctest failure does not suppress already-ready ordinary shards, but still fails the final aggregate. Nextest/JUnit cannot certify doctests. |

The `status_report_environment` and ACP `editor` custom harnesses each expose one ordinary assertion-bearing case. Discovery-only tripwire environments must not leak into execution. Real execution retains the original role/capture and stdio entry points, not replacement libtest workers. Special ignored fixtures such as the Reading render still need their explicit focused steps.

The producer keeps two exact output-diagnostic observations separate from the ordinary inventory. They retain their own selector, exit and one-case summary checks, but cannot replace any shard result or clear an ordinary failure. The final per-OS jobs retain the check names `Workspace checks and tests (ubuntu-24.04)` and `Workspace checks and tests (windows-2022)` as genuine aggregators, not compile-only aliases. Windows release applicability carries the authenticated **build producer's** compiler identity, never a fresh query of the aggregation runner.

Artifacts are named by purpose, OS, run and attempt; shard evidence also includes its index. Reusable `workspace-payload-OS-RUN-ATTEMPT` archives are retained for one day; build/shard evidence, producer diagnostics and final `workspace-test-evidence-OS-RUN-ATTEMPT` coverage are retained for seven days. Payload readiness is not producer success. Aggregation remains eligible after upstream failure and rejects incomplete evidence instead of silently skipping the obligation.

[Phase timing](../scripts/ci_timed.py) measures command wall time, not CPU time or a promised speedup. Compare complete same-OS critical paths, including archive production, transfer/setup and the slowest shard; do not add concurrent durations or describe cache-assisted compilation as faster test execution. The Python guard suites use synthetic files and mocked API responses, not application-performance measurements. Consumer logs also emit `MERCURY_CI_STAGE` clocks for authenticated payload download/envelope processing, nextest extraction/listing, fixture restoration and environment publication. Each row reports monotonic elapsed wall time and actual success/failure without replacing the original evidence schema or swallowing a failure. These clocks separate transport/setup costs from JUnit test-body time; they do not establish a speedup on their own. See [evidence limits](verification.md#read-the-evidence-at-its-actual-scope).

The [desktop regressions](../.github/workflows/desktop-regressions.yml) exercise no-reporting startup, affirmative guest signup, fork-only release URLs and checksums, the provider picker, local costs and the gateway inventory on Windows and Linux. Plugin updates stay on by default. Test registration paths use isolated profiles, not a live signup. A passing check is not a release build. The gateway tests need the separate `mercury-python-host` executable, not just a Python interpreter. The workflow builds it and sets `MERCURY_PYTHON_HOST` so a clean runner can discover the fixture provider. The same job checks Markdown system placement across reopen and refresh, MCP coexistence, approval and private review, and post-commit provider callbacks against the pinned Python host.

The same workflow exercises the registered Python provider with and without an explicit context reference. It also checks the consent argument in the RPC suite, Teams classification for every advertised method and backup isolation for each supported provider.

### Shared focused builds, not shared feature assumptions

[Desktop focused regressions](../.github/workflows/desktop-regressions.yml) owns the former slash/UI, local-search and code-execution suites in one Ubuntu/Windows matrix. A small [stdlib planner](../scripts/ci_focused.py) selects the original logical suites from the actual checked-out PR merge's first-parent diff. It retains the union of the three automatic path triggers and manual dispatch. A local-search-only change stays local-search-only; unreadable events, unavailable push endpoints, unsupported patterns and unclassifiable changes conservatively run all suites. No PR API or write token is needed. Planner and workflow plumbing changes run all suites.

Linux keeps one shared lane. Windows runs code-execution in parallel with a desktop lane containing slash/UI and local search; each selected suite runs exactly once per OS. The planner first makes its conservative global selection, then partitions it by these fixed lanes. A lane with no selected suites stops after the cheap planner and contract checks: it does not restore Cargo artifacts or install Rust and Python.

Within a lane, selected suites share native libraries, pinned Python, one Cargo target directory and compatible compiler artifacts. A failed suite stops its own dependency chain but not other selected suites; cancellation or failed shared setup stops all consumers, and any real failure still leaves the job red. Their original Cargo package/target selections and libtest process boundaries stay separate: default gateway inventory is not assumed equivalent to the full workspace's unified features. The code-runtime override is scoped to code-execution steps; the provider-host override remains scoped to its original fixture block. Normal engine checks, fresh-runtime verification/cleanup and the explicit ignored Reading render/upload remain. Other focused workflows, both full-workspace platforms and Security are not removed or replaced by label-dependent skips.

The frozen [migration contract](../scripts/ci_focused_source_contract.json) records original triggers, commands and environments. `python -B -m unittest discover -s scripts -p test_ci_focused.py` checks the planner's conservative decisions and all migrated commands. `ci-focused-timings-OS-LANE` records command phase wall times without artifact-name collisions between Windows lanes. These times include compilation; compare complete same-OS critical paths and record cache hits/misses before claiming a speedup, rather than adding parallel job durations. The check names are `Desktop focused regressions (ubuntu-24.04)`, `Desktop focused regressions (windows-2022 code execution)` and `Desktop focused regressions (windows-2022 desktop)`; repositories requiring old focused check names must update their protection configuration before retiring those requirements.

### Choose a focused check without changing the claim

Use [the verification map](verification.md) to select the owner and its fixtures. Record unmet prerequisites rather than silently skipping assertions or substituting a different feature set. A source parse, a synthetic receipt and a successful exact fixture answer different questions. None turns an incomplete or failing ordinary workspace run green. Compilation, native UI captures and real package smoke need their own results on the relevant platform.

The code-execution suite in [Desktop focused regressions](../.github/workflows/desktop-regressions.yml) runs selected Rust regressions on Ubuntu 24.04 and Windows 2022 when covered source or test paths change (and on manual dispatch). Its `cua::` selector covers the gateway computer-use schema, parser, refusal and authority regressions; it also checks that a Responses API reasoning summary reaches the subscribed chat and desktop fold renderer. This focused workflow is not the full workspace test suite.

The [Responses reasoning deadline focused checks](../.github/workflows/responses-deadline.yml) workflow runs the Mercury engine provider test module on Ubuntu 24.04 and Windows 2022 for matching pull requests and pushes to `main`, and on manual dispatch. It checks provider expiry handling without running the full workspace suite.

The [desktop backdrop checks](../.github/workflows/desktop-regressions.yml) use temporary profiles and a headless slider on Ubuntu and Windows. They exercise image replacement, fallback, texture refresh and blend persistence without opening a native file picker.

[Durable turn publication](../.github/workflows/turn-publication.yml) runs on Ubuntu for pull requests that touch the writer, compaction, or selected gateway publication paths, and on manual dispatch. The **Measure synthetic logical publication work** step reports per-phase test-only counts and WAL file growth. **Observe SQLite writes and flush syscalls** reports whole-fixture Linux `write*`, `pwrite*`, `fsync`, and `fdatasync` totals, including setup and reopen rather than just the sampled commits. Neither WAL growth nor syscall totals measure physical SSD traffic. The focused engine tests cover settled-history compaction, selected-route summary transport, configured spending limits, and server-confirmed recovery. They check that a retry keeps the current question after checkpoint rejection and that a smaller fallback model receives a summary before the conversation. The workflow also selects writer, admission, restricted-reply, hosted-lease, streaming-checkpoint and failed-commit recovery tests without running the full engine or gateway suites.

Changes to `crates/engine/src/provider.rs`, `crates/engine/src/provider/tests.rs`
or `crates/engine/tests/turn_limit_sync.rs` also select this workflow, as do
changes to the associated `turn_limit_sync` test modules. It keeps the existing
`context::` and completed-effect tests and adds the `turn_limit_sync_` library
filter, four exact Responses classification and single-send tests, and the
`--test turn_limit_sync` integration target. See the
[recovery selectors](verification.md#responses-model-turn-limit-regression-selectors)
for expected requests and results. These focused checks supplement the
[full inventory on both operating systems](#full-test-execution-and-timing-evidence).

The [desktop slash workflow](../.github/workflows/desktop-regressions.yml) also runs `window_bounds::tests::` and `settings_surface_tests::` on Ubuntu and Windows. These tests exercise scaled work areas and the settings surfaces in Current, Classic and Reading without opening a real desktop window. Its manual-compression regression checks that the desktop forwards `/compress` with a scoped deadline. The Portal user-bubble regression checks the theme-aware outline and fill in both light and dark palettes. The Reading checks exercise layout persistence, project navigation without creating a chat, delayed startup replies during browsing, draft and request ownership, and shortcut placement and recovery through the command palette. Its Linux job renders a new chat, project, light conversation, narrower window and interface settings with the native renderer. The `mercury-reading-screens` artifact uses a temporary profile and sample data, not a live provider.

Reading's composer uses native width-aware text shaping, growing from a compact line up to its scaled 150-pixel cap and shrinking again after deletion or widening. Its bounded measurement starts at the document's first line, not the editor's scrolled viewport, so moving the caret or scrolling cannot collapse a long draft. At the cap, the same editor owns scrolling; its content, focus and selection are not replaced. Its [composition presenter](../crates/desktop/src/wayland/reading.rs) keeps live IME text out of the saved draft, hides the placeholder only during nonempty preedit, and uses underlines/caret instead of selection-like filled blocks. Native IME stays enabled; commit inserts the exact supplied Unicode once, cancellation or focus loss clears transient presentation, and composition owns Enter until it ends. Other layouts retain their existing sizing and IME presentation. The [headless event/render regressions](../crates/desktop/src/ui/reading_surface_tests.rs) inject composition events; they do not establish the event sequence of a real installed Vietnamese input method.

The [Reading greeting catalog](../crates/desktop/assets/reading-greetings.tsv) is a UTF-8 asset: 600 tab-separated rows, each a context tag and three versions of one title (English, Simplified Chinese, Traditional Chinese). Keep rows in order: the last 256 choices are stored locally by row number in `reading-greetings.json`, not by title, name or session. The optional name and custom list live in the existing appearance preferences. Up to 32 custom entries, each bounded to 96 grapheme clusters and 384 bytes, use `|` as a separator and accept one `{name}` each. Edits can change the meaning of a custom slot. A missing or unreadable history starts a new rotation; failed writes only lose restart protection. The `reading_` checks cover all three languages, time boundaries, name substitution, fixed and custom modes, history across restarts, and stable typing without a send. No model or network participates in title selection.

The [native layout timings workflow](../.github/workflows/desktop-layout-timings.yml) compares Current (Ascend artwork), Classic and Reading in one release-profile desktop test binary per OS. It runs when the timing harness or workflow changes, or on manual dispatch. Use the raw `layout-samples` CSV artifacts for comparisons. For each light and dark new chat and 16-turn sample conversation, it applies a shared composer edit and presents the resulting state in all three layouts at 1220 × 800. Each has its own warmed widget cache and tiny-skia renderer. Every possible order runs equally often. After 12 warmups per layout, two passes of 36 samples record view, layout and draw preparation (`prepare_ns`) and the total through software raster readback (`full_ns`). The latter includes preparation; do not add the columns. Compare paired rounds on the same runner, not totals between operating systems. This is a synthetic redraw cost, not interactive GPU FPS, memory use, startup, model time or a speed gate.

The local-search suite in [Desktop focused regressions](../.github/workflows/desktop-regressions.yml) runs the local search coalescing and semantic regressions on Ubuntu 24.04 and Windows 2022 when their source, tests or catalog dependencies change.
The [Native catalog focused checks](../.github/workflows/native-catalog.yml) workflow runs catalog hot-path, snapshot and migration regressions on Ubuntu and Windows for matching pull requests. Look in the hot-path test log for [logical work counts](../crates/library/README.md#storage-and-concurrency), not disk I/O measurements.

### Check the compaction port without building the app

The [Compaction source-port regressions workflow](../.github/workflows/compaction-regressions.yml)
runs on matching PRs or manual dispatch, independently on Ubuntu 24.04 and
Windows 2022. It builds only the engine library and turn-limit integration target.
It checks full and selected inventories before running the ten exact opening-stamp
regressions, four exact compaction-boundary regressions, the library turn-sync
selection, and the complete unfiltered `turn_limit_sync` integration target.
A missing selector, ignored case, nonzero exit or incomplete final summary fails
the job. The `compaction-evidence` artifact records source commit/tree/parents,
commands, inventories and results. It contains no installer or release payload.
Source declarations and workflow setup alone are not passing native evidence;
verify the exact checked-out tree and each OS receipt before merging.

### Check the pinned driver without building an installer

The [CUA pinned check-only workflow](../.github/workflows/cua-check.yml) is the
actual 0.88.2 payload path for matching PRs or manual dispatch in the trusted
repository. `scripts/package-windows.ps1 -CuaCheckOnly` requires a fresh explicit
staging directory. It stages and verifies the pinned archive, four signed PEs,
ABI header, supplier notices, receipt and exact `--version`, then returns before
Mercury/Python dependency setup, Cargo app builds, Inno or installer production.
This mode executes the driver's bounded version probe; it is not a synthetic
file-only test. Hosted staging supplies its job token only to the two exact
pinned-ref supplier metadata requests. The archive download stays unauthenticated,
and supplier credentials are not forwarded on redirects or stored in receipts.
A rate-limit response still fails the single request; staging does not retry it.

The workflow separately builds the portable candidate-engine `cua_check`
example and runs it through [the bounded probe](../scripts/probe-cua-windows.py).
It uses the production `TrustedStdioSession` API and fixed `mcp --legacy-mcp`
argv for actual initialization, first list, second real refresh and close,
with zero `tools/call`. It does not capture a desktop, send input, install an
app, or validate DPI. Inspect the exact checkout identity and small compatibility
receipt, not just a workflow title. Before staging executes the driver, the
workflow runs the independent `--supervisor-self-test` preflight. Its private
child/grandchild checks exercise the 512 MiB process and 1 GiB Job caps,
normal/forced cleanup, output saturation and injected monitor failure, with
stopped drains and zero final members. The small JSON receipt is separate from
driver evidence; fake-boundary unit tests are not real Windows API acceptance.

For a PR run, compare the commit, tree and both ordered parents in
`source-identity.json` with the tested merge on GitHub. A shallow checkout can
hide the parents even when the tree matches. The metadata job fetches two
levels of history; an empty parent list is not merge evidence.

By contrast, `scripts/smoke-windows.ps1 -Archive PATH -CheckOnly` validates the
portable ZIP's receipt/layout without launching anything. Empty ordinary package
files, such as Python's `pydoc_data/__init__.py`, are valid ZIP members; required
application/Python launch files and pinned CUA payloads remain nonempty. Archive
path, duplicate/case-collision, symlink/encrypted-member and receipt/pin checks
still apply. The full smoke mode is a separate product check. Offline `scripts/test_cua_payload.py`,
`scripts/test_windows_release.py`, and `scripts/test_release_publication.py`
exercise synthetic file/API fixtures; they cannot certify real signatures,
Windows process cleanup, successful publication or an actual driver. The native
MCP transcript peer also remains synthetic even though it uses real pipes and
processes. See [computer-use verification](verification.md#computer-use-verification)
for its setup and the ordinary focused selectors.

### Compare CUA wrapper costs

Performance measurement is deferred, optional and manual-only; it is not a
default merge or release acceptance prerequisite. Retain failed/cancelled
runs as such, with no speedup claim. The retained full harness below is not a request to
repeat its four builds; focused follow-up measurement is separate work after
both required changes have merged.

Before timing anything, the workflow checks the builder against the pinned
baseline archive and exercises the protocol, deadline, output accounting,
evidence verifier and Job ownership with synthetic processes. A pass means
those checks ran, not that the wrapper got faster. For the comparison, inspect
both passes and the identical-binary control. Receipt publication uses only
the time left on the original 115-second clock, not another diagnostics window.

The loader can inspect an older overlay, but a matched run needs the peer
input receipts and each arm’s MCP source hash and arguments. A missing pair
stops the build before it creates the output tree. On Windows the peer may
report the working directory and executable with independent `\\?\` drive
prefixes. The supervisor checks both against the owned paths while they exist.
Replay checks the original strings by digest, without reopening a retired peer.

If the monitor stops a run, start with `monitor origin` in the traceback.
Its source label and line identify the check that failed, rather than the
worker that noticed it. The phase, event number and numeric OS error help
separate a directory walk from a Job failure without exposing paths or
payloads. On abort the supervisor reaps the Job and drains the console readers
before cleanup, even if the first worker handshake failed.

The retained full harness compares the exact PR54 baseline
`aefd73e97b35ac14609ce793649243578d1956ba` and exact candidate using one identical,
hash-bound test-only worker overlay. The baseline, one byte-identical control
and the candidate use matched locked ordinary-release builds and portable CPU flags;
the allocation diagnostic uses separate instrumented binaries. The baseline
and candidate compile in parallel, with at most two Cargo jobs per archive.
Both timing builds must finish successfully before the allocation builds start.
Each archive reuses only its own intermediate dependencies. All four workers
must be freshly compiled in separate target directories. A failed pair drains
before the job exits, without publishing a build manifest. Compiler timings
are logged separately and are not benchmark results. The five Windows
Job probes run before compilation so a broken supervisor fails quickly. The
build repeats them in its own private directory for the verified manifest. A
failed probe reports code locations and numeric system errors, not private
paths, exception text or a performance result. If the early probe or a
mechanism test fails before inventories exist, the upload contains only a
fixed `preflight` or `mechanisms` failure marker, never the private fixture.
Job membership checks discard short PID lists and increase the buffer up to
4,096 entries. Only a complete snapshot can prove an empty Job. The authored
preflight enables failure-only diagnostics: at most seven query statuses,
capacities, assigned/listed counts and return lengths, never process IDs or
paths. Those diagnostics do not add retries or change any deadline. A query
failure during outer-Job cleanup retains its original bounded diagnostic too.
During the authored tree probe, the deliberate hard kill can interrupt an
in-flight live-membership query. If that query exhausts its list attempts after
the hard timer has fired, it establishes no new witness; only an earlier complete
live-tree witness can proceed to the unchanged forced-cleanup assertions.
Before the hard deadline, malformed counts and other query failures remain
fatal. Complete final Job emptiness and both exact watchdog exit codes are still
required. Final process signals must arrive within the same drain window, not a
new timeout per handle.
The benchmark roots and Python
probe grandchildren use explicit pipes or null handles without a console, so
an implicit console host cannot enter the set of expected images. Detaching
from the console does not detach the process from its Job. Wrapper fixtures
and native-peer payloads are synthetic, not captured user data or driver timing.
The benchmark job disables Git line-ending conversion for checkout and both
archives. A CRLF rewrite changes the files the overlay hashes; fix the checkout,
not the expected hashes.

The measurement contract retains both passes, all launch/measurement orders and
all 1728 timing rows, checks independent output/call-count oracles, and reports
per-case/per-pass medians, spread and paired differences against control health.
Worker cycles exclude separately observed peer CPU. Requested Rust allocation
bytes are not native allocator usage or RSS. The independent 115-second
measurement deadline excludes builds; incomplete schedules, cap/monitor faults
or unbalanced cleanup are failures, not smaller successful runs. No speedup is
claimed before actual rows and receipts pass verification. An ordinary-release
wrapper result does not establish final znver4 installer performance, PGO gains,
real capture latency or Windows DPI behavior.

For an independently authorized manual [matched wrapper workflow](../.github/workflows/cua-wrapper-perf.yml) run,
open the artifact for the exact run and attempt. The `run-ci` label does not
start this workflow. Look for the MCP and CUA test inventories, `build.json`, and the JSON and JSONL files directly under
`results/`. Check `run.json` and the verification step before interpreting
`summary.json`. A failed job can still upload partial rows and diagnostics;
a build manifest alone is not a measurement. The workflow excludes source
archives, binaries, private peer traces and raw fixture bodies.

The supervisor tests read real source files, not a replacement for the older
wrapper. Git checks out the overlay and common peer with LF line endings so
that their hashes survive a Windows checkout. Keep the job’s Git override:
the old baseline has no such attributes. In a full checkout, prepare the two
baseline files outside the measurement directory. In PowerShell, use a new
archive path in a private temporary directory:

```powershell
$env:MERCURY_CUA_TEST_BASE_ARCHIVE = Join-Path $env:TEMP ("cua-" + [guid]::NewGuid() + ".tar")
git --no-replace-objects -c core.autocrlf=false archive --format=tar --output "$env:MERCURY_CUA_TEST_BASE_ARCHIVE" aefd73e97b35ac14609ce793649243578d1956ba -- crates/gateway/src/cua.rs crates/engine/src/mcp.rs
if ($LASTEXITCODE -ne 0) { throw 'Baseline archive failed' }
python -B scripts/test_cua_wrapper_perf_build.py
python -B scripts/test_cua_wrapper_perf_deadline.py
python -B scripts/test_cua_wrapper_perf.py
```

The fixtures check the manifest, source identities and deadline handling with
simulated processes. Only the hosted run exercises the Windows jobs and
collects timings. A passing fixture run is not a speedup.

The [CUA Windows installer](../.github/workflows/cua-installer.yml) is now a
separate manual production path for 0.88.2, disabled by default and subject to
the [exact-source release gate](#prepare-windows-release-attachments). A passing
metadata check or benchmark does not enable it.

The [CachyOS x86-64-v3 standalone](../.github/workflows/cachyos-v3.yml) workflow still builds one desktop ELF in the official digest-pinned CachyOS v3 image, applies Rust's x86-64-v3 target, and checks the visible window, version and embedded license notice. Its legacy production artifact export and paired Windows/CachyOS publisher are disabled, with publication write permission removed. The retained `windows_run_id` input and historical commands do not enable that publisher. This path supplies neither the final Windows stage nor an alternate updater publication route.

The [Terminal unknown-admission recovery](../.github/workflows/terminal-resolve.yml) workflow runs focused interactive CLI chat regressions on Ubuntu 24.04 and Windows 2022 for matching pull requests and pushes, and on manual dispatch. It checks `:resolve ADMISSION` without running the full workspace suite.

The [PR activity workflow](../.github/workflows/pr-activity.yml) signals PR opens, reopens, draft changes, pushes and CI requests. It has no token permissions and checks out no code. [PR triage](../.github/workflows/pr-triage.yml) runs on the default branch and verifies the source repository, branch and commit through the API before updating one comment with the change size and review prompts. Only the [trusted script](../scripts/pr_triage.py) can write the comment or clear the request label.

To refresh a missing summary, run `gh workflow run pr-triage.yml --ref main -f pr=NUMBER`. This works even when a merge conflict or pending fork approval prevents the activity workflow from running. Refreshing triage does not start CI.

After reviewing the current diff, apply the **run-ci** label in GitHub or run `gh pr edit NUMBER --add-label run-ci`. This starts the label-gated Standards, Security, and PR checks and tests workflows on the PR merge revision, including for forks. Their jobs use the merge revision or explicit head/base SHAs as defined in each workflow; use PR-triggered checks, not workflow-dispatch runs, as merge evidence. Build is currently tag-only and is not started by this label; path-filtered focused workflows follow their own triggers. A fork may also need GitHub's **Approve and run workflows** action. Triage removes the label so it can be applied again. A new push always needs another review and request. If the label is still present, remove and reapply it. Resolve merge conflicts before requesting CI.

Only the label added in that event starts the label-gated checks. GitHub may show skipped jobs for other labels. They cannot replace required checks or cancel a reviewed run. Verify the checks for the latest commit before merging. The Actions tab's **Run workflow** runs an individual workflow against a branch or tag and omits PR-only checks. Use the label for PR verification.

- [Build](../.github/workflows/build.yml) runs only on `v*` or `souffle-build*` tag pushes: no PR, main-push or manual trigger. In that reachable path, the `build` matrix selects Windows 2022 only. The Ubuntu `build-macos` job reports the required `build (macos-15)` check as successful and deferred when macOS checks are not selected; tag pushes do not run a macOS build. The workflow retains conditional PR/main package and test logic, but the current trigger does not execute it. The Linux, macOS, and pull-request details below describe those dormant branches, not current checks.

  The [Rust size check](../scripts/check-rust-size.sh) compares the pull request's merge commit with its first parent. It rejects a new Rust file over 2,000 lines or a change that crosses the limit after merging with `main`. Main push checks use the previous branch tip.

  In the dormant pull-request branch, [the macOS check](../scripts/needs-macos.sh) skips the macOS build only for known documentation and repository metadata; Rust, build inputs, cross-boundary moves, and an unreadable diff require it. The source's `build-macos` reporter names `build (macos-15)` and is included in `Build passed` when that branch is enabled. Under today's tag-only trigger, those PR/main conditions do not run and the build matrix selects Windows 2022 only. Run `scripts/needs-macos.sh origin/main HEAD` to inspect path classification, not to infer a scheduled Build job.

  The current Build tag path skips its pull-request-only cache restore and is not cancelled by main-push or PR concurrency rules. Warm cache runs on `main` pushes or manual dispatch, saves only Ubuntu and Windows cache entries, and publishes nothing. Because Build has no PR trigger, there is no current PR Build consumer for those caches. If a PR trigger is restored, its cache, mutation and `Build passed` checks apply; include new Build jobs in that job's `needs` list.

  On a pull request, `Changed code is tested` runs [cargo-mutants](https://mutants.rs/) on the Rust lines the pull request changes. Lint lists the mutants for the same merge diff and requests one job per 16 mutants, up to eight jobs per platform. Windows-only modules named `*.windows.rs` run on Windows. All other Rust files keep their existing Linux coverage. Each mutant goes to one job. An empty list needs no mutation runner. The lint summary records both counts. It builds with the `mutants` profile, which keeps incremental compilation on so each mutant rebuilds only what changed. When a CLIProxyAPI launcher entry point changes, its feature is enabled so the mutation tests run the corresponding binary. The job installs Bun 1.4.5 for the linked WhatsApp tests. It breaks each changed function in small ways, such as returning a default value or flipping a comparison, and fails if the tests still pass with the code broken. When it fails, the job summary lists each surviving change: add a test that fails on it, or remove the code if nothing needs it. Include the bundled Python host when running this check locally so the engine tests can find it in the isolated build directory. Warlock-owning packages enable the optional feature in their test builds. Build and mutation jobs verify and unpack Warlock v0.5.5 so both transports run the approval fixtures. Put the same Bun version on PATH or set the MERCURY_BUN environment variable.

  Ubuntu Build and Warm cache jobs use the runner's apt sources first. If updating indexes or downloading packages fails or exceeds its time limit, they retry through the official Ubuntu archive with normal signature verification before starting package installation.

  Linux Build and mutation runners also provision the pinned TinyASR English/Russian/Ukrainian pack and shared Silero VAD with `scripts/fetch-native-voice-test-model.sh`. The gzip downloads are checksum-verified, extracted for inference tests, and not retained as cache files. The tests use checked-in [synthetic neural speech](../crates/native-speech/tests/fixtures/README.md); neither a microphone nor a text-to-speech installation is needed. The adapter unit tests need no model. To run the pinned-model inference regression on Linux, fetch the assets into an absolute path of your choice, then run `MERCURY_TEST_TINYASR_DIR=/path/to/tinyasr-v10 cargo test --locked --profile mutants -p mercury-engine --lib transcribe::tests::pinned_tinyasr_speech_transcribes_pcm_and_matches_a_custom_wake_phrase`. For local mutation tests, export the same model variable first.

  ```sh
  git diff "$(git merge-base origin/main HEAD)" -- '*.rs' > pr.diff
  cargo mutants --workspace --in-diff pr.diff --profile mutants --cargo-arg=--locked --cargo-arg=--package=mercury-python-host
  ```

  Desktop tests that need a fresh process-wide profile start with `if !crate::interaction_tests::in_isolated_profile() { return; }` instead of being `#[ignore]`d (sync tests can wrap their body in `isolated_ui_test`). The call reruns that one test in a child process with a new empty profile, so CI runs it with the rest of the suite. Keep `#[ignore]` only for a test that needs a real account or network service, and say which in its reason.

  The [Discord heartbeat recovery fixture](../crates/plugins/discord/src/fixtures.rs) requests a heartbeat after disabling acknowledgements. Each connection uses the regular fixture interval. Run `cargo test --locked -p mercury-discord-plugin --lib discord_missing_heartbeat_ack_resumes_then_invalid_session_reports_gap` to reproduce the scenario.

  The [Discord delivery regressions](../.github/workflows/discord-delivery.yml) workflow runs the Discord delivery test module on Ubuntu 24.04 and Windows 2022 for matching pull requests and pushes, and on manual dispatch. It covers caption-only upload fallback without running the full workspace suite.

  The [Desktop slash command regressions](../.github/workflows/desktop-regressions.yml) workflow runs `slash::skill_tests`, `chat_view::quick_entry_tests`, `chat_view::steering_tests`, `chat_view::interrupt_send_tests`, Chinese catalog validation and focused transcript resend cases on Ubuntu 24.04 and Windows 2022. Steering fixtures cover the actual desktop command-to-socket route and the real local/remote native gateway contract, with gated loopback inference and no live provider account. It runs for changes to selected Desktop and skill catalog sources, manifests and CI setup files, or on manual dispatch. Isolated fixtures verify request counts, filtering and installed skill eligibility. They also check that a failed skill submission keeps the typed command and attachments, and that a successful one clears only its own unchanged draft.

  Before packaging, the `Fetch Herdr Zig dependencies` step checks the [bundled translate-c source](../vendor/herdr-translate-c/README.md) against the hash in the pinned Ghostty manifest. A new pin without a bundle uses a 30-second Codeberg Git prefetch. On Windows, the step also downloads Wuffs' lazy archives over HTTPS with bounded retries and verifies their Zig package hashes against the pinned manifest. The step makes up to five attempts to fetch the non-lazy Zig dependencies, with a 75-second timeout per attempt. Zig stores verified packages in the Ghostty checkout selected by `Cargo.lock` for the packaging build to reuse.

  Packaging requires Bun 1.4 or newer. The workflow installs Bun 1.4.5, and [the WhatsApp bridge staging script](../scripts/stage-whatsapp-bridge.py) runs `bun install --frozen-lockfile` before each package script bundles the bridge. A local package build needs the same Bun version on `PATH`, or `MERCURY_BUN` set to its executable.

  Windows packaging copies the [license and source notices](../scripts/reliquary-notices.py) with `--no-verify`: it does not probe `Mercury.exe --licenses` or enforce the source-offer validation, and a staging error warns instead of stopping the installer. The license files and source notice remain in the payload. Explicit audits and other platforms retain the checked path. The same notice helper stages [TinyASR runtime/model Apache-2.0 texts and Silero VAD MIT attribution](../SPEECH-NOTICE), without bundling model payloads. The executable's `--licenses` path embeds the full speech texts for standalone distributions. Preserve them in redistributed application or model bundles. `python -B scripts/test_standards.py GovernanceNotices` covers copy-only staging, the separate checked mode, and exact ZIP/TAR notice coverage with synthetic files without compiling the application; run it after notice changes.

- The Build workflow's `rust-only` job runs [the Rust-only check](../scripts/check-rust-only.sh). It fails a change that adds source in another language, another ecosystem's package manifest, or a crate from a different UI or runtime stack. A non-Rust file that is genuinely needed goes in [the allowlist](../.github/rust-only-allow) with why. Run `scripts/check-rust-only.sh origin/main HEAD` to reproduce it. The same job runs [the Rust size check](../scripts/check-rust-size.sh): a change that takes a Rust file past 2,000 lines, or adds one over it, fails. A file that was already over the limit gets a warning when it grows; split it into a module folder when you next work in it. Run `scripts/check-rust-size.sh origin/main HEAD` to reproduce it.
- The tag Build Windows job uploads `Mercury-<version>-windows-x86_64-znver4` after its own package checks and smoke pass; inspect the overall `Build passed` result separately before using it. It does not create a GitHub Release. The manual prerelease publisher is separate and described below.
- The [Manual prerelease publisher](../.github/workflows/daily-prerelease.yml) runs only on manual dispatch; it is not scheduled. It looks for the latest successful `build.yml` push on `main` and exits if none exists or the run is not newer than the latest `v<version>-main.<run>` tag. The current tag-only Build trigger creates no new main-push runs. On its current path, Build uploads `Mercury-<version>-windows-x86_64-znver4`, not the `Mercury-Linux`, `Mercury-macOS` and `Mercury-Windows` artifacts the publisher requires; there is no current workflow producer for those required inputs. The publisher can proceed only from an eligible historical run that already has them. When the required artifacts are present, it validates expected package files and publishes `v<version>-main.<run>` from the source build's commit.
- [Upstream sync](../.github/workflows/upstream-sync.yml) runs manually and opens one draft PR at a time with up to 1,200 upstream mainline commits. In GitHub Actions, choose **Upstream sync**, **Run workflow**, the `main` branch and a batch size. You can also run `gh workflow run upstream-sync.yml --repo itsflownium/mercury-hermes-rust-rewrite -f batch=1200`. If the brief is too long for the PR description, the description links to the full file written by [the brief script](../scripts/upstream-brief.sh). The Rust-only check requires a Rust change or a line in the brief that starts with `Port: none needed` and gives a reason. The separate Hermes Cloud publisher, broker and porting schedule continue independently of this manual audit workflow.
- The Build workflow's `bot-screen` job installs TigerVNC and the Xfce core on Linux and runs the bot Screen tests against a real screen: it starts one, takes its thumbnail, hides it while a viewer holds control, and stops it. Run `cargo test --locked -p mercury-engine bot_desktop -- --include-ignored` on a Linux host with those packages to reproduce it.
- [Security](../.github/workflows/security.yml) checks dependency sources and licenses, credentials and workflows. CodeQL scans GitHub Actions, JavaScript and TypeScript, Python and Rust. The workflow pins `init` and `analyze` to the same commit for [CodeQL Action v4.39.7](https://github.com/github/codeql-action/releases/tag/v4.39.7). Update both pins together. The scans use `build-mode: none`, so they do not verify that Mercury compiles. See the [security policy](../SECURITY.md) for reporting.
  If the secrets job fails, look for `scan-location` in the log. Its fingerprint
  identifies the commit, file, rule and line. Inspect that revision locally;
  don’t paste a suspected secret into a review. The log omits the matched text,
  and the job keeps the scanner’s exit code.
  A repeatable test vector is not a credential. Recompute it from the fixture
  inputs at the flagged revision before classifying a false positive. Keep
  the fingerprint specific to that commit, path, rule and line.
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

This tree prepares **Soufflé 0.5.6**. The [release notes](../releases/v0.5.6.md) and [historical validation scope](rebuild-notes/0.5.6.md) describe source work, not evidence of a built or published package. Before cutting a release, validate the integrated revision with locked metadata, workspace checks and tests in GitHub Actions, then verify the actual payload separately. A version edit or successful check/test run does not tag, package, publish or install anything. The linked 0.5.0 Windows download does not include Reading.

Update the workspace version in `Cargo.toml`, the workspace packages in `Cargo.lock` and `CFBundleShortVersionString` in `packaging/macos/Info.plist`. Verify the lockfile with `cargo metadata --locked --format-version 1`. Keep the Linux upgrade fixture on the previous version.

Put the release title on the first line of `releases/v<version>.md` as `# <name>` and the release notes below it. Use that reviewed text when manually creating a release. The current tag-only [Build workflow](../.github/workflows/build.yml) does not read the notes file or publish a release; its PR mutation logic remains dormant.

After integration and release validation, a `v<version>` tag push starts Build and uploads Actions artifacts, **not a GitHub Release**. Publication is a separate maintainer operation using the verified files. The updater orders `v<version>` before that version's `-main.<run>` builds.

### Prepare Windows Release attachments

The manual [Zen 4 workflow](../.github/workflows/zen4-windows.yml) and
[CUA installer workflow](../.github/workflows/cua-installer.yml) keep
`production: false` by default. Zen 4 also keeps `publish: false`. The existing
[release gate](../scripts/release_gate.py) keeps the historical PR54 proof
(`pr54_head`). Supply `migration_pr` and `migration_head` for the CUA change,
and `compaction_pr` and `compaction_head` for model-turn recovery. Use the
actual, distinct PR numbers and exact reviewed head SHAs. PR55 and PR56 name
parallel work, not assumed remote numbers or a required merge order. Both must
be checked and merged into `main` before the final 0.5.6 installer.

Either change can land last. Both merge SHAs must be in the history of the
exact checked final integration. As an agent integration treatment of that
existing requirement, a later independently reviewed PR may supply the final
source via the paired `integration_pr` and `integration_head` fields. It must
be distinct from PR54 and both original role identities; neither role is
replaced. When supplied, its actual merge must be `source`, not merely an
ancestor. Without these fields, the final source remains one of the two role
merges. No UI/follow-up PR number is assumed.

`source` must match trusted current `main` and `tree` the tested combined tree.
An unchecked descendant or results from the two earlier heads alone are
insufficient. The later integration receives the same trusted merged-PR,
ancestry, full applicable checks/statuses, workflow, suite, run, event, attempt,
job, actual native checkout, merge-parent, unchanged-base and exact-tree
validation. Recheck `main` before proceeding. This extends the proof of the
existing final-source requirement; it is not a new acceptance gate or a user
quotation.

All 25 named job and workflow identities, including all four CodeQL languages,
remain mandatory for each required PR alongside applicable branch rules.
The CUA migration also requires `Windows CUA 0.88.2 metadata only`; it is not
an additional requirement on a standalone compaction or later integration PR
unless applicable policy requires it. Performance proof is optional: an
explicitly selected or policy-required performance check must still pass all
success and native-source provenance checks. Only an unselected,
non-policy-required performance check positively bound by Actions API
readback to the exact repository, head, workflow, suite, run, attempt and job
may be deferred. Failed, cancelled and pending histories remain unchanged,
not green or measured evidence. Commit statuses and unrelated failed or
incomplete checks still block. Landing either role or a later integration last
does not waive applicable final-source evidence. The five narrow historical
cancellation exceptions remain limited to PR54.

The gate checks the reviewed source before the production build.
It revalidates immediately before production; the publisher revalidates again. A placeholder
gate JSON is not proof. Real payload/native smoke, CPU compatibility and
release validation still need separate authorization and evidence; source
integration or performance deferral does not lift the production hold.
Legacy tag Build Windows signing, installer, staging, smoke and production-upload steps are
disabled. CachyOS retains its code/native checks but exports no production
asset, and its paired publisher is disabled. None is an alternate release gate.

Check the [publisher's provenance](../scripts/publish-windows-release.py) for
both PR numbers, reviewed heads and actual merge SHAs alongside the SHA-256 of
the exact proof bytes. This does not change the six files below or add keys to
BUILD-INFO. Match the same-run artifact ID and digest: the upload action emits
bare hex, while the API requires `sha256:`. The publisher rechecks the gate
and updater ordering before writing and again before making the draft public.
It refuses a competing equal version and does not replace assets. After the
publisher exits, verify the overall workflow, public release, both updater
aliases and the feed. A draft or an in-progress run is not that evidence.

The dispatch commit selects the source. Gate outputs never select a checkout.
Both Windows builds and the Zen 4 publisher compare the checked-out commit
and tree with the reviewed pair before running any repository code.

The gated Zen 4 production path targets `x86_64-pc-windows-msvc` with
`-C target-cpu=znver4`. It reuses the final integrated tree's successful Windows
PR workspace evidence rather than repeating a full development-profile workspace
check/test in the release job. Reuse requires the same resolved compiler/Cargo
identity and normal locked gateway-feature recipe; missing or mismatched evidence
requires fresh PR validation. Before compiling and before emitting that record,
CI rejects compiler/target/profile overrides from workspace, ancestor and Cargo-home
configuration or environment; transport/registry-only Cargo tables are permitted.
This does not certify the optimized payload's runtime behavior. The release still builds a clean tuned payload, separately
builds the runner-safe Python probe host, checks package layout/receipts, stages
checksums and provenance, and verifies publication. Test-only MCP/Warlock and
desktop fixture builds stay in PR CI, not in the Zen 4 package job.
 Tag Build retains that package-target identity, but its
ordinary Cargo check, fixture-host build, workspace tests and optional composer
fixture build explicitly override execution to portable `x86-64`; it produces
no Windows package. After an authorized production build,
[the staging helper](../scripts/stage-windows-release.py) reads
`[workspace.package].version`, verifies nonempty installer/portable inputs and
copies them into a fresh `dist/release/` directory. It does not build or launch
the payload and refuses an existing stage. The Actions artifact name remains
`Mercury-<version>-windows-x86_64-znver4`.

For a 0.5.6 Zen 4 build, the staging contract is the following set of individual Release attachments. This table is an output contract, not a claim that those files have been built:

| File | Purpose |
| --- | --- |
| `Mercury-0.5.6-windows-x86_64-znver4-setup.exe` | Per-user installer; **Zen 4**, not generic x64 |
| `Mercury-0.5.6-windows-x86_64-znver4.zip` | Portable archive; retains `Mercury/Mercury.exe` internally |
| `Mercury-0.5.6-windows-x86_64-znver4-SHA256SUMS.txt` | SHA-256 for both downloads, both updater aliases and provenance |
| `Mercury-0.5.6-windows-x86_64-znver4-BUILD-INFO.txt` | Manifest version, source commit, run ID, target triple, CPU, profile and both payload hashes |
| `Mercury-windows-AMD64-setup.exe` | Byte-identical installer alias required by existing Mercury updaters |
| `Hermes-windows-AMD64-setup.exe` | Same installer bytes for older pre-rename updaters that request this exact asset |

Extract the Actions artifact first; its outer download ZIP is not the portable app ZIP. Inspect the overall workflow result and match the build-info commit to the reviewed source, then run `sha256sum --check Mercury-0.5.6-windows-x86_64-znver4-SHA256SUMS.txt` from the extracted directory. The checksum file uses UTF-8 without a BOM and hashes the actual staged filenames; it does not hash itself. A checksum proves byte identity, not runtime compatibility or test success.

Include both compatibility installer aliases when manually publishing an updater-compatible release. Current and pre-rename updaters select their exact asset names and GitHub's SHA-256 asset digest, not the text checksum file. Do not relabel a Zen 4 build as generic x64 or attach different CPU builds under the same alias. `Mercury.exe`, the portable root, installer AppId, per-user install path and protocol handler remain unchanged. Package/smoke scripts retain their unversioned and legacy compatibility inputs. The CUA workflow keeps the existing `Mercury-CUA-Windows-Installer` container and installer filename; the legacy CachyOS paired publisher is disabled. The dormant daily publisher still requires historical cross-platform artifact names and is not redirected to this stage.

Run `python -B scripts/test_windows_release.py` for offline metadata and synthetic file/version/hash checks. These fixtures never execute their synthetic `.exe` bytes or build an app. Real packaging and `scripts/smoke-windows.ps1` need separate payload evidence. The manual Zen 4 workflow intentionally does not smoke tuned payloads on an unknown hosted CPU; CUA production smoke still requires a compatible CPU; legacy tag smoke is disabled. A staging fixture, actual-driver metadata-only check or matched ordinary-release benchmark is not that evidence, nor Windows DPI or PGO acceptance. The separate CUA supplier-notice checks are required; general Windows notice staging stays advisory with `--no-verify`, and Build does not add a blocking Windows license-verification step.

### What a later push or dispatch would start

Version edits and local commits alone start nothing. Workflow triggers remain independent of artifact naming:

- **PR checks:** `run-ci` labeling starts Standards, Security and the ordinary workspace check/test matrix. Path-selected workflows follow their own push/PR/manual triggers. A passing focused check is not the label-gated matrix or a package result.
- **Tag Build:** a `v*` or `souffle-build*` push starts the reachable Rust-only, lint, bot-screen, portable Windows workspace and status checks, not PR mutation jobs or legacy Windows production/package/smoke steps. Build has no PR, main-push or manual trigger. The unrestricted focused push workflows—desktop, Discord, terminal and layout timings—also match tag pushes because [GitHub ignores path filters for tags](https://docs.github.com/en/actions/writing-workflows/workflow-syntax-for-github-actions#onpushpull_requestpull_request_targetpathspaths-ignore). Branch-only push workflows do not.
- **Windows production:** manual `zen4-windows.yml` and `cua-installer.yml` default to no production. After the exact merged-source gate, Zen 4 can build/upload the six-file stage; CUA targets pinned `0.88.2` with its existing container/installer names and full smoke path. Zen 4 publishes only when its separate `publish` input is also true. None of these outcomes is established for PR55 yet.
- **Separate publishers:** Zen 4's isolated publisher validates the same-run artifact ID/digest, source and six-file hashes, creates a draft first, and reads back both updater aliases before final publication. Inspect the final external release/feed and overall workflow result; the publisher cannot certify its own in-progress workflow as complete. Manual `daily-prerelease.yml` still needs an eligible historical main build and its cross-platform artifacts. The legacy CachyOS paired publisher is disabled. PR check/test CI performs none of these publications.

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