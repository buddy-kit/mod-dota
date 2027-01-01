# Custom Hero Clash local live preview

The Workshop add-on 2141071809 identifies itself as custom_hero_clash in its installed publish metadata. This prototype selects a separate HUD only for explicit matching GSI map metadata and an authenticated, active local player. Installed add-ons alone never imply that the current match is CHC.

The HUD consumes only local hero HP/MP, level, gold, ability/item name, level, cooldown and charges, and explicit round/wave/boss/duel fields when provided. No inference from standard Dota timers or hidden state. Missing addon-specific fields remain unavailable. Match history, coaching, economy estimates and network game sharing use the original standard pipeline, not the arcade data.

For the first live run, the daemon logs at most twelve distinct schemas (bounded field names, never values, tokens or account IDs). The actual local GSI packet shape must still be confirmed in a real CHC lobby. If the addon does not expose a stable identifier or round data, do not guess from workshop installation; use another authorized game-provided source or leave it unavailable.

This is a local preview; no game modification, memory inspection, automation or publication. Ordinary Dota is unaffected.