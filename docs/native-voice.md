# Use local voice

[Mercury documentation](INDEX.md)

## Purpose

Dictate, have a voice conversation, or turn on a wake phrase without sending the captured audio to a recognition service.

## Overview

Windows and Linux use the Rust TinyASR recognizer for microphone dictation, voice conversations and wake listening. macOS microphone recognition continues to use Apple Speech and its installed on-device dictation language. Gateway voice notes use TinyASR on **Windows, Linux and macOS**; their language-pack controls are available in **Settings → Voice** on every platform. No recognizer is hosted by the Python plugin process.

While a TinyASR microphone recording is listening on Windows or Linux, the composer shows an input-level meter. Dictation also shows provisional words from the same local recognizer. A preview runs only when the selected TinyASR pack and shared Silero VAD are already installed. It never downloads or repairs assets, is cancelled when capture ends, and is never placed in the draft. Without those assets, Mercury does not open the microphone for TinyASR recognition. This pack requirement does not change macOS Apple Speech microphone recognition.

## Choose and install a language

1. Open **Settings → Voice**, choose a language in the TinyASR list, then press **Download & Apply**. The recommended group includes English, Chinese and Vietnamese, followed by a divider and the other supported languages. Chinese has separate Simplified and Traditional script choices.
2. Download and extraction happen only after that button press. Mercury verifies the pinned gzip asset, extracts it to a plain `.tzf` model file, validates the model and every language routed to that pack together with the shared Silero VAD, and discards the compressed temporary file. Recognition never downloads or silently repairs an asset.
3. A pending picker choice is not applied until installation and validation succeed. Previously installed language packs remain available. TinyASR microphone dictation and wake detection on Windows/Linux, and gateway voice notes on every platform, use the profile's applied TinyASR language. A missing or damaged pack or VAD makes TinyASR recognition unavailable; inference does not fetch replacements or switch to another backend.

The applied choice is stored as `tinyasr_language` in the profile's `voice-settings.json`. A supported, nonempty value takes precedence. Older profiles fall back through a supported legacy `locale`, the saved app language and then the system language. On macOS, `locale` still controls Apple Speech microphone recognition; applying a TinyASR gateway language does not change that microphone locale. Use the settings controls rather than editing this file during recognition.

TinyASR's pinned model repository revision is `688bb321efd4609a4ff1378647faba0a6ce4e48e`. One `.tzf` pack may serve multiple language/script codes; for example, English, Russian and Ukrainian share one pack, while Simplified and Traditional Chinese share `zh.tzf` but use distinct language codes. Only the chosen pack and shared VAD are needed for first setup.

## Gateway voice notes

The gateway resolves the language from its own profile settings and requires that language's extracted pack plus the shared Silero VAD **already installed on the gateway machine**. This applies on macOS too, independently of Apple Speech microphone availability. The gateway never downloads or repairs models during voice-note recognition. A language selection by itself is not an installation.

For a local gateway, apply the pack in **Settings → Voice** for the same profile before sending a voice note. A remote or headless gateway needs the assets and applied setting in that gateway's profile; installing a pack on a different desktop does not prepare it. This guide does not promise an unattended install command or a remote installation API. See the [gateway speech contract](../crates/gateway/README.md#local-speech-recognition) for its authorized-media requirements.

## Dictation and wake phrases

Use the microphone button for a manual take. Provisional words are temporary; the final transcript is what may be inserted in the draft. Text is not sent until you send the message.

On Windows and Linux, the default wake phrase follows the applied TinyASR language unless you enter and save a custom phrase. English defaults to **Hey Souffle** and Vietnamese to **Hey Sâu Phé**. Other authored localizations, including the Chinese candidate **嘿，舒芙蕾**, are candidate phrases awaiting language review; they have not been native-speaker validated. Check the displayed phrase or save your own. Custom phrases are saved separately for each applied language; switching languages restores that language's saved phrase. Clear the field and save to use its localized default. Older global custom phrases are retained as a visibly unassigned fallback, not guessed into a language entry; use **Use legacy phrase for this language** and Save to adopt one explicitly. Applying a language never relabels or deletes another language's custom phrase. Without the required language pack and shared VAD, wake listening stops with an explanation rather than switching models or downloading in the background. Wake requests respect any text already in the draft.

macOS microphone recognition and its platform-specific wake behavior continue to use system dictation languages. Install the appropriate on-device dictation language in macOS settings when needed. Separately select and apply the TinyASR pack for macOS gateway voice notes as described above.

If a microphone disconnects, cannot open or loses permission, Mercury turns off wake listening and shows the reason in **Settings → Voice**. Reconnect the device or grant permission, then choose **Retry wake listening** or enter `/wake on`. Changing chats and restarting the app leave listening off. A quiet recording or a transient recognizer error can rearm automatically when the selected pack is available.

## Privacy and speech output

TinyASR recognition runs on the computer handling it: the desktop for Windows/Linux microphone capture, and the gateway host for gateway voice notes. Explicit setup downloads model files; TinyASR itself does not upload captured audio to a recognition service. A voice note still arrives through its messaging service or authorized media transport. Submitted transcribed text follows the same message and provider path as typed text.

Turn off **Read replies aloud** to stop automatic playback and clear a reply waiting for dictation to finish. The read button on an individual message remains available. **Stop speaking** cancels current and queued audio. Starting another spoken turn interrupts the previous reply. Switching chats or signing out ends playback. Turning off automatic reading during a spoken reply ends the conversation so the microphone stays off. A speaker failure ends the conversation without reopening the microphone. Changing speakers during playback also ends the conversation; a manual recording keeps running.

Starting a voice conversation needs an installed system speech voice. Without one, Mercury explains the missing output instead of starting a silent conversation. Ordinary dictation still works, and a wake request is appended to the draft while preserving selected text.

## Choose audio devices

Open **Voice & Audio** and choose **Refresh devices**. Choose **System default** to follow the operating system, or select a microphone by name. Dictation, conversations and wake listening use the same input. The active input and sample rate appear while listening. Selections are saved on this computer outside profile settings.

If a microphone stops during a manual recording on Windows or Linux, Mercury transcribes what it had already heard, adds those words to the draft and shows why the recording ended. Nothing is sent until you send it. A recording with no speech shows only the failure. If the words it heard cannot be transcribed, both reasons are shown and it remains a microphone failure, so wake listening stays off until re-enabled. If the microphone is missing or several inputs share its name, recording stops. Reconnect or rename the device, refresh the list, and select a unique input. Changing the microphone turns off wake listening. If dictation is already finishing, Mercury keeps the transcript and uses the new input for the next recording.

On Linux you can also select a speaker. Mercury routes local eSpeak audio to the selected output. On macOS and Windows the system speech service manages the speaker; use the operating system sound settings to switch it.

## Test it

- TinyASR adapter helpers: `cargo test --locked -p mercury-native-speech --lib`.
- Language catalog and installer tests: `cargo test --locked -p mercury-engine --lib transcribe::`.
- Desktop voice: `cargo test --locked -p mercury-desktop --lib voice::`.
- Warm-model probe: `cargo run --locked --release -p mercury-native-speech --example wake_probe -- MODEL.tzf VAD.onnx LANGUAGE "Hey Jerry" CLIP.pcm ...`. Use 16 kHz signed 16-bit little-endian mono PCM. The probe reports each transcript, wake match and inference time. `Hey Jerry` belongs to the checked-in synthetic fixture; it is not the product's default wake phrase.

The **TinyASR focused checks** workflow runs these speech tests on Linux and Windows without packaging the app. macOS CI/releases are owner-deferred; the retained macOS voice implementation is not a claim of current hosted verification. It explicitly provisions the pinned English pack and VAD, checks the ignored fixture-test inventory, and runs the native, engine and gateway inference selectors with `--exact --ignored`. To run those opt-in tests manually, provision the fixture with `bash scripts/fetch-native-voice-test-model.sh DIRECTORY`, set `MERCURY_TEST_TINYASR_DIR` to that absolute directory, and use the selectors in [the workflow](../.github/workflows/tinyasr-checks.yml). Normal tests do not silently substitute for inference coverage.

These commands describe checks to run on the final implementation; this guide is not evidence that a platform build, inference run, microphone test or accuracy/performance comparison has passed.

## Related docs

- [Run your first chat](first-chat.md)
- [Desktop verification](verification.md)
- [Speech source and license notices](../SPEECH-NOTICE)

## Notes

Windows and Linux match the wake phrase at the start of an utterance, ignoring punctuation and case, and wait for a pause before processing the request. TinyASR loads the applied pack and shared VAD into memory for recognition. macOS checks its live system-recognizer transcript using its existing microphone behavior.

Wake listening pauses during inference, dictation and speech playback. Quiet or very long utterances and names the recognizer spells differently can still be missed. Turn off wake listening with `/wake off` or, on Windows and Linux, under **Settings → Voice**.
