# Lighten

Makes Chrome, Brave, Edge, Chromium and Vivaldi use less memory, and shows what else slows the computer down. For Windows, macOS and Linux. Small, no installation, no account. It only goes online to ask GitHub for a newer version.

## What it does

- **Browsers.** One button closes the browser, makes a copy of its settings, turns on Memory Saver at its strongest level, stops it from running after the last window is closed, opens it again with all windows and tabs, and checks that the settings stayed. It handles all profiles at once.
- **Tab sleeper.** Sleeping tabs save far more than all settings together. For Chrome and Brave on Windows, the same button adds the free extension Auto Tab Discard to every profile. You choose after how many minutes without use a tab sleeps: 2, 5, 10, 30 or your own time. Windows asks for permission once. The browser then says "Managed by your organization", which only means that this setting exists; if a company really manages your extensions, Lighten leaves them alone. For other browsers, macOS and Linux, Lighten opens the extension's page in each profile: press "Add" there, then set 5 minutes and 0 inactive tabs in its options.
- **This computer.** Shows what starts with the computer and what uses the most memory. You can turn startup programs and window effects off.
- **Undo.** Every change can be undone, one by one or all at once. Settings you changed yourself since then stay.
- **Help.** If something does not work, copy ready-made instructions for a coding assistant.
- **Updates.** Lighten asks GitHub for a newer version after it starts and then every 2 hours. It checks the size and SHA-256 of the file, starts it once as a test, and changes to it when you are not using the window. If the new version does not start, the old one comes back. "Update by itself" on the Help page turns this off. Nothing about you or your computer is sent, but GitHub sees your internet address, as with any website.

## What to expect

In our tests the settings alone saved 2 to 4 percent. Putting unused tabs to sleep took one browser from 2.1 GB to 1.2 GB of reserved memory. The front tab of every window stays loaded.

Lighten does not "clean" memory, because programs load it right back. It does not touch updates, antivirus, hardware acceleration, passwords, cookies or history.

## Before you start

Finish downloads and calls and save forms. Private windows do not come back.

Windows may warn about an unknown publisher, because the app is not signed: "More info", then "Run anyway". On a Mac, right-click the app and choose "Open".

## Without the window

`lighten --check`, `lighten --optimize [--more]`, `lighten --sleeper`, `lighten --undo`, `lighten --prompt`

## Build it

`cargo build --release`. Tests: `cargo test`, and `python tests/with_browser.py <lighten> Chrome <browser program>` for a real browser in a folder of its own, and `python tests/update.py <lighten>` for a real update from a server on this computer.

## Publish a version

1. Change `version` in `Cargo.toml` and run `cargo build`, which also changes `Cargo.lock`.
2. Add a `## 1.2.3` part to `CHANGELOG.md`. It becomes the release text.
3. Commit and push both, then `git tag v1.2.3` and `git push origin v1.2.3`.

GitHub then tests and builds for every system, and publishes only when all files are there. Everyone gets it within about 2 hours of using the app.

Not supported: Firefox, Safari and Opera. The macOS and Linux versions are new and have not been tried by hand yet.
