# Packaging, signing and releases

## What gets built

| Platform | Artifact | Built by |
|---|---|---|
| macOS | `Glasses-<version>.dmg` containing `Glasses.app` | `packaging/macos/build.sh` |
| Windows | `Glasses-Setup-<version>.exe` (Inno Setup, per-user, no admin) | `packaging/windows/build.ps1` |
| Linux | tarball with a udev rule and a systemd user unit | `packaging/linux/build.sh` |

`Glasses.app` is the compositor (the window you see); `glassesd`, `glassesctl`, the display-restore guard and the
simulator are inside it under `Contents/Resources/bin`. `glassesd` runs as a login agent
(`Contents/Resources/agent/install-agent.sh`). The Windows installer puts everything in `%LOCALAPPDATA%\Programs\Glasses`, adds
`glassesctl` to your PATH, starts the daemon at login, and its uninstaller runs `glassesd --restore-display` first.

The workflow `.github/workflows/packaging.yml` builds the macOS and Windows artifacts on pull requests that touch `packaging/`
and, on a tag `v*`, attaches everything to a **draft** GitHub release. It needs no secrets.

## macOS signing

macOS ties the **Screen Recording permission** to the app's code signature. With the default ad-hoc signature every rebuild
looks like a new app and macOS asks again. A stable local identity avoids that on your own Mac:

```sh
packaging/macos/signing.sh create     # makes the self-signed "Glasses Local Signing" certificate in your login keychain
packaging/macos/signing.sh trust      # marks it trusted for code signing (macOS asks for your password)
GLASSES_SIGN_ID="Glasses Local Signing" packaging/macos/build.sh
```

The first time `codesign` uses the key, macOS shows a keychain prompt: choose **Always Allow**. Then grant Screen Recording to
`Glasses.app` once (System Settings > Privacy & Security > Screen & System Audio Recording); it stays granted across rebuilds.
A self-signed identity means nothing to other Macs: Gatekeeper will refuse the app there ("right-click > Open", or
`xattr -dr com.apple.quarantine Glasses.app`).

### Switching to a Developer ID and notarization later

1. Enrol in the Apple Developer Program and create a **Developer ID Application** certificate (Xcode or developer.apple.com); it lands in your keychain.
2. Store notarization credentials once: `xcrun notarytool store-credentials glasses-notary --apple-id <id> --team-id <TEAM> --password <app-specific-password>`.
3. Build: `GLASSES_SIGN_ID="Developer ID Application: Your Name (TEAMID)" NOTARY_PROFILE=glasses-notary packaging/macos/build.sh`.
   The script signs inside out with the hardened runtime and a secure timestamp, submits the dmg to Apple, waits, and staples the ticket.
4. For CI, put the certificate (base64 `.p12`) and the notary credentials in repository secrets and import them in the macOS job before the build
   (not done yet because no certificate exists).

## Windows

The installer is unsigned. Windows SmartScreen will show "Windows protected your PC" on first run: choose **More info > Run anyway**.
(Reputation builds with downloads once a certificate is used.) The signing hook is ready: set `WIN_SIGN_CMD` to a `signtool` command line with
`$f` for the file, for example
`signtool sign /f cert.pfx /p <password> /tr http://timestamp.digicert.com /td sha256 /fd sha256 $f`, and `build.ps1` signs the installer and the uninstaller.
In CI keep the PFX and password in secrets.

## Releasing

```sh
git tag -a v0.6.0 -m "release" && git push origin v0.6.0
```

The workflow builds the artifacts and creates a draft release; check the files, then publish it by hand. `--version` of every binary prints
the crate version and `git describe`.
