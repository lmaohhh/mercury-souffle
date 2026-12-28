# Desktop behavior in the December 5 upstream batch

The December 5 batch is implemented. The current build uses `mercury://launch` to focus the app and discards any trailing route or query. This keeps Mercury and Hermes Agent launch handling separate. [Launch handoff and tests](src/handoff_ipc.rs)

The transcript combines adjacent text deltas for 40 ms while the chat is visible and for 250 ms when the window is minimized or the transcript is off screen. A live voice conversation, recording or speech output requests immediate delivery. The native window API reports minimization where the platform supports it. A window with unknown visibility uses the foreground interval. [Stream pacing](src/stream_pacing.rs)

Mercury opens a selected profile in its own process and window. The original profile’s composer and gateway stay together. Terminal output goes through a bounded terminal parser, and the native markdown cache appends streamed text to the last row.

Soufflé does not collect shared activity or long-frame metrics. The local token and cost ledger and the developer-only redraw benchmark are independent.

For changes since this batch, see the [desktop parity overview](../../FEATURE_PARITY.md). The [plugin page host](src/plugin_pages.rs) exposes a sandboxed page. Native docked panes, themes, command palette and composer contributions remain unsupported.
