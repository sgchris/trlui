# Local install

After completing a feature or a bugfix, reinstall the app on this machine. Check the OS first.

- **Windows:** a running `trlui-app.exe` can't be overwritten, but it can be renamed. Do not kill it: this session may be running inside it. In `~/.cargo/bin`, delete `trlui-app.old.exe` if present, rename `trlui-app.exe` to `trlui-app.old.exe`, then run `cargo install --path crates/trlui-app --locked --force`. If the install fails, rename the old exe back.
- **macOS:** run `scripts/bundle-macos.sh`, then use the install command it prints (into `/Applications/Trlui.app`).
- **Linux:** `cargo install --path crates/trlui-app --locked --force`.

Then tell the user to restart Trlui to get the new version.
