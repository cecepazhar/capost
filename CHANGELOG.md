# Changelog

All notable changes to CAPost will be documented in this file.

## [1.0.10] - 2026-12-16
### Added
- CAFramework-style native splash window: breathing-ring icon, version badge, progress bar, and the exact `Cecep Azhar - Founder Fathforce Studio` / `www.fathforce.com` footer.
- Boot steps are forwarded to the native splash; the in-page splash remains as an iframe overlay fallback.

### Changed
- Bumped version to 1.0.10 across workspace, Tauri config, frontend and docs.

## [0.1.0-dev] - 2026-10-04
### Added
- Multi-profile architecture with RBAC permissions and PIN unlock.
- SQLCipher encryption with Argon2id DEK key-wrapping & BIP-39 recovery phrases.
- Svelte 5 runes UI with dark/light theming, titlebar controls, and i18n dictionaries.
- Generic AI context scrubber and assistant panel.
- Generic sync table structures with UUIDv7 IDs, monotonic revs, and change_log audit triggers.
- `caf-xtask` developer tooling (`codegen`, `guard`, `new-app`).

### Architecture
- Decoupled terminal and networking modules into clean, generic modular slices.
- Rewrote vault initialization with secure dual-slot key-wrapping.
- Ported frontend stores to Svelte 5 Runes.
