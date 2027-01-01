# Doubao Work local messaging trial

This macOS example requires Python 3, Agent HUD built from this fork, and a personal Doubao Work plugin with local Hooks enabled.

- Package `plugin.json` and `com.doubao/` with their current paths at the root of a ZIP. Upload it as a private plugin in Doubao Work.
- Add a local STDIO connector that runs `python3` with the absolute path to `doubao_mcp.py` as an argument. Set `AGENTHUD_DOUBAO_CODEX_SESSION` to an independent Codex test session UUID. Optionally set `AGENTHUD_ENGINE` to the local Agent HUD engine executable.
- Issue a fresh binding before each `bound_*` call. The official Hook associates the exact arguments with the calling Doubao session. The local ledger consumes a binding once and expires it after two minutes.
- Run `bound_probe` from two Doubao conversations with identical `sample` values. Confirm distinct session IDs and rejected replays. Then use `bound_send` with `phase=isolation` and `bound_get` to verify that each conversation can retrieve only its own reply.
- Only after both checks pass, create an empty `isolation-verified` file in the private local state directory `/tmp/agent-hud-doubao-<uid>/`. This enables the fixed `phase=final` verification task.

The adapter is scoped to one Codex test session. It relies on the current OS user's local execution boundary. Keep the launcher, Hook package, and ledger private to that user, and do not expose the adapter over the network.
