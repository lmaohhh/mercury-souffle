# Computer use foundation

[Mercury documentation](INDEX.md)

## Purpose

Document Mercury's pinned computer-use driver, authority boundaries, and the
behavior covered by focused checks.

## Overview

Mercury's current slice is a gateway-owned, fail-closed adapter for the pinned
`cua-driver` `0.76.3` MCP server. The Windows package carries the exact x64
payload, its pinned archive digest, a release receipt, and the runtime helpers.
A packaged launch discovers the adjacent owned payload, verifies every recorded
runtime file before enabling the tools, and makes computer use available by
default in eligible attended local chats. A source/developer launch may provide
explicit metadata when no owned package receipt is present:

```text
MERCURY_CUA_DRIVER_PATH=C:/path/to/cua-driver.exe
MERCURY_CUA_DRIVER_PACKAGE=cua-driver
MERCURY_CUA_DRIVER_VERSION=0.76.3
```

Mercury does not search PATH, accept a different version, or silently switch
away from an owned packaged driver. The stdio child receives a cleared
environment and only explicit non-secret values. The fixed invocation is the
MCP `mcp` verb. The gateway refreshes and validates the live tool schema before
it dispatches computer use.

## Authority and actions

The model-facing surface is limited to `computer_use` and the bounded
`computer_use_batch` tool. They are advertised only to an attended canonical
local-native turn with a valid profile, actor, route generation, and execution
generation. Channel, cron, delegated, restricted, and unattended turns do not
receive the surface.

Every desktop operation identifies an exact positive `pid` and `window_id`.
Capture results expose only Mercury `som_...` authority tokens bound to the
profile, session, actor, route and execution generations, MCP connection
generation, target, and capture serial. The driver-issued `s00000000:N` token
is validated and retained only inside the gateway binding; it is never exposed
to the model. A stale, foreign, malformed, or post-input token is refused; a
fresh capture is required. The semantic surface has no raw arbitrary MCP
`call_tool` passthrough. The adapter sends the pinned 0.76.3 action names and
shapes: click variants use `click` with `button`/`modifier`, `double_click` and
`drag` use the pinned singular `modifier` field, `drag` uses from/to
coordinates, `press_key` uses `key`/`modifiers`, and `scroll` uses
`direction`/`amount`/`by`. `type_text`, `set_value`, and `get_window_state`
retain their pinned text/value and target/capture fields; unsupported `wait`
and `focus_app` actions are not advertised. Arguments outside an action's pinned
input shape are rejected instead of silently ignored.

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

Focused tests exercise the in-process adapter and transport boundaries; no live
driver installation or desktop action has been tested.
