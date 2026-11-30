# Fitra launcher

This repository contains the source code of the Fitra launcher: the desktop app that installs and starts Fitra on Windows and macOS.
It is built with [Tauri](https://tauri.app/).

Copyright 2026 the Fitra authors (the owner of the project is named on https://fitra.life/licence/). Licensed under the Apache License 2.0 (see `LICENSE`), except for the files listed in `NOTICE`.
"Fitra" and the Fitra logo are trademarks and are not covered by the Apache License (see `TRADEMARKS.md`).

## What the launcher does

- On Windows, the setup (`Fitra-Setup-<version>.exe`, built with NSIS) installs the launcher for the current user only, in
  `%LOCALAPPDATA%\Programs\Fitra`. The launcher then runs `windows/installer-fitra.ps1` with one administrator prompt (UAC).
  That script turns on WSL 2, installs a Linux distribution, and downloads the other Fitra components. It checks their signatures
  before using them.
- On macOS, the launcher installs the same components in the user's home folder.
- The components the launcher downloads (the Fitra cockpit, its memory and their dependencies) are **not** in this repository and
  are **not** under the Apache License. They are published under the Licence Fitra: https://fitra.life/licence/

## Building

- Rust (stable) and the Tauri CLI 2.12.6: `npx @tauri-apps/cli@2.12.6 build --bundles nsis` on Windows.
- The text tests run with Node.js: `node --test windows/tests/*.test.js`.
- Official builds are signed and published on https://fitra.life/telecharger/. Builds you make yourself are not official builds:
  see `TRADEMARKS.md` before you share one.

## Contributions

This repository is a published copy of the project's source. It does not accept issues or pull requests.
