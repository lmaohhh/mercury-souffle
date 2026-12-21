# Computer use foundation

[Mercury documentation](INDEX.md)

## Purpose

Document Mercury's pinned computer-use driver, authority boundaries, and the
behavior covered by focused checks.

## Overview

Mercury's current slice is a gateway-owned, fail-closed adapter for the pinned
`cua-driver` `0.76.3` MCP server. It stays disabled unless the gateway is
started with explicit installation metadata:

```text
MERCURY_CUA_DRIVER_PATH=C:/path/to/cua-driver.exe
MERCURY_CUA_DRIVER_PACKAGE=cua-driver
MERCURY_CUA_DRIVER_VERSION=0.76.3
```

Mercury does not install the driver, search for another executable, or fall back
to another driver version, desktop seat, foreground mode, or target. The stdio
child receives a cleared environment and only explicit non-secret values. The
fixed invocation is the MCP `mcp` verb. The gateway refreshes and validates the
live tool schema before it advertises computer use.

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
shapes: `type_text`/`press_key`, coordinate-based `drag`, `direction`-based
`scroll`, and `pid`+`window_id` for `get_window_state`; unsupported `wait` and
`focus_app` actions are not advertised.

Input is background-first. Foreground delivery and `bring_to_front` are explicit
request fields and require the existing once/deny approval path. The approval
preview contains the exact target, action, text/value or keys, delivery mode, and
authority. A denial or `approval_mode: off` produces a structured refusal. A driver
MCP result with `isError: true` or a structured refusal remains a refusal with
its `effect`, `verified`, error/refusal, and structured fields preserved; a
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
