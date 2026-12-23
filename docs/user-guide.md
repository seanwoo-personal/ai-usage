## Testing the Rust integration

This branch is unreleased. The public installer below downloads the existing release. Keep the installed apps intact.

- Open AI Usage → Settings → Accounts. Choose a CLI or a web login separately for Claude and Codex. CLI credentials are read-only. Web sign-in and web account checks use temporary system WebKit views.
- Bars show quota and ticks show the even-use reference. Switch between remaining and used quota, then choose weekly, five-hour or both in menu bar options.
- Enable the Mac menu bar and choose CPU, RAM, SSD, network, GPU or temperature. Select a metric to inspect its history and details. Disabling status sharing removes the saved file and makes AI usage unavailable to readers. Optional connectivity checks contact Apple once a minute.
- Quit Quick Translator before translating. Save your Anthropic API key in Settings. The app prefers `ANTHROPIC_API_KEY`, then the existing Keychain item. It does not read plaintext key files. Existing shortcut and model preferences are read until changed. The first successful translation imports monthly totals without deleting the original.
- Select text and press ⌃⌥T. Accessibility access enables selection capture and F4 without fn. Without access or a selection, the app uses clipboard text. **Text goes to Anthropic and may incur charges.** Avoid sensitive content. Limit each request to 99,000 UTF-8 bytes. Copy the translation or dismiss with Escape or an outside click.
- Haiku 5.5 is the default. Switch to Sonnet 5.5 in Settings. The window and monthly totals show estimates. See [Anthropic pricing](https://platform.claude.com/docs/en/about-claude/pricing).
- Run `make check` with stable Rust, Xcode Command Line Tools and Python 3.9+. Use `LOCAL_PREVIEW=1 make package` for the current architecture and `python3 scripts/ai_usage_e2e.py "target/preview/AI Usage.app/Contents/MacOS/AIUsage"` for isolated testing. Universal builds require both Darwin Rust targets.

### Existing public release

<p align="center">
  <img src="images/icon.png" width="128" alt="AI Usage icon">
</p>

<h1 align="center">AI Usage</h1>

<p align="center">
  See how much Claude and Codex you have left, and when it resets, right in your Mac's menu bar.
</p>

<p align="center">
  <a href="https://github.com/seanwoo-personal/ai-usage/releases/latest"><img src="https://img.shields.io/github/v/release/seanwoo-personal/ai-usage?style=flat-square&color=0a0a0c" alt="Latest release"></a>
  <img src="https://img.shields.io/badge/macOS-13%2B-0a0a0c?style=flat-square" alt="macOS 13+">
  <img src="https://img.shields.io/badge/Apple%20Silicon%20%26%20Intel-universal-0a0a0c?style=flat-square" alt="Universal">
  <a href="../LICENSE"><img src="https://img.shields.io/badge/license-MIT-6e5aff?style=flat-square" alt="MIT License"></a>
</p>

<p align="center">
  English · <a href="user-guide.ko.md">한국어</a>
</p>

<p align="center">
  <img src="images/menubar.png" width="420" alt="AI Usage in the menu bar, light and dark">
</p>

<p align="center">
  <img src="images/popover.png" width="720" alt="AI Usage popover with 5-hour and weekly limits, light and dark">
</p>

## Features

- **At a glance**: each service shows time until reset on top (`5d 18h`) and what's left below (`72%`).
- **Claude and Codex**: the 5-hour session limit, the weekly limit, and per-model weekly limits when your plan has them.
- **Pace marker**: a tick on each bar shows where you'd be if you spread usage evenly; ahead of it means you have room.
- **Two ways to connect**: log in to claude.ai / chatgpt.com inside the app, or reuse the Claude Code / Codex CLI login already on your Mac.
- **Clear when something's wrong**: every problem comes with one sentence and one button (log in again, try again). Last known values stay visible.
- **Respects rate limits**: honours the server's `Retry-After` and never hammers the API.
- **Updates itself**: checks once a day; one click installs the new version with the same checks as a fresh install.
- **Readable by AI tools**: a read-only `status` command and MCP server built into the app, so an AI can watch several Macs over SSH. See [below](#use-with-ai-tools-and-scripts-mcp).
- **System status too (optional)**: CPU, RAM, SSD and network speed in a second menu bar item, measured the same way as [Stats](https://github.com/exelban/stats). GPU and temperature can be added too. Click any of them for details: a short history chart, a breakdown and the busiest processes; efficiency/performance cores, fans and power, SSD health, all mounted disks, Wi-Fi signal and battery. CPU, GPU, RAM, SSD and temperature turn yellow or red when the Mac is under strain. Optionally, wired LAN and Wi-Fi are each checked for internet every minute, with response time. Off by default.
- **Small and private**: no account, no analytics, no server of its own.

## Install

Open **Terminal** (`⌘ Space`, type `Terminal`, `Enter`), paste this line and press `Enter`:

```bash
curl -fsSL https://raw.githubusercontent.com/seanwoo-personal/ai-usage/main/scripts/install.sh | bash
```

The app opens with a short guide to connect your Claude and ChatGPT accounts.

> [!NOTE]
> AI Usage is not yet signed with an Apple Developer ID or notarized. The installer pins an exact release, checks its
> SHA-256 and the app's code-signature integrity, and only then replaces the app (rolling back on any failure).
> That proves the files weren't corrupted or altered after signing. It does not prove who built them.
> Installing this way skips the Gatekeeper prompt; the DMG below goes through it.

<details>
<summary>Install from the DMG instead</summary>

1. Download `AI-Usage-<version>.dmg` from the [latest release](https://github.com/seanwoo-personal/ai-usage/releases/latest).
2. Drag **AI Usage** into **Applications** (don't run it from the disk image).
3. Open it. macOS will say it can't verify the developer. Click **Done**, not *Move to Trash*.
4. Open **System Settings → Privacy & Security**, scroll down and click **Open Anyway**.

</details>

**Requirements:** macOS 13 Ventura or later, Apple Silicon or Intel. Claude limits need a Pro or Max plan; Codex limits need a paid ChatGPT plan.

## Update

AI Usage checks for a new version once a day. When one is out, the top of the menu shows **Update**. Click it and the app reopens on the new version. You can turn the daily check off in Settings.

Running the install command again also updates to the latest release. Your connections and settings are kept.

## Uninstall

1. In AI Usage → Settings, turn off **Open at login** (otherwise an empty login item is left behind).
2. Quit and remove the app:

```bash
osascript -e 'quit app "AI Usage"'; rm -rf "/Applications/AI Usage.app"
```

To also remove its settings and saved web logins:

```bash
rm -rf ~/Library/Preferences/com.sean.aiusage.plist ~/Library/Caches/com.sean.aiusage ~/Library/HTTPStorages/com.sean.aiusage ~/Library/HTTPStorages/com.sean.aiusage.binarycookies ~/Library/WebKit/com.sean.aiusage
```

## Use with AI tools and scripts (MCP)

The app saves this Mac's status every 5 seconds to a file only you can read
(`~/Library/Application Support/AI Usage/status.json`): CPU, memory, disk and network with
normal / warning / critical levels, the last two minutes of samples, and Claude/Codex usage.
No tokens, cookies or account details. Turn it off in Settings → **Save this Mac's status for other AI tools**.

The app's executable also has read-only commands:

```bash
"/Applications/AI Usage.app/Contents/MacOS/AIUsage" status          # summary; add --json for everything
"/Applications/AI Usage.app/Contents/MacOS/AIUsage" top memory      # busiest processes: cpu, memory or disk
"/Applications/AI Usage.app/Contents/MacOS/AIUsage" mcp             # MCP server on stdin/stdout
```

If the app isn't running, system values are measured on the spot and Claude/Codex usage is the last saved value.

**Watching several Macs.** Nothing listens on the network. An AI tool starts the MCP server over SSH,
one entry per Mac (Remote Login must be on; Tailscale works well). For example, in an MCP client config:

```json
{
  "mcpServers": {
    "mac-office": {
      "command": "ssh",
      "args": ["-o", "BatchMode=yes", "office-mac", "'/Applications/AI Usage.app/Contents/MacOS/AIUsage'", "mcp"]
    }
  }
}
```

Tools: `get_status` (overview; `include_history` for the chart samples), `get_ai_usage`, and
`get_top_processes` (`by`: cpu, memory or disk; `limit` 1–30). All are read-only.
Setup for Claude Code, Codex and other tools, every field, levels and troubleshooting: [MCP guide](mcp.md).

## Privacy and security

- **Only usage numbers are kept**: remaining percentage and reset times. Conversations, files and billing details are never stored or sent.
- **No developer server.** Your login is used only with Anthropic's and OpenAI's own servers (claude.ai, api.anthropic.com, chatgpt.com), to sign in and ask for usage.
- **Passwords go straight to the official login page.** The app never reads or stores them. The login window tells you whether you're on the service itself, a sign-in step (Google, Apple, Microsoft), or somewhere else.
- **CLI logins are read, never changed.** Claude Code's Keychain item and Codex's `auth.json` are only read. From Claude Code's settings file (`~/.claude.json`) only the organization ID is read, to make the one-way `account_key`. If Codex's live check fails, the app reads the end of Codex's session logs (`~/.codex/sessions`) and extracts the usage figures only.
- **Disconnecting** erases that service's login stored in the app. Google/Apple sign-in data is shared by both services and is erased once no service is connected through the web. Claude Code's and Codex's own logins are never touched.
- **System section** (if you turn it on) reads this Mac's CPU, GPU, memory, disk, network, sensor, drive-health, Wi-Fi and battery readings locally; nothing is sent anywhere. Temperatures, fans and power use private, read-only macOS interfaces (as Stats does); no admin rights. The detail popovers list process names (via `ps` and the process-usage API) only while they are open.
- **Internet check** (off by default) contacts only Apple's connectivity page `captive.apple.com`, once a minute per connection.
- **Saved status** (for `AIUsage status` / `mcp`) stays in a file only your account can read and labels accounts only with a one-way `account_key`, never their IDs; nothing listens on the network. Other Macs can read it only through SSH access you already granted.
- **Update checks** contact GitHub (`api.github.com`) once a day; you can turn this off.

Found a security issue? Please report it privately; see [SECURITY.md](../SECURITY.md).

## FAQ

<details>
<summary>Google sign-in is blocked in the login window</summary>

Google sometimes refuses sign-in inside apps. Use **Continue with email** (or Apple) on the same page.
</details>

<details>
<summary>The numbers don't change, or I see "!"</summary>

Click the menu bar item: the card explains what happened and offers a fix. `⌘R` refreshes immediately (unless the server asked to wait, in which case the card shows until when).
</details>

<details>
<summary>How often does it refresh?</summary>

Every 3 minutes by default (1 to 15 in Settings), when you open the menu, and after the Mac wakes. The countdown keeps ticking without asking the server.
</details>

<details>
<summary>"Open at login" won't turn on</summary>

It only works for the copy in your Applications folder. Move the app there and try again.
</details>

## Building from source

Requires the Xcode Command Line Tools (Swift 5.9+). Xcode itself is not needed.

```bash
./scripts/selftest.sh                     # app tests + isolated installer tests
VERSION=1.2.1 ./scripts/build-app.sh      # universal app, ZIP (+ .sha256) and DMG in dist/
```

<details>
<summary>How it works</summary>

| | Web login (default) | CLI login (optional) |
|---|---|---|
| Claude | claude.ai session in the app → `claude.ai/api/organizations/{org}/usage` | Claude Code Keychain token → `api.anthropic.com/api/oauth/usage` |
| Codex | chatgpt.com session in the app → `chatgpt.com/backend-api/wham/usage` | `~/.codex/auth.json` → same endpoint, falling back to `~/.codex/sessions` |

Web sessions live in the app's own WebKit store, and usage is fetched from inside the logged-in page, so the app's code never handles cookies or tokens. These are the services' internal endpoints, not public APIs, so a site change can break them.

`SIGN_IDENTITY` and `NOTARY_PROFILE` enable Developer ID signing and notarization in `build-app.sh` (not exercised yet). The bundle ID is fixed to `com.sean.aiusage`.
</details>

## Contributing

Issues and pull requests are welcome; see [CONTRIBUTING.md](../CONTRIBUTING.md). Release history is in [CHANGELOG.md](../CHANGELOG.md).

## License

[MIT](../LICENSE) © 2026 Sean Woo

The system section's measurements follow [Stats](https://github.com/exelban/stats) by Serhiy Mytrovtsiy (MIT).

AI Usage is an independent project and is not affiliated with, endorsed by, or sponsored by Anthropic or OpenAI. Claude, Claude Code, Codex, ChatGPT and their logos are trademarks of their respective owners; logo paths come from [Simple Icons](https://simpleicons.org) (CC0).
