# Privacy / security / leak audit (M6)

Scope: secrets, personal data, capture privacy, local API, BLE, CI, memory. Severity: **H**igh, **M**edium, **L**ow, **I**nfo.
"Fixed" means a test now guards it. Everything about real radios, real panels and real Linux sessions is **unverified**.

| # | Area | Finding | Sev | Status |
|---|---|---|---|---|
| 1 | Secrets | gitleaks 8.30.1 over full history, all branches: no findings. No key/cert/token/.env file ever tracked. `packaging/macos/signing.sh` writes key material only to a `mktemp -d` (removed by trap) and the login keychain. | - | clean |
| 2 | Personal data | No username, home path, email or appleid in tracked files or any revision. Commit identity is the GitHub noreply address. `Digi-man-2005` appears in the clone URL (`docs/linux.md`) and the macOS bundle id `io.github.digi-man-2005.glasses`. All tracked images are synthetic. | I | open question: neutral bundle id? |
| 3 | Capture | Only disk writers in the compositor: restore tokens (0600, `capture/portal.rs`) and headless `--screenshot` of synthetic content. `host/compositor/tests/privacy.rs` fails if any other source file writes, reads frames in the wrong place, or installs a panic hook that could dump frames. | - | guarded |
| 3 | Logs | `tungstenite` logged the full handshake **including the `Authorization: Bearer` token** at TRACE. | M | fixed: `glassesd::log_filter()` caps it at warn; `host/core/tests/log_privacy.rs` proves card/toast text, window specs and the token are absent at TRACE |
| 3 | Files | Saved layout (contains window titles) used default permissions. | L | fixed: 0600 + test |
| 3 | Logs | Compositor logs monitor hardware names at info and echoes RPC error text from glassesd. | L | open (no user content found by tests) |
| 3 | Windows | Token file has no ACL restriction (`TODO(platform)`). | M | fixed (cannot run here; type-checked for `x86_64-pc-windows-msvc`): protected DACL with one allow entry for the current user, set before the secret is written (`host/core/src/private_file.rs`). Windows CI test checks the DACL with our code and independently with `icacls` |
| 4 | API | Bound to 127.0.0.1 only, peer loopback check, `Origin` header refused (403, also `null`). | - | tested in `host/core/tests/api_security.rs` |
| 4 | API | Token was accepted in the URL query (ends up in logs/history). | M | fixed: header only; any `token`/`access_token` query param is a 400 even with a valid header. CLI, compositor, calibration tool, Python SDK and `protocol/api.md` updated |
| 4 | API | A pre-existing world-readable token file was kept as is. | L | fixed: tightened to 0600 on load (+ test) |
| 5 | BLE | GATT reads were not encrypted-only and callbacks did not check the link. | M | fixed in code: every access/subscribe on glasses and ring requires an **encrypted and bonded** link, else `INSUFFICIENT_ENC`; reads are `READ_ENC` |
| 5 | BLE | Tracking by fixed address. | L | fixed in code: private (resolvable) own address (`ble_hs_id_infer_auto(1, ...)`; controller privacy on S3/C3). No personal names are advertised (constant "Glasses"/"Ring"). |
| 5 | BLE | Just Works has no MITM protection inside the 60 s pairing window. | L | by design, documented |
| 5 | BLE | **All of item 5 compiles (glasses S3, ring S3/C3) but has never run on a radio.** RPA behaviour, bond + resolving list, accept-list with RPA and central reconnect need `docs/bringup.md` §4.2. | - | needs hardware |
| 6 | CI | Workflows had default token permissions and tag-floating actions. | M | fixed: `permissions: contents: read` at top; `contents: write` only on the release job; all actions pinned to commit SHAs (comment keeps the major); release script takes tag/repo from env, not `${{ }}` in the shell; `dependabot.yml` for action updates |
| 6 | CI | Billing block: no job has started since the spending limit was hit. The Ubuntu `--test-threads=1` fix and the LSan setting are therefore unconfirmed. | - | needs you |
| 7 | Memory | C tests run ASan+UBSan; LeakSanitizer is now explicit on Linux (`detect_leaks=1`), macOS ASan has none. | I | in CI, unconfirmed until CI runs |
| 7 | Soak | See `soak` notes in the PR (results of the 2 h run). | - | see PR |
