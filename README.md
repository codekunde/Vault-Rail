# <img src="docs/icon.png" width="36" alt=""> Vault Rail

Your Obsidian vaults in one window. A rail on the left lists the vaults you choose, and the one you pick fills the rest of the window.

![Vault Rail with five vaults in the rail and the vault Garden Journal open beside it](docs/vault-rail.png)

- **The real Obsidian.** Vault Rail attaches Obsidian's own window, so your plugins, themes and shortcuts work as always.
- **One window for all of them.** The vaults move, resize, minimise and maximise with Vault Rail, and share one taskbar button and one Alt-Tab entry.
- **See what is running.** A green dot means the vault is open. A grey ring means it isn't, and a click offers to open it.
- **Your files stay yours.** Vault Rail never changes what is in a vault, and has no code that connects to the internet.

Windows 10 and 11, x64. Needs [Obsidian](https://obsidian.md). Vault Rail is not made by or affiliated with Obsidian.

## Install

Two ways, the same app:

- **Installer:** `VaultRail-<version>-setup.msi`. Installs for you only, without an administrator prompt, to `%LOCALAPPDATA%\Programs\Vault Rail`, with a Start menu entry. A newer installer replaces the installed version and closes a running Vault Rail first. Uninstall it in Settings > Apps; your vault list stays.
- **Portable:** `VaultRail-<version>-portable.exe`. One file, nothing to install; run it from any folder.

The files aren't signed yet, so Windows SmartScreen may warn the first time: choose "More info", then "Run anyway".

## Use

- **Add a vault** with the button at the bottom of the rail: pick the vault's folder, the one with an `.obsidian` folder in it.
- **Show a vault** by clicking it. If it isn't running, Enter opens it and Escape goes back.
- **Rename, move or remove a vault** with a right-click on it, the Menu key or Shift+F10. Removing it from the rail never closes it or touches its files; an open vault becomes a window of its own again.
- **Move the window** by the name "Vault Rail" at the top of the rail, or by the vault's own top bar. Double-click the name to maximise.
- **Exit** with a right-click on the name. This closes the vaults in the rail too.

There is no separate title bar. Obsidian's own minimise and maximise buttons act on the whole window, and its close button closes only that vault.

Vaults you haven't added are left alone, even while they are open. If Vault Rail ever crashes, the next start attaches your vaults again, so none stays hidden or without its frame.

## Good to know

- Keep Obsidian's "Window frame style" (Settings > Appearance > Advanced) on its default. With "Native frame", Obsidian has no window buttons of its own, so you see none while a vault is open.
- To fill the screen by dragging to its top edge, drag the name "Vault Rail". Dragging a vault's own top bar only moves the window.
- On Windows 11 the window has square corners, so that it and the vault beside the rail fit together.
- Alt+F4 inside a vault closes that vault, not Vault Rail.
- Starting Vault Rail a second time does nothing; it doesn't bring the first window to the front.
- After you cancel the folder picker, the first click can be lost if the mouse hasn't moved.
- Display scaling is checked at 100% and 125%.

## Files

Everything is in `%APPDATA%\VaultRail`. Right-click the name and choose "Open config folder" to get there.

| File | What it holds |
|---|---|
| `config.toml` | The vaults in the rail |
| `window.ron` | The window's size and place |
| `vault-rail.log`, `vault-rail.old.log` | The log of this run and the one before |

Edit `config.toml` only while Vault Rail is closed: it is rewritten on every change, and comments aren't kept. A file that can't be read is renamed to `config.toml.bad`, and the rail starts empty.

## Build

You need Rust (stable) and the Windows SDK, and the .NET SDK for the installer.

```powershell
cargo test
cargo build --release          # target\release\vault-rail.exe
.\tools\Build-Release.ps1      # tests, then the installer and the portable exe in dist\
python assets\make_icon.py     # only after changing the icon's drawing
```

`vault-rail.exe --config <file>` uses another config file, with its log and window place beside it.

## Licence

[MIT](LICENSE)
