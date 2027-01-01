# Evaluate TinyASR for local voice

[Mercury documentation](INDEX.md) · [Current local voice behavior](native-voice.md)

## Purpose

Investigate Telegram's TinyASR as a candidate for Mercury's local speech recognition. This is a research proposal, not a backend switch. Whisper remains the implementation until a separately approved change is built and verified.

## Overview

The 0.5.6 production release is intentionally paused for this investigation. Production run `53154274252` was cancelled before publication; no `v0.5.6` tag or release was present at the cancellation readback. Do not restart that run or schedule a replacement merely because its CI was cancelled.

The investigation compares TinyASR with **Mercury's actual Candle CPU implementation of multilingual Whisper base Q8_0**. A benchmark against whisper.cpp, faster-whisper, a different quantization, or a GPU is useful context—not a measured result for Mercury.

The TinyASR model card describes quantized language packs, streaming recognition and a full-context second pass. It currently identifies the models as Apache-2.0; the runtime and individual asset notices still need to be checked at the pinned revisions before adoption.[1] The model card links the Rust runtime and its integration guide.[2]

## Pinned baseline

- Mercury: commit `e6bcdfc69c6f44c35fab31995a183effecf6564c`, tree `52c17e44c563b03bbcd84915abce40176fbed853`.
- TinyASR runtime: commit `82df8aaa266baacd80f54f80459028dd24e55b31`.
- TinyASR model repository: revision `688bb321efd4609a4ff1378647faba0a6ce4e48e`.

The current implementation lives in [native-speech](../crates/native-speech/src/lib.rs), its [incremental decoder](../crates/native-speech/src/decoder.rs), and the engine's [speech service and verified model downloader](../crates/engine/src/transcribe.rs). Windows/Linux desktop and gateway voice notes share the native recognizer; macOS desktop uses system speech. Inference takes PCM in memory. The installed-only preview path must not download, create or repair model files.

## Questions to settle before adoption

| Question | Evidence required |
| --- | --- |
| Can Mercury use TinyASR directly as Rust on Windows and Linux? | Exact public API, target/build dependencies, CPU dispatch, ownership and thread/session rules—not just a README claim. |
| Does it preserve current behavior? | Cancellation and preview ownership, locale/automatic language selection, Chinese scripts, wake phrases, silence, long clips and gateway voice-note handling. |
| What must be downloaded and retained? | Exact runtime-compatible ASR/VAD/LID/formatting assets, immutable revisions, sizes, checksums, licenses and verified atomic publication. |
| Is it better for Mercury's input? | Same audio, CPU/thread budget and scoring; separate cold setup, warm inference, memory and transcript quality. |
| What would change for users? | Explicitly compare replacement, optional selection and retaining Whisper; do not silently choose a new default. |

## Verification status

- **PASS:** the production cancellation was read back from GitHub; the release remains held.
- **Source inspection in progress:** Mercury contracts, upstream runtime/asset compatibility and reproducible comparison methods.
- **NOT RUN:** TinyASR build, model or dataset download, inference, microphone capture, comparative latency/memory/accuracy tests, and backend migration.

No speedup or accuracy improvement is established by this document yet. Published benchmark scores must keep their corpus, language pack, decoder, normalization and hardware attached; a smaller model does not by itself prove lower working memory or better recognition.

## Related docs

- [Use local voice](native-voice.md)
- [Development and verification](development.md)
- [0.5.6 packaging hold](rebuild-notes/0.5.6.md)

## Notes

This investigation does not alter microphone permissions, profile data, existing Whisper assets, transcription privacy, macOS system speech or read-aloud behavior. Any implementation and benchmark execution need their actual scope agreed separately; the release hold stays in force until the owner resumes it.

## Sources

[1] https://huggingface.co/TelegramMessenger/TinyASR — Telegram TinyASR model card
[2] https://github.com/dkaraush/tinyasr — TinyASR upstream runtime
