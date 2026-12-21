# Enhanced Alacritty changelog

All notable changes of this fork are documented in this file. Changes of Alacritty itself are
documented in its own [CHANGELOG](./CHANGELOG.md).

The sections should follow the order `Packaging`, `Added`, `Changed`, `Fixed` and `Removed`. When a
version is released, its section is used as the release's description.

## 1.0.2

### Fixed

- Crash when scrolling in region while looking at scrollback, from upstream
- Freezing when searching partially truncated fullwidth characters, from upstream
- Symbols such as `✳` and `⚠` being drawn as oversized emoji outlines on Windows

## 1.0.1

### Packaging

- Windows installer, which can be installed next to the official Alacritty

## 1.0.0

### Added

- Tabs on Windows, Linux, and BSD, using the existing tab actions and a built-in tab bar
- `CloseTab` action, bound to `Control|Shift|W` outside of macOS
- `window.tab_close_button` option, to place the close button of hovered tabs on either side
- Title bar on Windows with a centered title and without an icon
- PowerShell integration on Windows, using the running command or current directory as title and
    making `cd` without arguments go to the home directory
- Support for `~` in `general.working_directory` and `--working-directory`

### Fixed

- Startup failure on Windows with an invalid `general.working_directory`
