# Run your first chat

[Mercury documentation](INDEX.md) · [简体中文](first-chat.zh-CN.md) · [繁體中文](first-chat.zh-TW.md)

## Try the optional guide

Choose **Start guide** on the Welcome screen to walk through asking a question or attaching a file. Send a real prompt at any point. Guide replies stay in their own panel and never become chat messages. **Skip guide** hides the panel and saves your place. Open Welcome from the command palette and choose **Resume guide** to continue, or **Replay guide** after finishing.

Keyboard users can open Welcome from the command palette. Press **G** to start or resume. Reopen Welcome during the guide to choose **A** or **B** for a displayed reply, or **S** to skip. These keys work only inside Welcome.

The Desktop `onboarding-guide` feature includes the stock plugin. It starts off for each profile. The plugin stores the current step in `plugin-data/onboarding/progress.json`. Builds without this feature retain normal setup and chat creation.

## Choose your language

Choose **简体中文**, **繁體中文** or **English** on the welcome screen or under **Settings → Appearance → Interface language**. Changes take effect immediately. The choice stays in the current library’s `appearance-preferences.json`. **System default** follows `MERCURY_LANGUAGE` at startup, then the operating system. Use `zh-Hans` for Simplified Chinese, `zh-Hant` for Traditional Chinese or `en` for English. A saved explicit choice takes priority. Without a script, Chinese locales in Taiwan, Hong Kong and Macao select Traditional Chinese. Other Chinese locales select Simplified Chinese. Other languages fall back to English.

On the welcome screen, use Left and Right to change the language, then press Enter to continue. Use Left and Right to switch between light, dark and system appearance. Press Backspace to return or Enter to finish. Esc closes an open custom color picker first, then the guide. On the returning user’s guide, keys 1 through 5 open the numbered destinations.

Use your usual input method. If Chinese characters appear as boxes, install a Chinese font such as Noto Sans CJK SC or TC and restart Mercury. To find commands, search the command palette in Chinese or English. Type `/压缩` or `/壓縮` in the composer to find `/compress`, then select the command. Command names, API fields, file paths and your saved conversations stay unchanged. Model replies depend on the model. You can request a specific script in your message.

The interface language does not select a model region or change where your messages go. Check your provider’s endpoint and region before sending. Some service errors, extension content and operating system dialogs may appear in their original language.

## Choose a layout and arrange your shortcuts

Go to **Settings → Appearance**. **Reading** is the default when no layout or artwork has been saved; it puts replies in a narrower column, with the model and reasoning controls below the editor. **Current** keeps the artwork and rails. **Classic** uses the flat sidebar. Saved layout and artwork choices, including older Current and Classic choices, remain selected. The arrow beside Send expands the composer tools. Switching layouts does not start a chat or replace your saved artwork or backdrop.

In **Reading**, the greeting changes on a new chat, not while you type. In **Appearance → Reading greeting**, choose **Rotating** for local, time-aware greetings, **Fixed** for “Hello” with your optional name, or **Custom** for your own list. Separate custom lines with `|`, for example `What’s next? | Hello, {name}`. Lines with `{name}` need a greeting name. An empty list falls back to “Hello”. Turn the greeting off to hide it. Greetings stay on this device and never enter the conversation.

Use **Customize interface** in Appearance to keep a shortcut visible, put it in **More**, or hide it. Hiding a shortcut does not disable the feature. If you hide the wrong one, search for **Customize interface** in the command palette and restore the defaults. You can also use the neutral palette and serif replies without switching layouts.

Reading's default neutral palette uses warm paper and charcoal surfaces with clay/salmon accents. **Make it yours → Color** controls the button and switch accent, independently of **Skin**, the neutral-palette option and serif replies. With no saved Color, Reading uses clay (`#d97757`); saved Color presets and custom hex values are never replaced. Current and Classic retain their Blue fallback. Light, Dark and System still choose the brightness. Choosing a Skin explicitly still turns off the neutral palette, without changing Color or the serif option.

The palette is **Claude-web-inspired, not a pixel-exact copy**. Public third-party token references report light background `#faf9f5`, dark background `#262624` and clay `#d97757`; Mercury maps those references to its own eight roles and opaque borders.[1][2] Its card, selection and border mapping is an approximation; the references are version-sensitive, not a live authenticated Claude capture. No Claude account or private conversation is required.

The composer **+** menu shares the composer's centered column in Reading and Current, and its padding in Classic. HUD keeps the same actions below its composer. Reading's idea cards and Notifications & updates tray follow the resolved palette, including an explicitly chosen Skin. Tray titles follow the serif override, while controls and captions use the interface font. The visible Reading Inbox shortcut anchors its popup, accounting for sidebar scrolling and clipping. Reading closes the popup when its main window resizes or changes scale, or the sidebar/layout changes; reopen Inbox to measure its new position. Current keeps its existing lower-rail placement and resize behavior.

## Browse projects before starting a chat

Choose **Projects** or find it in the command palette. Opening a local project's page does not switch your workspace, resume its last conversation, or send anything. Pick a recent chat to continue it or use the project's message box to start a new one. The current chat's draft stays with that chat. Wait for an active reply or attachment to finish before switching.

The project message box has its own draft while you browse. **New chat** opens a blank session; **Send** starts one with your text. Drafts in this box are kept in memory, not saved across restarts or machine changes. The project page lists up to 24 recent conversations. Click a folder for a read-only preview of up to 64 entries. **View instructions** previews the first supported file in the primary folder, not all inherited instructions. It reads regular UTF-8 files up to 64 KiB and never creates or edits them.

A remote gateway controls the project scopes you can choose. Mercury does not use local project folders as a substitute for an unavailable remote scope.

## Choose a chat backdrop

In **Settings → Appearance**, turn on **Chat Backdrop** and select **Choose image…** to copy a JPG or PNG into this profile. You can move the original afterwards. Drag **Backdrop blend** to preview the strength and release to save it. Turning the backdrop off hides the picture without deleting it. **Remove** deletes the profile copy and brings back the bundled statue.

## Connect a provider and send a message

To request the optional trial on an eligible installation, choose **Settings → Providers → Accounts → Create Nous guest account**. Launching Soufflé does not sign you up. You can use your own provider instead. **Settings → Memory & Context** defaults to Markdown notes; choose **Off** for no persistent memory. Off does not delete existing notes or chat history. See [profile memory](configuration-reference.md#profile-memory) for the independent agent/user notes and optional providers.

1. Download the package for your platform from [Mercury downloads](../README.md#downloads), or follow [Build from source](../README.md#build-from-source). Open Mercury. On the welcome screen choose **Make it yours** to continue.
2. Use the settings gear to open **Providers**. Choose **Accounts** to connect a supported account, **API keys** to save a key for a provider, or **Custom Endpoints** to supply an endpoint URL, model, and its key. Save changes before sending a chat.

   For a custom endpoint:

   - Start from **Empty form** or a local server preset (Ollama, LM Studio, llama.cpp or vLLM). Enter the base URL, model ID and key; loopback servers may accept an empty key.
   - Under **API format**, choose **Chat Completions**, **Responses** or **Messages** as documented by the endpoint, or leave **Automatic (unchanged)** to retain the existing defaults. Check the path preview. Managed account/vendor/proxy formats remain read-only; use their specialized controls.
   - Choose **Test connection** to discover models, not to test a reply. **Choose model** fills the model ID; type it manually if discovery fails. These actions change only the draft. Choose **Save** and wait for any gateway apply to succeed before chatting.

   **Cancel** or leaving the form discards unsaved edits and late Save acknowledgements, but cannot undo a gateway write that already landed. Choosing an existing saved row intentionally puts that endpoint in use; **Remove** disconnects it. See [endpoint API format](configuration-reference.md#endpoint-api-format) for Save, cancellation and routing details.
3. Choose **New session** in the sidebar, select the connected model from the model picker, and send a simple prompt such as **Say hello in one sentence**. A successful send shows your message followed by a streamed reply.
4. Open the chat again from the sidebar. A stock gateway can return the unfinished reply alongside its saved transcript. While a turn is running, the chat shows its saved tool rounds and continues the live reply after the latest correction.

Long chats open at the latest exchange. Select **Show earlier messages** at the top to read back through the chat. **Show newer messages** moves forward a page and **Jump to latest** returns to the live reply. The window keeps a small section on screen while the full conversation stays saved.

You can choose a different model or reasoning effort during a reply for your next message.

Opening the model picker puts the keyboard in its search field, so you can type to filter the list straight away.

The model picker keeps the list it last showed. Opening it draws that list immediately and, once the list is five minutes old, asks the selected provider once for a newer one without moving the current model, the search text or the keyboard focus. A gateway that reports a changed catalog (`model_catalog.changed`) makes an open picker re-read its list in place and marks a closed picker's list stale so the next open refreshes it; automatic refreshes leave the remote provider and route alone. An explicit refresh only sends a changed route, and saving a provider record the gateway already has announces nothing. A failed refresh keeps the cached rows, waits five minutes before the next open tries again, and the **Refresh** control asks again immediately. Mercury only asks the desktop's own provider connection, so opening the picker never dials a gateway or wakes another machine.

![Mercury welcome screen on Windows](../assets/docs/first-launch.png)

![An example prompt and reply above the desktop composer](../assets/docs/first-chat.png)

If there is no usable model, check the connected provider under **Settings → Providers** and select one of its models in the chat picker. An empty discovery list is not an inference test: return to the endpoint form, check the URL and format, and enter the model ID your server serves.

**Recover before retrying an interrupted reply.** Reconnect to the same machine and profile, then reopen the existing chat. Read its saved reply, tool results and pending approvals before sending again. A disconnected screen does not prove an action failed; check any uncertain external effect at its destination before repeating it. If the UI cannot attach to the profile or the outcome remains unclear, follow [local runtime and recovery](local-runtime.md#recover-a-chat-without-resending).

For an isolated test of a code change, the [contributor guide](../CONTRIBUTING.md#run-your-first-test) has a local test that uses a temporary catalog.

If Mercury confirms the selected local model accepts only text, an image stays in your draft and the app asks you to choose an image-capable model or remove the image. Local profiles with configured fallback providers can still attempt the turn.

Open **Context usage** in the status bar to see the estimated size of the conversation. **Your messages** includes expanded file references and attached text or images. Once earlier turns are summarized, their files count toward the summary only through the summary text.

In the Chats sidebar, expand **Cron jobs** and choose a routine to see its five most recent runs. Each routine shows its own history.

From the floating HUD, opening **Keyboard Shortcuts** or another settings page brings the main window forward. The chat model picker opens inside the HUD.

A link to `mercury://launch` opens Mercury or brings its main window forward. It preserves the current chat and draft and ignores any path or query on the link.

## Steer a running reply or queue a follow-up

Send `/steer <message>` (or `/s <message>`) with Enter to correct the selected chat's current reply without interrupting it. This uses the native gateway's `session.steer` control for that execution, locally or remotely. It does not start a new turn or add a queued prompt. The gateway checks the active controller and running generation; an unsupported connection or a turn that has already ended refuses the correction, with no queue fallback.

Steering takes nonblank text only. Remove attachments first; selected, loading or unfinished attachments stay in your draft rather than being dropped. A rejected or unconfirmed correction keeps the command. Acceptance clears only the unchanged composer that sent it. If you edit the draft, switch chats, profiles or connections, or the reply changes before confirmation, the current draft is not consumed. Acknowledgement means the gateway accepted the correction, not that the model necessarily used it before finishing. After a timeout, check the conversation before retrying; an identical retry in the same running generation reuses its correction identity.

Use `/queue <prompt>` (or `/q <prompt>`) or an ordinary send during a reply for a later turn. The Queue action also remains a follow-up. **Send now** (Alt+Enter or Option+Return) is different again: it interrupts the running reply and admits your text and attachments as a replacement turn. It is not steering. When the chat is idle, ordinary send and queue send normally; `/steer` instead keeps the draft and asks for a running reply.

## Open a Hermes Cloud chat

Open **Settings → Gateways → Hermes Cloud**. Choose **Account**, sign in, select a cloud agent, and choose **Connect**. If Mercury prompts for certificate trust, check the gateway and certificate before accepting.

The **Agents** section of the chat sidebar lists profiles on the connected cloud gateway. Select a profile to see its chats. Every profile on that gateway uses the same dashboard sign-in, and a chat opens with the history saved under its selected profile.

## Sign in to a remote gateway with the browser

In **Settings → Gateways → Remote**, enter the full gateway address, including its mount path such as `/mercury`. Choose **Sign in with browser** to open its sign-in page. If the browser offers a `mercury://gateway-sign-in?…` link, copy it into **Paste Mercury browser sign-in link**. Compare the code with the one in the browser before choosing **Codes match — approve browser sign-in**.

Approval uses the Google sign-in Mercury saved for the exact gateway address in the link. If the panel reports a missing sign-in, enter that full address in **Remote URL**, sign in there, then paste the link again. The **Remote URL** field controls which gateway the desktop connects to.

## Use OpenCode Go

**Settings → Providers → Accounts → OpenCode Go** (or **API keys → OpenCode Go**) opens the OpenCode Go key form; saving a key for `https://opencode.ai/inference/go`, then **Discover models** lists the models that key can use. Mercury also accepts the older `https://opencode.ai/zen/go/v1` URL, but the documented `/inference/go` base is the preferred and verified route.

OpenCode Go requires a stable `x-opencode-session` on every inference request; Mercury derives one from the conversation and sends it with Bearer auth and a `Mercury/<version>` user agent. The catalog also lists decision and embedding models; Mercury's chat picker shows only `chat` models. Each model names a native protocol (`chat-completions`, `responses`, or `messages`) and Mercury routes to that protocol, falling back to Chat Completions when the catalog names an unsupported one such as `interactions`. Picker rows show the native protocol. The Model page also shows the rolling, weekly, and monthly Go usage meters from `/v1/usage`.

When a model whose native API is Responses or Messages has to use the Chat Completions fallback, OpenCode translates the request and response. Tool calls keep the same Mercury contract, but protocol-specific features from the native wire may not be available on the fallback route. Mercury saves the selected native route — protocol, catalog base URL, reasoning field, and supported efforts — with the saved endpoint and the remote gateway's provider record. Sessions created without desktop options, conversation compaction, one-shot requests, and plugin structured inference all use that route, so they do not silently switch to Chat Completions. Remote gateway sessions keep the same route after a restart.

OpenCode Go entitlement failures are reported as-is: a rejected key, a workspace without Go, or a model outside the plan stops the turn instead of retrying another provider.

## Use Command Code

**Settings → Providers → Accounts → Command Code** (or **API keys → Command Code**) opens the Command Code key form. Model discovery reads `https://api.commandcode.ai/provider/v1/models`, which is public, so **Discover models** works before a key is entered; saving a key is still required to chat. Each model advertises `supported_endpoints` (`/chat/completions`, `/responses`, `/messages`) and Mercury picks the matching native route — Responses for `gpt-*`, Messages for `claude-*`, Chat Completions otherwise — and saves it with the endpoint. Command Code authenticates with `Authorization: Bearer` on every route, including the Anthropic Messages wire, so it never sends `x-api-key`.

**Zero Data Retention** is a labeled switch on the Command Code provider page, **on by default** for a new endpoint. When on, Mercury sends `x-cmd-zdr: 1` on every inference, compaction, plugin-structured, and delegated request, so only upstreams that store nothing and never train on your prompts serve them. Some models cost more under ZDR, and a model with no ZDR-capable upstream **refuses** the request with `422 cmd_zdr_no_providers`; Mercury shows that message naming the model, with a link to the ZDR docs, instead of silently downgrading. Turn the switch off for that model, or pick another. ZDR also only allows client-executed `function` tools, which is what Mercury sends.

Command Code publishes no usage or balance API, so the Go-style meters are not shown; billing and usage live in Command Code Studio (`https://commandcode.ai/studio`). A `403 upgrade_required` is surfaced with that link.

## Find your chats

Choose **Search chats** in the sidebar and type part of a chat title. Local search also matches session IDs and starts a validated catalog search immediately; while one search runs, newer edits replace the single pending query. To search saved message text, use the native gateway’s [`session.search`](../crates/gateway/README.md#search-saved-session-history). On a hosted gateway, Mercury waits for a brief pause in typing and combines matching pages without repeating a chat. Select **Search chats** again to close the box and restore the list for your current archive filter.

The sidebar keeps pinned chats in their own **Pinned** section above your agents; select **Pinned** to fold it away. Under **Agents**, the open agent's card lists its chats. Select the card to fold or show them; the fold stays with that agent. While you search, matches show even in a folded section, and the folds return when the search clears. Use **⋯** beside **Agents** to manage agents. A green dot marks the chat you have open, and each row shows how long ago it changed, with **Now** for the last minute.

When a remote machine is connected, choose **All connected machines** in the sidebar. This shows active chats on this device and up to 1,000 recent chats per connected gateway. Search by title, machine or profile. Each row shows its machine and profile, even if both machines call their profile `default`. Select a row to switch to its machine and open the chat.

**Refresh** updates the combined list. If a machine is unavailable, use **Retry** beside it while the other chats remain usable. **Stop** appears beside the running chat on its own machine. Choose **Back to this machine** to leave the combined view.

## Branch into a different project

In an idle local chat, send `/branch Other project` with the destination project's name or ID. Use `/branch` without a name to inherit the current workspace. The original chat keeps its transcript and folder.

In the child, `/rewind 2` previews keeping the first two turns. Check the number of turns that will be removed before sending `/rewind confirm`. A changed chat needs a fresh preview. After reopening Desktop, select the saved terminal tab to reconnect in the branch workspace. If that terminal has expired, choose **New terminal** to replace its bookmark and start a new shell.

## Check which build a machine runs

**Settings → About** lists this app's own build first, then every saved machine once, each with the version that machine reported for itself. A gateway is asked only while Mercury already holds a connection to it (for an SSH machine, only while its own tunnel is the one connected), so a machine that is asleep, offline or not connected reads **Version unknown** instead of being woken up to answer; connect to it, or choose **Check again**, to replace that with its version. A version that was never checked is never shown as up to date. Mercury updates only itself from this page — a gateway is updated on the machine it runs on.

## Follow a remote routine result

With a remote profile connected, open **Routines** to view that profile's Inbox. Select a result to mark it read. **Show run** looks up its run ID. **Open result chat** and **Routine chat** follow the result and source conversations on that gateway. **Load older results** expands the list. Use **Refresh** to pick up reads on another device or retry after reconnecting.

An unavailable or unsupported remote Inbox displays an error. Named profiles on a shared stock gateway cannot open Inbox because its requests lack a profile selector. Switch back to the local profile for local routines.

## Follow what a tool did

A reply's tool calls fold into one line above it, such as **Read system clock and 2 more steps**. Select the line to see each call and its result. A run with a failed or refused call starts open and says how many failed or did not run; select the line to fold it like any other.

![A turn whose three tool calls fold into one summary line, opened to show each call and its result](../assets/docs/tool-run.png)

## When Mercury stops repetitive work

A repetition warning is advice, not a failed conversation. If the same failed tool action or unchanged eligible read keeps recurring, Mercury refuses that repeated action before running it again. The model can still choose a different approach. A refused call stays visible with its original identity and a did-not-run result; ordinary approval and cancellation rules still apply.

If the model's answer itself degenerates into repetitive text or readable reasoning, Mercury stops that answer, retains useful partial output and reports a repetition-specific error. It does not silently retry, switch models or auto-continue the rejected fragment. Earlier conversation turns, attachments and completed tool work remain saved. Future prompts and the visible transcript use the accepted part of that answer; the raw stored entry is retained rather than deleted. Review the partial result before deciding what to ask next.

## Respond to a tool approval

Choose **Manual**, **Smart**, or **Off** in **Settings → Safety → Approval mode** to set the local profile’s tool approval policy.

When a turn reaches a tool requiring approval, Mercury shows **Approval required** in the transcript. Read the tool name and arguments, then choose **Allow once** or **Deny**. If the connection drops while the card is open, reopen the same chat to recover its pending request. Use [the recovery guide](local-runtime.md#recover-a-chat-without-resending) if the active outcome is uncertain after a restart.

![The pending approval card showing tool details with Deny and Allow once buttons](../assets/docs/tool-approval.png)

## Use the keyboard

| Task | Windows and Linux | macOS |
| --- | --- | --- |
| Send from the focused composer | Enter | Return |
| Insert a newline | Shift+Enter | Shift+Return |
| Queue a message while a turn runs | Ctrl+Enter | Command+Return |
| Send now, replacing the running reply (attachments included) | Alt+Enter | Option+Return |
| Open a new session | Ctrl+N | Command+N |
| Open the model picker | Ctrl+Shift+M | Command+Shift+M |
| Open the command palette | Ctrl+K or Ctrl+P | Command+K or Command+P |

To attach a file from a chat, open the command palette, type **Attach file**, and press Enter. Choose a file in the system dialog or press Esc to cancel. Your draft stays in the composer.

In the palette, type **Routines** or **Star map** and press Enter to open that page. **Library** and **Artifacts** find the same page in either layout. You can also search for **Cron jobs** to open Routines.

When the terminal pane is open beside chat, click the pane you want to type in. A focused terminal also accepts text committed by an input method.

To send a separate prompt while keeping an unfinished draft, open **Quick Entry**, choose **Current chat**, and send. The draft text and its attachments stay in the main composer.

Open **Settings → Keyboard Shortcuts** to view or customize the available bindings. A keyboard layout or an existing custom binding can change what the app displays.

![The Keyboard Shortcuts settings page with bindings grouped by task](../assets/docs/keyboard-shortcuts.png)

## Work with project files

In the composer, use the reference picker to include a file’s contents or a folder’s directory listing in your message. You can also browse into a directory to select a file. The picker quotes paths containing spaces so the complete name reaches the gateway.

If a file has both staged and unstaged edits, open **Review**, select the file, and use **Staged** or **Unstaged** to inspect each change.

## Check a messaging connection

Open **Connections → Messaging**. **Catalog package only** marks Feishu/Lark, Weixin and QQ Bot. **Unsupported Labs integration** marks DingTalk, WeCom and Yuanbao. These entries show migration guidance and have no credential form or Enable action. If you used one in a previous profile, [review the connection before switching](local-runtime.md#review-imported-messaging-settings).

## Find webhook subscriptions

Open **Connections → Webhooks** to see the profile’s subscriptions or create a new one. Choose the route's pinned signature scheme (**Generic V2** by default, or **GitHub**, **GitLab**, or **Linear**) and use **Rotate secret** whenever you replace a sender's signing key. Choose **Messaging** on the same page to return to the messaging connections.

## Voice

On Windows and Linux, Mercury provides [local TinyASR dictation and a personalized wake phrase](native-voice.md). Gateway voice notes use TinyASR on Windows, Linux and macOS: select a language under **Settings → Voice**, then press **Download & Apply** before use. The selected pack and shared VAD must already be installed on the gateway machine; recognition never downloads or repairs them. macOS microphone recognition remains Apple Speech and uses its separate system dictation locale.

## Move and resize the window on Linux and Windows

On Linux and Windows the window has no desktop title bar. Use the Minimize, Maximize and Close buttons at its top right. Drag an empty part of the header or of a side rail to move the window, and double-click there to maximize or restore it. Drag any edge or corner to resize it. On a touchscreen, drag an empty part of a side rail or of the header once with a finger, or touch an edge of the window, to bring back the desktop's title bar and edges, then move and resize the window by those. The row of chat tabs scrolls instead.

## KDE Plasma on Wayland

Right-click the composer to paste, or select text and right-click to copy or cut. Opening the menu keeps the composer’s selection.

On Plasma Wayland the composer uses direct keyboard input when no input method is configured. Set `MERCURY_WAYLAND_IME=1` before launching Mercury to enable native composition, or `MERCURY_WAYLAND_IME=0` to use direct input if Backspace or symbols stop working.

Mercury draws with the GPU and uses its software renderer only when no GPU renderer starts. If the window flickers or fails to draw, set `ICED_BACKEND=tiny-skia` before launch to select the software renderer.

## Sources

[1] https://github.com/patrickjaja/claude-desktop-extra/blob/master/baseline/THEME_TOKEN_MAP.md
[2] https://github.com/SonnyTaylor/rust-service/commit/a5018bd6c47537f68b3f4e3f08103a15a9e69b84
