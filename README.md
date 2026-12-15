# Vault Rail

Your Obsidian vaults in one window. A rail on the left lists the vaults you choose; the one you pick
fills the rest of the window. It is the real Obsidian window, attached so that it moves, resizes,
minimises and maximises with Vault Rail, with one taskbar button and one Alt-Tab entry for all of them.

Windows 10 and 11. Vault Rail is not made by or affiliated with Obsidian.

## Using it

- **Add vault** (bottom of the rail) and pick a vault's folder: one with an `.obsidian` folder in it.
- **Click a vault** to show it. A green dot means it is running; a grey ring means it isn't, and a
  click asks whether to open it in Obsidian, beside the rail (Enter opens, Escape goes back).
- **Right-click a vault** (or the Menu key, or Shift+F10) to rename it, move it up or down, remove it
  from the rail, or open the config folder. Removing a vault from the rail never closes it or touches
  its files; an open vault becomes a window of its own again.
- Vaults you have not added are left alone, even while they are open.
- **Closing Vault Rail closes the vaults in the rail.** If Vault Rail ever crashes, the next start
  attaches them again, so none stays hidden or without its frame.

Tip: in Obsidian, Settings > Appearance > Advanced > Window frame style > **Native frame** (then
Relaunch) hides Obsidian's own window buttons inside the rail's window. It works without it too.

## Files

`%APPDATA%\VaultRail` holds `config.toml` (the vaults in the rail), the log of this run and the one
before (`vault-rail.log`, `vault-rail.old.log`) and `window.ron` (the window's size and place).
Vault Rail rewrites `config.toml` on every change, so edit it by hand only while the app is closed;
comments in it are not kept. A file it can't read is renamed to `config.toml.bad` and the rail starts
empty.

## Known limits

- Win+Up inside a vault maximises Vault Rail; Alt+F4 inside a vault closes that vault, not the app.
- Starting Vault Rail a second time does nothing (it doesn't bring the first window to the front).
- Right after the folder picker is cancelled, a click without moving the mouse can be lost.
- Not yet checked at 125% and 150% display scaling.

## Building

Rust (stable) and the Windows SDK (`rc.exe`, for the icon).

```powershell
cargo build --release          # target\release\vault-rail.exe
cargo test
python assets/make_icon.py     # only after changing the icon's drawing
```

`vault-rail.exe --config <file>` uses another config file; its log and window place go beside it.

The design and its reasons are in `Vault Rail build spec.md`.
