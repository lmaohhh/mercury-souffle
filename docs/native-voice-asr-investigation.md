# TinyASR integration notes

[Mercury documentation](INDEX.md) · [Current local voice behavior](native-voice.md)

## Purpose

This page preserves the TinyASR feasibility context. It is not the product specification; the [current local voice guide](native-voice.md) describes the replacement design. The implementation draft is not yet compiled, exercised, or accepted by hosted CI. Do not read an upstream feasibility result as proof of Mercury accuracy or performance.

## Overview

### Pinned sources

- Prior Mercury baseline: commit `e6bcdfc69c6f44c35fab31995a183effecf6564c`.
- TinyASR runtime: commit `82df8aaa266baacd80f54f80459028dd24e55b31`.
- TinyASR model repository: revision `688bb321efd4609a4ff1378647faba0a6ce4e48e`.

At those pins, source inspection found a native Rust API and language packs. That establishes integration feasibility in principle only. Platform compilation, real inference in Mercury, microphone behavior, model validity on supported targets and runtime performance still need executable checks.

## Current product decisions

- TinyASR replaces the prior Rust recognition backend and handles gateway voice notes on Windows, Linux and macOS. macOS Apple Speech microphone recognition remains separate; macOS Voice settings expose TinyASR language-pack selection/install for gateway notes.
- Voice settings select one profile language. Its pack and shared Silero VAD must be installed before recognition; only an explicit **Download & Apply** action may fetch model data.
- Downloads are checksum-verified, extracted to plain files, validated, and not retained as gzip archives. Existing extracted packs are retained when another language is applied.
- Windows/Linux microphone recognition and gateway voice notes on every platform share the applied profile `tinyasr_language`. A supported nonempty value wins; supported legacy `locale`, app language and system language are migration fallbacks. On macOS, `locale` remains independent for Apple Speech microphones. Missing assets do not trigger background downloads or backend fallback.
- The approved exact wake phrases are English **Hey Souffle** and Vietnamese **Hey Sâu Phé**. Other authored localizations, including the Chinese script candidates, remain candidates pending language review. No native-speaker validation or recognition-accuracy result is established for them. Preserve existing custom phrases when applying a language.

## Notes

### What has not been established

- No TinyASR-vs-previous-backend accuracy, latency, memory or speed result on Mercury workloads.
- No platform build, local inference, microphone run or supported-target packaging check from this note.
- No current publication or cancellation state for the held 0.5.6 production workflow. Consult exact live run state before making a release claim; this note does not authorize restarting it.

External benchmarks use different corpora, model settings, decoders and hardware. They are context, not a Mercury comparative result.

## Related docs

- [Use local voice](native-voice.md)
- [Development and verification](development.md)
- [0.5.6 packaging hold](rebuild-notes/0.5.6.md)

## Sources

- https://huggingface.co/TelegramMessenger/TinyASR — model repository and model card
- https://github.com/dkaraush/tinyasr — upstream runtime
