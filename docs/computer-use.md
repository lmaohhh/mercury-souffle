# Computer use foundation

[Mercury documentation](INDEX.md)

## Purpose

Document Mercury's pinned computer-use driver, authority boundaries, and the
behavior covered by focused checks.

## Overview

Mercury's gateway-owned, fail-closed adapter targets the pinned `cua-driver`
`0.88.2` MCP server. The Windows packaging path stages the exact x64 payload,
its pinned archive digest, a release receipt, and the runtime helpers.
A packaged launch discovers the adjacent owned payload, verifies every recorded
runtime file before enabling the tools, and makes computer use available by
default in eligible attended local chats. A source/developer launch may provide
explicit metadata when no owned package receipt is present:

```text
MERCURY_CUA_DRIVER_PATH=C:/path/to/cua-driver.exe
MERCURY_CUA_DRIVER_PACKAGE=cua-driver
MERCURY_CUA_DRIVER_VERSION=0.88.2
```

Mercury does not search PATH, accept a different version, or silently switch
away from an owned packaged driver. The stdio child receives a cleared
environment and only explicit non-secret values. The fixed invocation is
`mcp --legacy-mcp`, not the driver's newer default surface. Initialization
performs a real `tools/list`; the gateway then performs a second real listing
and validates the live schema before installing the session. Warm calls reuse
that session, not a cross-connection schema cache. See the
[driver configuration and receipt](configuration-reference.md#computer-use-driver).

## Authority and actions

The model-facing surface is limited to `computer_use` and the bounded
`computer_use_batch` tool. They are advertised only to an attended canonical
local-native turn with a valid profile, actor, route generation, and execution
generation. Channel, cron, delegated, restricted, and unattended turns do not
receive the surface.

## Model-facing arguments

If you do not know the target, call `{"action":"list_windows"}`, with no
other fields. Then call `capture` with the exact positive `pid` and `window_id`
and wait for its result before sending input. For example, if the listing
identified this target:

```json
{"action":"capture","pid":7,"window_id":11,"mode":"vision"}
```

For a click, use an `element_token` from that capture or both `x` and `y` from
that view, not both forms. Capture again after input before using the target for
more input. A capture result exposes only Mercury `som_...` element tokens,
bound to the profile, session, actor, route and execution generations, MCP
connection generation, target, and capture serial. The gateway keeps the
validated driver token private. A stale, foreign, malformed, or post-input
Mercury token is refused. Coordinate-only input also requires the captured
target and the same authority; omitting a token does not bypass that fence.

`computer_use` advertises a closed schema variant for each `action`. Every
variant except `list_windows` requires positive `pid` and `window_id`. The
table lists the other accepted fields. All input actions also accept optional
`delivery_mode` (`background` or `foreground`).

| `action` | Additional required fields | Other optional fields |
| --- | --- | --- |
| `list_windows` | None | None |
| `capture`, `state` | None; `state` refreshes the current captured target | `mode` (`vision` by default, or `ax`) |
| `click`, `right_click`, `middle_click` | `element_token` or the `x`/`y` pair | `button` (left by default for `click`; fixed by the other actions), `modifiers` (up to 8 strings) |
| `double_click` | `element_token` or the `x`/`y` pair | `modifiers` (up to 8 strings) |
| `drag` | `from_x`, `from_y`, `to_x`, `to_y` | `duration_ms` (0–10000), `steps` (1–200), `button` (left by default), `modifiers` (up to 8 strings) |
| `scroll` | `direction` (`up`, `down`, `left`, `right`) | `by` (`line` by default, or `page`), `amount` (integer 1–50, default 3), `element_token`, the `x`/`y` pair |
| `type` | `text` (up to 16384 UTF-8 bytes) | `element_token` or the `x`/`y` pair |
| `key` | `key` (up to 256 UTF-8 bytes) | `modifiers` (up to 8 strings), `element_token` or the `x`/`y` pair |
| `set_value` | `element_token`, `value` (up to 4096 UTF-8 bytes) | None |

Coordinates must be finite numbers in the range −100000 to 100000. After a fresh capture of the example target, this scroll is valid:

```json
{"action":"scroll","pid":7,"window_id":11,"direction":"down","amount":2}
```

`{"action":"capture","pid":7,"window_id":11,"amount":2}` and
`{"action":"list_windows","amount":2}` are invalid: `amount` is scroll-only.
The gateway does not discard those fields or repair the call.

`computer_use_batch` accepts only `actions`, an array of 1–8 steps using the
same variants. It validates every step's arguments before asking for approval
or calling the driver. Steps run in order and cannot reference values returned
by another step. Capture in a separate call and inspect its result before
composing input steps. For a chat that already pinned an older tool schema,
start a new chat or refresh its idle [prompt snapshot](architecture.md#send-run-and-save).

An argument rejection returns `status: "refused"` with `error.code` and
`error.message`. `error.details` gives `action` (or `null` if there is no
recognized action), `allowed_fields`, and `received_fields` (names, not
values). `driver_called: false` means nothing was dispatched, including earlier
steps in a rejected batch. `retryable: false` means do not resend the same
arguments; any corrected request is a new call subject to normal approval.
An invalid step adds its zero-based `action_index`.

## Approval and execution

There is no raw MCP `call_tool` passthrough. The adapter translates the public
fields to the pinned 0.88.2 legacy driver contract. It sends `capture` and
`state` as `get_window_state` with `include_accessibility_tree: true` and
`tree_format: "elements"`; `include_screenshot` is true for `vision` and false
for `ax`. Capture reads `structuredContent.elements` when present, otherwise
top-level `elements`. The selected value must be an array; an explicitly
malformed structured field is not hidden by a top-level fallback. Public
`double_click` becomes one driver `click` with `count: 2`, not two replayable
calls. `count` is not a new public argument. The adapter maps `type` and `key`
to `type_text` and `press_key`, and uses the driver's singular `modifier` for
click variants and `drag`. The public field remains `modifiers`.

Input is background-first. Foreground delivery is an explicit request field and
requires the existing once/deny approval path. Mercury does not expose persistent
`bring_to_front` control yet; it rejects that unsupported field. The approval
preview contains the exact target, coordinates or drag endpoints, button, scroll
direction/amount/granularity, key/modifiers, text/value, delivery mode, and
authority. It contains only Mercury's public authority token, never the driver's
raw token. A denial or `approval_mode: off` produces a structured refusal.
A driver MCP result with `isError: true` and an explicit refusal preserves its
exact `effect`, `verified`, refusal/error, and structured fields. An MCP error
without an explicit refusal/effect is `unknown_effect`, never `applied`; an
`isError: false` result with `effect: unverifiable` is not confirmation. A
failed batch stops at that action. A transport timeout or disconnect after
input is an `unknown_effect`; Mercury retires the session, clears token state,
and never replays the input.

Cancellation before dispatch sends no input. Once input takes ownership of
the stream, the gateway clears the captured target and tokens before awaiting
the acknowledgement. Cancellation, a lost reply, or a malformed acknowledgement
cannot prove that the desktop is unchanged. A returned uncertain outcome is
`unknown_effect`; dropping the future may return no outcome at all. Neither
retiring the stream nor cancelling work rolls back input. Inspect the desktop
and capture fresh state before deciding on a new action; do not resend the
uncertain action automatically.

A pending read also removes the old capture binding from shared state. A failed,
cancelled, or dropped read cannot install a late capture. Only a successful pure
window listing may restore the previous binding on the same connection.

The profile gateway owns the driver lifetime. A desktop window closing invalidates
its target and tokens without closing the profile gateway's CUA transport. Gateway
shutdown closes stdin, waits for the owned child, and kills/reaps that exact child
only after the bounded grace period.

This foundation does not include Hermes's notebook, live-refresh, or desktop
program runtime. It also has no live-desktop acceptance test in this repository;
focused tests cover the parser, pin and capability fences, authority/token
semantics, environment boundary, and existing MCP/process seams.

## Related docs

- [Build, test, and ship](development.md)
- [Architecture](architecture.md#dependency-direction)
- [Documentation policy](documentation-policy.md)

## Notes

The 0.88.2 migration (PR55) still needs hosted native checks, matched performance
evidence, and release validation. Source integration is not native GREEN or a
published installer. The [verification scopes](verification.md#computer-use-verification)
separate adapter fixtures, the synthetic native peer, the actual-payload
metadata-only check, and interactive Windows/DPI acceptance.
