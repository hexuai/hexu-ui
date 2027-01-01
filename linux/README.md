# hexu-ui as an AppImage and a Flatpak

[Linux packaging](https://github.com/hexuai/hexu/tree/main/packaging/linux) uses the released Linux x64 binary. [parts.sha256](parts.sha256) pins its fallback X11 keyboard libraries.

## AppImage

Needs FUSE (or `APPIMAGE_EXTRACT_AND_RUN=1`), writable dir for updates; restarts after manual replace. Self-updater verifies `hexu-ui-linux-x64.AppImage.sha256`, probes, swaps atomically, clears `APPIMAGE`/`APPDIR`/`ARGV0`/`OWD` before exec. No `.upd_info` (no `.zsync`).

## Flatpak

[Manifest](https://github.com/hexuai/hexu/blob/main/packaging/linux/ai.hexu.app.yml) grants full file/exec access (unsandboxed). Host needs `git`/`gh`/`systemctl`/`skills`/`wl-paste`/Chromium (browser tabs). Differences:
- State/history: `~/.var/app/ai.hexu.app`.
- Resources spawns unsandboxed hexu-ui (else daemon report, e.g. non-glibc); cannot change process priority.
- **Scratch files** lists host dirs even when daemon mounts private `/tmp`/`/var/tmp`/`~/.cache`.
- Self-update runs `flatpak install --user`; system installs notify only (`sudo flatpak install --system <file>`). Manual updates restart within 30 min.

## The `hexu-ui` command

Neither puts `hexu-ui` on PATH (needed by [tabbar skill](../skills/hexu-ui-tabbar/SKILL.md)). Symlink AppImage to `~/.local/bin/hexu-ui` or use executable wrapper:
```sh
#!/bin/sh
exec flatpak run ai.hexu.app "$@"
```
