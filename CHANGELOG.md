# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).

## [Unreleased]

## [0.3.0] - Pending release

### Security
- Refreshed the WhatsApp Web lockfile and added a high-severity npm audit to CI (#407, #409). Managed installs now use `npm ci` in a separate cache when the embedded sidecar changes. The legacy directory and pairing data are preserved. Update dependencies manually for sidecars installed next to the executable or in a source checkout (#411).
- Switched the Docker runtime to Ubuntu 24.04 and applied available OS updates during the build (#411).
- **Breaking:** When a gateway API key is set, it now protects the whole gateway. Previously the webchat page handed a valid 24-hour token to anyone who loaded it, which let unauthenticated visitors open the WebSocket and run the agent, and several REST endpoints (`/api/sessions*`, `/api/providers`, `/api/status`, `/api/usage`, `/api/mcp`) had no auth at all. Now:
  - API clients must send `Authorization: Bearer <key>` (or `?token=<key>`). This includes `POST /api/sessions` and `/api/sessions/{id}/messages`.
  - The webchat asks for the key once and gets an `HttpOnly`, `SameSite=Strict` session cookie (`POST /api/auth/login`, `POST /api/auth/logout`). Any key a previous version saved in the browser's localStorage is deleted.
  - Cookie-authenticated writes and WebSocket upgrades must come from the gateway's own origin. Behind a reverse proxy, forward `Host` or set `X-Forwarded-Host`.
  - Gateways with no key set are unaffected.
- `opencrust chat` refuses to send the gateway key over plain `http://` to anything but this machine (loopback, `localhost`). Use `https://` or an SSH tunnel for a remote gateway.
- Updated dependencies for 32 RustSec advisories published since November: wasmtime 49 -> 52.0.1 (plugins build only), rusqlite 0.32 -> 0.44 with the bundled SQLite fix (libsqlite3-sys 0.41, via r2d2_sqlite 0.39), serde_json 1.0.158, url 2.5.9 and quinn-udp 0.5.16.
- **Breaking (building from source):** the minimum supported Rust version is now 1.98, required by wasmtime 52.

### Fixed
- Docker builds use the checked-out source and locked dependencies, and include webchat assets (#405).
- Standalone binaries embed the webchat assets so the UI loads outside a source checkout (#411).
- `opencrust update` and `opencrust rollback` now exit with a nonzero status on failure. Restart instructions refer to the original service manager or start command (#411).
- Document keyword search matches literal underscores, percent signs and backslashes (#406).
- Streaming preserves interleaved tool arguments and results in both conversation paths (#408).
- Per-user rate limits and token budgets for the webchat WebSocket, the REST API and A2A are now keyed on the client (by IP), shared across all three. They were keyed on the session ID (REST, WebSocket) or task ID (A2A), so opening a new session, reconnecting or picking a new task ID reset the allowance. Usage is now attributed to that client instead of `anonymous`, and tokens spent on a failed turn now count too.
- `GET /api/sessions/{id}/history` no longer rewrites the session's stored channel and user on every read, and no longer creates an in-memory session for an unknown ID.
- `OPENCRUST_GATEWAY_API_KEY` was documented but never read. It is now honoured (resolution order: vault > `gateway.api_key` > env var), including by `opencrust chat` and `opencrust status`.
- The webchat's session history and file upload failed with 401 when a gateway key was set, and with 403 when none was.

### Changed
- **Breaking for Rust provider authors:** replace `StreamEvent::InputJsonDelta(json)` with `StreamEvent::InputJsonDelta { index, json }`. Use the same index as the corresponding tool start event (#408).
- **Breaking:** A2A task endpoints (`POST /a2a/tasks`, `GET /a2a/tasks/{id}`, `POST /a2a/tasks/{id}/cancel`) now require the gateway API key when one is configured, as the WebSocket endpoint already did. A2A callers must send `Authorization: Bearer <key>`. Gateways without a key are unaffected, and the agent card (`/.well-known/agent.json`) stays public.
- **Breaking:** Google integration endpoints (`/api/integrations/google/*`) now require authentication and return 403 if no gateway API key is configured. Set `OPENCRUST_GATEWAY_API_KEY` env var or `gateway.api_key` in config.yml to enable them.

## [0.1.19] - 2026-02-25

### Added
- Full scheduling system overhaul (Stages 1-6) (#165)
  - Exponential backoff retry (30s-240s, max 3 retries) for failed tasks
  - `cancel_heartbeat` and `list_heartbeats` tools (session-scoped)
  - Recurring tasks via interval or cron expressions (`cron` crate)
  - Heartbeat chaining with depth limit (max 3), replacing boolean block
  - Timezone support for `execute_at_iso` and cron expressions (`chrono-tz` crate)
  - Cross-channel delivery with runtime validation against registered senders
- Hourly cleanup of completed/failed/cancelled tasks (7-day retention)

### Changed
- Scheduler poll interval reduced from 60s to 5s for responsive reminders
- `is_heartbeat: bool` replaced with `heartbeat_depth: u8` across all tool contexts
- `complete_task` returns `Result<bool>` with status guard to prevent cancel/complete race

### Fixed
- Recurring task interval drift (anchor to `execute_at`, not `now`)
- `recurrence_end_after_seconds` now relative to execution time, not schedule time
- Cross-channel delivery no longer corrupts session's `channel_id`
- `deliver_to_channel` validated against registered senders at execution time
- `parse_timestamp` warns on failure instead of silently returning `now`

## [0.1.18] - 2026-02-24

### Changed
- Renamed `soul.md` to `dna.md` for bot personality and identity
- Conversational bootstrap: on first message with no `dna.md`, the agent asks the user their name, preferred communication style, and guidelines, then writes `~/.opencrust/dna.md` automatically
- Bootstrap also asks the bot what to call itself, capturing bot identity in `dna.md`
- Removed system prompt and personality sections from `opencrust init` wizard (replaced by conversational bootstrap)
- `dna.md` hot-reloads on edit, no restart needed

## [0.1.17] - 2026-02-24

### Changed
- Rename `soul.md` to `dna.md` with conversational bootstrap (initial release, replaced by v0.1.18)

## [0.1.16] - 2026-02-24

### Added
- `soul.md` support for bot personality and tone (#148)
- Hot-reload for `soul.md` via file watcher (500ms debounce)
- Wizard section for creating/customizing/importing personality from OpenClaw
- `build_system_prompt()` layering: soul + system_prompt + memory + summary

## [0.1.15] - 2026-02-24

### Fixed
- Fix MCP tool name rejection by Anthropic API (underscore separator instead of dots)

## [0.1.14] - 2026-02-23

### Changed
- Smart setup wizard with environment detection, inline validation, and guided channel configuration

## [0.1.13] - 2026-02-23

### Changed
- Improved setup wizard: detect existing config, offer keep/reconfigure options

## [0.1.12] - 2026-02-23

### Added
- Rolling conversation summarization with automatic context window management (#56)
- Telegram photo handling with vision support (Anthropic + OpenAI) (#49)
- Telegram voice messages with Whisper transcription (OpenAI/Groq fallback) (#50)
- Telegram document/file handling with text extraction (#57)
- Vision content blocks in agent runtime (process_message_with_blocks)

## [0.1.11] - 2026-02-23

### Fixed
- Fix daemon mode panic and wire live MCP panel in webchat

### Changed
- Update docs: add all 14 LLM providers, MCP page, and tools page

## [0.1.10] - 2026-02-22

### Added
- Add 8 OpenAI-compatible LLM providers (Gemini, Falcon, Jais, Qwen, Yi, Cohere, MiniMax, Moonshot)

### Fixed
- Fix Windows build: remove unix gate on anyhow::Context import

## [0.1.9] - 2026-02-21

### Added
- Add DeepSeek and Mistral providers

### Fixed
- Fix Ollama Docker port binding

## [0.1.8] - 2026-02-20

### Added
- Render markdown and tables in webchat responses
- Implement persistent 3-column webchat layout
- Add structural mockups for MCPs and Extensions views
- Enable hot-reloading for webchat.html during local dev

### Changed
- Add SECURITY.md, CODEOWNERS, and pin all GitHub Actions to commit SHAs

### Fixed
- Fix restart/stop when multiple PIDs on port
- Add Windows support for daemon management

## [0.1.7] - 2026-02-18

### Fixed
- Fix XSS in webchat and make update checksum mandatory

### Changed
- Add Discord invite link to README

## [0.1.6] - 2026-02-18

### Added
- Startup banner with Ferris logo and config summary
- Sandy theme and dark mode toggle for webchat
- Telegram group chat support, session mapping, and anonymous admin support
- Docker Compose deployment examples and .env.example
- mdBook documentation structure

### Fixed
- Fix restart/stop failing when no PID file exists
- Fix daemon stop logic on Windows to avoid unsafe PID termination
- Fix plugin path helper and Windows STILL_ACTIVE import

### Changed
- Improve native Windows compatibility and CLI path handling
- Refine webchat layout and sidebar hierarchy

## [0.1.5] - 2026-02-21

### Changed
- Feature-gate wasmtime/plugins behind opt-in `--features plugins` cargo feature
- Default release binary reduced from 22 MB to 16 MB (27% smaller)
- Removed unused `opencrust-plugins` dependency from gateway crate

## [0.1.4] - 2026-02-21

### Added
- `opencrust restart` command - gracefully stops daemon (if running) then starts a new one
- `try_stop_daemon()` helper that silently handles "no daemon running" case

### Changed
- Post-update message now suggests `opencrust restart` instead of `opencrust stop && opencrust start`

## [0.1.3] - 2026-02-21

### Fixed
- Bumped workspace version to match release tags (was stuck at 0.1.0, causing false update notices)

## [0.1.2] - 2026-02-21

### Added
- `opencrust update` command - downloads latest release from GitHub with SHA-256 checksum verification, atomic binary replacement, and backup
- `opencrust rollback` command - restores the previous binary from `.old` backup
- Background version check with 24h cached TTL (`~/.opencrust/update-check.json`)
- CLI update notice printed on every command when a newer version is available
- Webchat dismissible update banner when `/api/status` reports a newer version
- `version` and `latest_version` fields in `/api/status` response

## [0.1.1] - 2026-02-20

### Added
- Runtime LLM provider switching via webchat dropdown and REST API (`GET/POST /api/providers`)
- `AgentRuntime` interior mutability (`RwLock<Vec<Arc<dyn LlmProvider>>>`) for adding providers after startup
- `OpenAiProvider::with_name()` builder for OpenAI-compatible APIs with distinct provider IDs
- `try_vault_set()` for best-effort API key persistence at runtime
- WebSocket messages accept optional `provider` field for per-message provider routing
- Webchat sidebar with provider dropdown, API key input, and "Save & Activate" button

## [0.1.0] - 2026-02-20

### Added
- **A2A protocol** - Agent-to-agent communication with agent card (`/.well-known/agent.json`), task CRUD endpoints, and outbound `A2AClient` (#71)
- **Multi-agent routing** - Named agent configs, priority-based agent router, and REST session API (`POST /api/sessions`, `POST /api/sessions/:id/messages`, `GET /api/sessions/:id/history`) (#108)
- **MCP enhancements** - Resources, prompts, HTTP transport (`mcp-http` feature), auto-reconnect health monitor, `mcp resources` and `mcp prompts` CLI commands (#80)
- **Security hardening** - Shared log redaction crate, configurable HTTP rate limits, per-WebSocket sliding window throttle (30 msg/min) (#74)
- **Security documentation** - Architecture overview, vendor-neutral audit checklist, AI agent attack surfaces guide (#113)
- **Install script** - `curl -fsSL` one-liner with OS/arch detection, SHA-256 verification, smart install directory (#109)
- **Release matrix** - Linux aarch64 (via `cross`) and Windows x86_64 CI targets (#110)
- **Scheduling hardening** - Recursive self-scheduling guard, delay cap (24h), per-session pending limit (5), failing task retry with backoff (#107)
- **Built-in skills** - 6 starter skills: summarize, translate, code-review, explain, rewrite, brainstorm (#106)
- **README overhaul** - Competitive positioning, benchmark numbers, updated Quick Start (#103)
- **iMessage channel** - macOS-native iMessage adapter with group chats, attachments, reconnect backoff, deployment docs (#100, #101)
- **Sansa LLM provider** - Integration with Sansa AI (#98)
- **Security & sandbox fixes** - Path traversal prevention, SSRF blocking, WASM sandbox limits, test coverage (#97)
- **OpenClaw migration** - Migration tool for conversations and credentials from OpenClaw (TypeScript predecessor) (#103)
- **Discord channel** - Bot integration with streaming, slash command mapping, callback pipeline (#95)
- **Scheduling system** - Persistent task scheduling with heartbeat execution (#96)
- **WASM plugin sandbox** - Hot-reload registry, epoch deadlines, sandbox resource limits (#94)
- **Chat persistence** - Session hydration and history persistence across channels
- **WebSocket authentication** - API key auth for WebSocket handler with query param and header support
- **MCP client** - Model Context Protocol support with stdio transport, tool bridging, namespaced tools
- **Slack channel** - Socket Mode integration with markdown formatting
- **WhatsApp channel** - Webhook-based integration with verification endpoint
- **SKILL.md support** - Skill file parser, scanner, and installer
- **OpenAI streaming** - Streaming response support for OpenAI provider
- **Telegram channel** - Bot with allowlist, commands, typing indicator, streaming, markdown formatting, context window management
- **Ollama provider** - Local LLM support with tool calling
- **Agent orchestration** - Conversation loop with tool execution (max 10 iterations) and memory recall
- **Cohere embeddings** - Embedding provider for vector search in memory store
- **Memory store** - SQLite-backed memory with sqlite-vec for vector search, cross-channel continuity
- **Core providers** - Anthropic and OpenAI LLM providers with tool support
- **Core tools** - Bash, file read, file write, web fetch
- **Credential vault** - AES-256-GCM encrypted secret storage with PBKDF2-SHA256
- **CLI** - `opencrust init` wizard, daemon mode, MCP/skill/channel/plugin commands
- **Gateway** - Axum-based WebSocket gateway with HTTP API, session management, config hot-reload
- **Security** - Allowlists, pairing codes, prompt injection detection (14 patterns), input validation
- **CI/CD** - GitHub Actions: check, test, clippy, fmt, cargo-deny, release pipeline

### Changed
- Repository moved to `opencrust-org` organization
- Config loading follows XDG standards with backward compatibility
- `cargo-deny` migrated to v2 config format
- `opencrust.dev` references updated to `opencrust.org`

### Fixed
- Dangling symlink vulnerability in media processor
- Insecure file operation in `MediaProcessor`
- Clippy warnings and formatting across workspace

### Security
- Path traversal prevention in WASM plugin sandbox (post-canonicalize boundary check)
- SSRF blocking (private IP range rejection in plugins)
- Log redaction for API keys (Anthropic, OpenAI, Slack tokens)
- Rate limiting on HTTP and WebSocket endpoints
- Prompt injection detection with 14 pattern categories
