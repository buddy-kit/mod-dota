# Changelog

## [0.2.0-rc2]

Release candidate for the current host-owned Buddy Social and share interface.

- Remove Dota-owned social identity and friend management. Buddy is the sole authority; the Dota recorder exchanges match telemetry using a disposable host-authorized route. Legacy contact files are ignored, never deleted or imported.
- Package the authentic Dota artwork from the pinned Buddy SDK.

### Added

- Use the shared Buddy Social, identity and notification interfaces in the hosted game.
- Share selected matches through signed, bounded Buddy chat previews; six item slots, hero artwork, K/D/A and sampled GPM/XPM graphs.
- Open verified downloaded matches in a read-only viewer without starting capture or changing a game library.
- Sign report v2 uploads with the Buddy profile rather than a device nickname.

### Changed

- New game capabilities use a minor prerelease bump; native plugin API 1 remains compatible with existing Buddy packages through negotiated optional capabilities.

[0.2.0-rc2]: https://github.com/buddy-kit/mod-dota/compare/v0.1.2...v0.2.0-rc2
