---
name: tongs
description: Inspect and update tongs configuration settings, engines, themes, display toggles, and session behaviour using tongs config commands safely.
---
# Configuring tongs

Use this skill when the user asks to check or change how `tongs` itself is configured (theme, language, engine, effort, memory, skills, display toggles, timeouts, or limits).

## Inspect before changing

1. Run `tongs config` to see every resolved setting and its source (`flag`, `$NAME`, file path, or `-` for default).
2. Run `tongs config get <key>` to inspect a single key from the config file.
3. For chat-only display settings, remember `/config` and `/set <key> <value>` inside `tongs chat` change the current screen without writing the config file.

## Change settings with `tongs config`

- Update a scalar key in the config file:
  `tongs config set <key> <value>`
- Remove a key so the built-in default applies again:
  `tongs config unset <key>`
- Create a starter config file if none exists:
  `tongs config --init`
- Preview the exact system prompt a new session sends:
  `tongs config --system`

### Common keys

- **Display (`show.*`)**: `show.speed` (`all`, `off`, or comma-separated `decode,prompt,first_token`), `show.meter`, `show.thinking`, `show.notes`, `show.splash`, `show.eyes`, `show.endpoint`, `show.surfaces` (`true` / `false`).
- **Look and UX**: `theme` (`dark`, `light`, `forge`, `tokyo-night`, `catppuccin`, `rose-pine`, `mono`, optional `-dark`/`-light`), `reduced_motion` (`true`/`false`), `notify` (`bell`, `osc9`, `off`), `history` (`on`/`off`), `language` (e.g. `Korean`, `English`).
- **Session behaviour**: `default` (engine name), `effort` (`off`, `low`, `medium`, `high`, `xhigh`, `max`), `memory` (`on`/`off`), `skills` (`on`/`off`), `overview` (`on`/`off`), `skills_off` (a list of skill names), `max_turns`, `timeout`, `idle_timeout`.
- **Engine keys**: `engines.<name>.endpoint`, `engines.<name>.model`, `engines.<name>.context`, `engines.<name>.compact_at`, `engines.<name>.reasoning` (`send`/`drop`), `engines.<name>.effort`, `engines.<name>.reuse`, `engines.<name>.exclusive`, `engines.<name>.key_env`.
- **Structured keys** (`permissions`, `mcpServers`, `shell_env`, `add_dirs`, `checks`, `stop_checks`): edit the config JSON directly only when asked, keeping valid JSON (whole-line `//` comments are supported).

## Safety rules

- **Never weaken security settings unless the user explicitly asks**: do not disable `sandbox`, widen `permissions`, expose secrets via `shell_env`, or add writable `add_dirs` on your own.
- **State the exact change before running it**: tell the user which key and value will be written to `config.json` and whether it takes effect immediately (`/set`) or on the next session (`tongs config set`).
- **Never edit a live session's journal** or bypass approval prompts; let `tongs` prompt the user for confirmation on `shell` commands.
