<!-- SPDX-License-Identifier: LGPL-3.0-or-later -->
# Desktop Release QA Runbook / デスクトップ版リリース QA 手順書

Cross-OS manual pass for a public Beta desktop release. **Fail closed**: one
red row on one platform blocks the release; a row that was not run is a FAIL,
never a "probably fine". Automated halves are named per section so the manual
pass never re-proves what a gate already proves.
クロス OS の手動リリース判定である。**1 行でも赤なら公開しない**。未実施の行は
PASS ではなく FAIL として扱う。自動ゲートが既に証明している範囲は各節に明記し、
手動で二重に確認しない。

Run this on the release candidate commit's own bundles, and record the tag and
each binary's SHA-256 in the verdict table (§6).
リリース候補コミットのバンドルで実施し、タグと各バイナリの SHA-256 を §6 の表に残す。

This revision is written against **`v0.1.0-beta.19`** (2026-12-23). Its new
client surfaces — Vanilla `Graphics: Fast / Fancy / Fabulous!`, GPU Distant LOD,
biome/cave/underwater/rain audio at pure-Vanilla unity defaults, and opt-in
`VCR1` proximity voice — appear as §3.10–3.12 and §4.8–4.9, so the manual pass
never rubber-stamps a feature that shipped after the last checklist revision.
本書は `v0.1.0-beta.19` を基準に更新しており、beta.19 で入った新機能の実機確認は
§3.10–3.12 と §4.8–4.9 に割り当ててある。

## 0. Platforms under test / 対象プラットフォーム

Every column is a mandatory lane. `visual_parity_ci_gate.py` scenes are rendered
per adapter, so a lane with no GPU adapter is a SKIP for §3's pixels and a **FAIL**
for the rest.
各列は必須レーンである。§3 のピクセル判定はアダプタが無ければ SKIP だが、
それ以外の節は SKIP できない。

| Lane | OS | GPU backend | Launcher used |
|------|----|-------------|---------------|
| W11-DX12 | Windows 11 23H2+ | DX12 | Official Launcher |
| W10-DX12 | Windows 10 22H2 | DX12 | Official Launcher |
| W11-VK | Windows 11 23H2+ | Vulkan | Official Launcher |
| macAS-MTL | macOS 11+ / Apple Silicon | Metal | Official Launcher |
| macIN-MTL | macOS 11+ / Intel x86_64 | Metal | Official Launcher |
| lin-WL-VK | Linux, Wayland session | Vulkan | Official Launcher |
| lin-X11-VK | Linux, X11 session | Vulkan | Official Launcher |

Add one PrismLauncher column (`-Prism` / `prism`) on at least Windows and Linux:
the install path differs even when the client does not.
PrismLauncher 経路は最低 Windows と Linux で 1 列追加する（導入経路が別物のため）。

## 1. Install & in-place atomic upgrade / 導入と原子的アップグレード

Automated counterpart: `python3 tools/native_launcher_qa.py` (prebuilt
installer + payloads; install, upgrade, Prism, staged-payload sanity) and
`python3 tools/installer_e2e.py --self-test`.
自動側は上記 2 つ。ここでは実機のランチャー状態だけを確認する。

Singleplayer QA needs the 1.21.1 runtime data, and every shipped installer
installs a **multiplayer-only** client by default (`--no-runtime-data`), because
installing a client whose singleplayer world could not generate is refused. Use
one of the two supported routes:
シングルプレイ検証には 1.21.1 のランタイムデータが必要である。同梱インストーラは
既定でマルチプレイ専用（`--no-runtime-data`）なので、次のどちらかを使う。

```sh
# Windows (PowerShell) — launcher profile only, the standard QA install
irm https://raw.githubusercontent.com/nekomario28/megu-mc/main/tools/install_windows.ps1 | iex
#   singleplayer on Windows: extract the verified bundle and run the installer
#   yourself with the runtime-data flags (the .ps1 never passes them)
megu-installer.exe client --accept-eula --download-vanilla-server --client-bin megu-client-gpu.exe
# macOS / Linux — one-liner that includes the runtime data
sh tools/install_macos.sh client --accept-eula --download-vanilla-server
sh tools/install_linux.sh  client --accept-eula --download-vanilla-server
# Prism variants (Prism instances reuse an existing 1.21.1 runtime data)
sh tools/install_macos.sh prism
sh tools/install_linux.sh  prism
```

| # | Step / 手順 | PASS | FAIL |
|---|-------------|------|------|
| 1.1 | One-line install on a clean user account / 新規ユーザーで 1 行導入 | `Megu (1.21.1)` appears in the launcher version list; SHA-256 verification prints OK for every payload | Any digest mismatch, a network fetch retried silently, or no profile appears |
| 1.2 | Bloat check / 残留物チェック | Nothing outside the launcher profile: no Desktop/Start-menu/Dock item, no `PATH` edit, no `%LOCALAPPDATA%\megu`, no `~/.local/share/megu/megu-v*`, no `~/.local/bin` symlink | Any of those paths exists after install, or the shell profile was edited |
| 1.3 | Legacy cleanup / 旧レイアウト掃除 | A machine that carried a pre-beta.12 install has its `megu-runtime/` cache, dead `PATH` entry and stale `~/.local/bin` symlinks removed by the same run | Old binary layout survives and the launcher can pick the stale copy |
| 1.4 | **In-place atomic upgrade** / その場アップグレード | Install `beta.N`, launch it, then run the installer for `beta.N+1` **while the old client runs**: the upgrade succeeds, the running client keeps working, next launch reports the new version | `ETXTBSY`/permission error, a half-written `bin/*`, `*.megu-tmp-*` debris, or the launcher still starting the old build |
| 1.5 | Profile-field refresh / プロファイル更新 | `launcher_profiles.json` (and `launcher_profiles_microsoft_store.json` when present) point at the new `-Dmegu.clientSha256` pin | The pin or the version id still names the previous build |
| 1.6 | Foreign state untouched / 既存状態の保持 | A pre-existing `vanilla` profile, other versions, saves, options and resource packs are intact | Any unrelated profile/version/save is rewritten, reordered or deleted |
| 1.7 | PrismLauncher variant / Prism 経路 | `prism` install then upgrade works inside an isolated instances directory; the instance launches `Megu (1.21.1)` | Prism instance points at a stale payload, or the upgrade needs a manual re-create |
| 1.8 | Uninstall / アンインストール | `-Uninstall` / `uninstall` removes the version and profile and leaves other launcher state alone | Version or profile entry remains, or other profiles disappear |

## 2. Cold launch & zero-setup singleplayer / コールド起動とゼロ設定シングルプレイ

Automated counterpart: `python3 tests/zero_setup_singleplayer_test.py` and
`python3 tests/survival_creative_100_e2e.py --self-test`.
自動側は上記。ここでは実機 GPU と実ランチャー経路だけを見る。

| # | Step / 手順 | PASS | FAIL |
|---|-------------|------|------|
| 2.1 | No system Java/Python / システム Java・Python 無し | With no system JDK and no `python3` on `PATH`, `Megu (1.21.1)` launches to the title screen | A "JVM not found"/"python missing" dialog, a hidden download, or a console window left open |
| 2.2 | Cold start time / コールド起動 | Title screen within the release budget on each lane; no white flash, no first-frame garbage | A crash, a black window > 5 s, or a GPU-backend fallback warning on a lane that supports it |
| 2.3 | Create World, every world type / 全ワールドタイプで新規作成 | Default, Superflat, Large Biomes, Amplified and Single Biome each create, generate terrain and place the player on solid ground | Any preset refuses to create, generates an empty/flat world instead of its own terrain, or spawns the player in the void |
| 2.4 | World options / ワールドオプション | Bonus Chest, Structures and Allow Commands toggles each take effect in the created world (chest present, structure found, `/gamemode` accepted) | A toggle renders but has no in-world effect |
| 2.5 | Esc pause / Esc 一時停止 | Esc pauses the integrated world (mobs and time freeze), the pause menu opens, and resuming continues the same clock | The world keeps ticking while paused, or pausing disconnects the session |
| 2.6 | Save, quit, reload / 保存・終了・再読込 | Quit to title, relaunch the same world: inventory, position, time and the edited blocks are all there | Anything invented, anything lost, or a save-format error |
| 2.7 | Window lifecycle / ウィンドウ操作 | Fullscreen toggle, resize, minimize/restore and monitor move all keep rendering correct and the input focus sane | A lost device, a stuck cursor grab, or a dead input after resize |

## 3. Rendering & text quality / 描画とテキスト品質

Automated counterpart: `python3 tools/visual_parity_ci_gate.py` (six scenes:
noon sky + cloud deck, midnight cloud deck, End sky tint, break stage 5 crack
decal, armor shells + glowing outline, CJK HUD + 9-slice chrome).
自動側は 6 シーンの実 GPU ゲート。手動では実ウィンドウのスケーリングと入力を見る。

| # | Step / 手順 | PASS | FAIL |
|---|-------------|------|------|
| 3.1 | HiDPI scaling / 高 DPI スケーリング | At 100/125/150/200% the HUD, inventory and text stay crisp and correctly aligned, with no half-pixel chrome seams | Blurry text, clipped tooltips, or widgets that drift off their 9-slice frame |
| 3.2 | CJK / 日本語 IME | Japanese IME input works in chat, on a sign, in the anvil rename field and in the creative search box: preedit is visible and the committed text is correct | Preedit swallowed, mojibake, tofu glyphs, or a search that cannot match Japanese |
| 3.3 | Resource Packs screen / リソースパック画面 | The two-column available/selected layout matches Vanilla, and a pack moved between columns applies **live** without a restart | Single-column layout, a pack that needs a restart, or the ordering changing on re-open |
| 3.4 | Armor Trims / 防具トリム | All trim patterns and materials render on every armor piece with the correct palette and no z-fighting | Missing trim overlay, wrong palette, or trims leaking onto bare skin |
| 3.5 | Glowing outline / 発光エフェクト輪郭 | A mob with the Glowing effect gets a visible through-wall outline that scales with distance | No outline, an outline that renders through the wrong depth, or a stale outline after the effect ends |
| 3.6 | Crack decal / 破壊クラック | Break-progress stages 0..9 draw over the block face, rotate with the block, and clear on break/abort | Missing decal, decal drifting off the block, or a decal left behind after an aborted dig |
| 3.7 | Mob Spawner BER / スポナー BER | The spawner's rotating mini-mob renders inside the cage, animates, and matches the entity the spawner holds | Empty cage, wrong entity, or the mini-mob escaping the cage bounds |
| 3.8 | Structure Block BER / ストラクチャーブロック BER | The bounding-box outline renders for save/load/corner modes with the correct size and colour | No outline, wrong extents, or an outline that outlives the block |
| 3.9 | Six-scene gate / 6 シーンゲート | `python3 tools/visual_parity_ci_gate.py --require-gpu` reports 6/6 on this lane | Any scene missing, renamed or visually off against the baseline |
| 3.10 | Graphics mode / グラフィックス | Settings → Video row (0,0) cycles Vanilla `Graphics: Fast / Fancy / Fabulous!` (ids 0/1/2), each applies **live** (`Fabulous!` composites the second transparent layer), and the choice survives a relaunch through `graphicsMode:<0\|1\|2>` in `options.txt`. An out-of-range id in `options.txt` is clamped, never persisted raw | Only two states, a mode that needs a restart, or a saved `options.txt` with no `graphicsMode` line |
| 3.11 | GPU Distant LOD / 遠景 LOD | Settings → Distant Horizon `Off / Medium / Far` (`LodMode::Off/Medium/Far`): `Medium` and `Far` fill the ring beyond the Vanilla render distance with fog-blended LOD terrain, and `Off` does **zero** LOD work (no manager, no scratch buffers, no draw), so a default-profile frame still renders the 6-scene baseline | LOD drawn while `Off`, holes or hard pop-in at the ring border, or a frame-time regression on a lane that previously held its budget |
| 3.12 | CJK zero-tofu, every screen / 全画面 CJK | Every screen carrying a Megu-added row — Settings → Video / Shaders / Audio, Friends, Claims, mod manager, chat and the IME fields — renders Japanese with **zero tofu boxes**: no blank box or `?` in place of a kana/kanji, no English string appearing mid-screen, no clipped CJK glyph | A single tofu box, a label that falls back to English, or a CJK glyph clipped by its 9-slice frame |

## 4. Gameplay parity smoke / ゲームプレイ・パリティ

Automated counterpart: `python3 tests/survival_creative_100_e2e.py --self-test`
plus the live run against a prebuilt server.
自動側は上記。手動では実クライアントのタブ・トースト・スライダーを確認する。

| # | Step / 手順 | PASS | FAIL |
|---|-------------|------|------|
| 4.1 | Creative tab strip / クリエイティブタブ | The strip paints all 13 Vanilla tabs in `CreativeModeTabs` order plus the Survival Inventory tab; each tab's items match Vanilla | A missing/duplicated tab, wrong order, empty tab, or an item in the wrong tab |
| 4.2 | Pick Block / ピックブロック | Middle-click on a block/item selects the matching hotbar entry, switches to it, and fills it from the creative page | Nothing selected, wrong item, or the hotbar slot emptied |
| 4.3 | Survival crafting / サバイバルクラフト | A 3×3 recipe crafts with the correct result stack, the result slot takes the stack, and the ingredients are consumed | Wrong count, duplicated items, or the grid not consumed |
| 4.4 | Recipe Book / レシピブック | Newly craftable recipes unlock with the "+1" marker, and clicking a recipe paints the ghost ingredients in the grid | A recipe stays locked, the ghost paints wrong slots, or the marker never clears |
| 4.5 | Advancements / 進捗 | Completing a trigger shows the toast with the right icon/title/frame and the advancement appears in the list | No toast, a wrong icon, or an advancement that reports complete while its trigger never fired |
| 4.6 | Statistics / 統計 | The Statistics screen shows the walked/crafted/mined counters of the session and they keep incrementing | Zeroed counters, counters that reset on re-open, or a screen that cannot be closed |
| 4.7 | Sound sliders / サウンドスライダー | Each `SoundSource` category (master, music, blocks, hostile, …) has its own slider and each one audibly affects only its own bus | Missing slider, a slider that mutes everything, or a category that ignores its value |
| 4.8 | Ambience & music beds / 環境音 | Biome music, cave mood ambience, the underwater loop/additions and the rain bed each play on their own Vanilla `SoundSource` bus at the right distance and level, and a **fresh profile is pure-Vanilla unity**: master 100%, music 100%, Loud Sound Limiter OFF | Silent biome music, ambience bleeding onto the wrong bus, a rain bed that ignores `getRainLevel`, or a first-launch default below 100% |
| 4.9 | Proximity voice, opt-in `VCR1` / 近接ボイス | Against a server started with `MEGU_VOICE_PORT=24454`: Settings → Audio → Proximity Voice ON, then hold `V` to transmit and press `N` to toggle mic mute; nearby players hear each other with distance falloff, `meguProximityVoice` / `meguVoicePtt` / `meguVoiceMuted` persist in `options.txt`, and the relay stays on `127.0.0.1` unless `MEGU_ALLOW_PUBLIC_BIND=1` | Voice audible while the toggle is OFF (the default must open no socket and send no frame), a join that fails because no mic backend exists (it must degrade to receive-only with one `voice: no microphone capture backend` line), or a relay reachable off-loopback without the explicit override |

## 5. Real community modpack smoke / 実コミュニティ Modpack

Automated counterpart, in order:
`python3 tests/modpack_soak_e2e.py --self-test` (fixture + analyzer proof),
then the live soak against the release binaries:

```sh
python3 tests/modpack_soak_e2e.py \
    --megu-bin target/release/megu \
    --mod-check-bin target/release/megu-mod-check \
    --clients 4 --duration-sec 8 --report soak.json
```

| # | Step / 手順 | PASS | FAIL |
|---|-------------|------|------|
| 5.1 | Pack drop-in / パック投入 | A real NeoForge pack and a real Fabric pack each drop into `mods/` and boot with `MEGU_MODS_DIR=<pack>`; `[live-mods] dependency admission:` reports the expected `admitted` count with `0 rejected` and `0 missing deps` | Any JAR rejected, a missing-dependency restart loop, or a boot that ignores the directory |
| 5.2 | Pre-flight / 事前検査 | `megu-mod-check --modpack <pack>` reports the pack's readiness with no surprise Tier 3 blockers; `--adapt-mods-dir <mods>` exits 0 on an all-adapted pack | A Tier 3 blocker the guide does not explain, or a checker exit code that disagrees with the boot |
| 5.3 | 30-minute soak / 30 分ソーク | 4+ clients stay connected for the whole window with zero protocol errors. Judged against the harness bounds: observed TPS ≥ 18 always, no `[tick]` window over 5% overruns, RSS slope ≤ 6 MiB/s and ≤ 75% growth with no ceiling breach, the status ping's `players.online` equal to the client count, SIGTERM exiting 0, and a restart that reloads the same world with the pack still admitted | Any disconnect, a TPS dip below 18, a tick window over 5% overruns, RSS growing past those bounds, a panic on shutdown, or a world that fails to reload |
| 5.4 | Modded content / Mod コンテンツ | The pack's own blocks/items/recipes appear in the creative search and craft correctly, with its `ja_jp`/`en_us` names | Missing or "unknown" entries, a recipe that cannot craft, or untranslated fallback names |

## 6. Verdict / 判定

| Lane | §1 | §2 | §3 | §4 | §5 | Release verdict |
|------|----|----|----|----|----|-----------------|
| W11-DX12 | | | | | | |
| W10-DX12 | | | | | | |
| W11-VK | | | | | | |
| macAS-MTL | | | | | | |
| macIN-MTL | | | | | | |
| lin-WL-VK | | | | | | |
| lin-X11-VK | | | | | | |
| Prism (Win) | | | | | | |
| Prism (Linux) | | | | | | |

Rules for filling it in / 記入規則:

- Attach the `soak.json` receipt from §5 and the six scene PNGs from §3 per
  lane, named `<lane>-<section>-<step>.<ext>`.
- A SKIP is only legal for §3 scenes on a lane with no GPU adapter, and it must
  say `no_gpu_adapter` in the note.
- An upgrade row (§1.4) verified only by uninstall+reinstall is a FAIL: the
  atomic in-place path is the claim under test.
- Ship only with every lane PASS. Two or more failing lanes, or any §1.4/§5.3
  FAIL, escalates to a code-level fix and a re-run, not to a documented caveat.

Related reading: [release-checklist.md](release-checklist.md),
[mod-compatibility.md](mod-compatibility.md),
[installer-e2e.md](installer-e2e.md).
