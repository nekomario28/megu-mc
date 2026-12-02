<div align="center">
  <img src="website/logo.svg" width="96" height="96" alt="Megu ロゴ">
  <h1>Megu</h1>
  <p><strong>Minecraft: Java Edition 1.21.1 向け クリーンルーム Rust サーバー＆ネイティブ GPU クライアント — JVM ゼロ・OpenGL ゼロ。</strong></p>
  <p>
    <a href="https://github.com/nekomario28/megu-mc/releases"><img src="https://img.shields.io/github/v/release/nekomario28/megu-mc?include_prereleases&style=flat-square&label=release&color=e05d44" alt="Latest Release"></a>
    <a href="https://github.com/nekomario28/megu-mc/actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/nekomario28/megu-mc/ci.yml?style=flat-square&label=CI" alt="CI"></a>
    <a href="https://github.com/nekomario28/megu-mc/actions/workflows/cross-platform.yml"><img src="https://img.shields.io/github/actions/workflow/status/nekomario28/megu-mc/cross-platform.yml?style=flat-square&label=Cross-Platform" alt="Cross-Platform"></a>
    <a href="https://megu.megumin.tech/"><img src="https://img.shields.io/badge/minecraft-1.21.1-2ea44f?style=flat-square" alt="Minecraft 1.21.1"></a>
    <a href="LICENSE"><img src="https://img.shields.io/badge/license-LGPL--3.0--or--later-blue?style=flat-square" alt="License: LGPL-3.0-or-later"></a>
    <a href="https://github.com/sponsors/nekomario28"><img src="https://img.shields.io/github/sponsors/nekomario28?label=Sponsors&color=db61a2&style=flat-square" alt="GitHub Sponsors"></a>
  </p>
  <p>
    <a href="README.md"><strong>English</strong></a> · <strong>日本語</strong> · <a href="https://megu.megumin.tech/"><strong>公式サイト</strong></a> · <a href="https://github.com/nekomario28/megu-mc/releases"><strong>ダウンロード</strong></a> · <a href="docs/operator-guide.md"><strong>ドキュメント</strong></a> · <a href="https://github.com/nekomario28/megu-mc/discussions"><strong>Discussions</strong></a> · <a href="https://megu.megumin.tech/#support"><strong>サポート</strong></a>
  </p>
</div>

---

Megu は、**Minecraft: Java Edition 1.21.1** のクリーンルーム再実装です。専用サーバー（`megu`）と純 `wgpu` ネイティブ GPU クライアント（`megu-client-gpu`）を純 Rust で構築し、省メモリ・高速起動・JVM / OpenGL 依存ゼロを実現しています。

> **Beta 版（`v0.1.0-beta.2`）**: プレリリース版です。1.21.1 の基本サバイバルゲームプレイ、純 Vulkan / DX12 / Metal 描画、データ駆動 Mod が動作します。全シードでの完全ワールド生成一致や任意の Java Mixin 実行は開発進行中です（詳細: [ロードマップ](specs/ROADMAP.md) · [運用ガイド](docs/operator-guide.md)）。

## Megu の特長

| 専用サーバー（`megu`） | ネイティブ GPU クライアント（`megu-client-gpu`） | Mod・ネイティブ SDK |
| :--- | :--- | :--- |
| バニラ 1.21.1 プロトコル 767・既定ポート **25565** | 純 `wgpu`（Vulkan / DX12 / Metal）— OpenGL / JVM ゼロ | `.mmod` ネイティブ形式 + Modrinth / CurseForge JAR 向け `--compat-jar` |
| 非同期チャンク配信 + 事前圧縮チャンクフレームキャッシュ | 厳密バニラ既定の描画パス + 明示オプトインの拡張描画＆QoL | JVM 不要の段階的 NeoForge / Fabric 互換（`Create 6.0.10`、データ駆動パック） |
| 純 Rust 製 TTY TUI / `--cli`、`systemd` `sd_notify`、Docker | 初回起動時のハードウェア自動調整 + 任意 RAM 上限スライダー | JVM なし事前検査 `megu-mod-check` / [megu.megumin.tech/#checker](https://megu.megumin.tech/#checker) |
| 認証・DDoS 制限・unwrap 排除のパケット入口処理 | 公式ランチャー・PrismLauncher・Modrinth App の資産を再利用 | サンドボックス WASM 実行基盤（`megu-wasm-mod-runtime`）+ [`sdk/megu-mod-sdk`](sdk/megu-mod-sdk) |
| 可逆なバニラ Anvil ワールドのインポート / エクスポート | E2EE フレンド機能 &amp; `127.0.0.1:0` 隔離 LAN ホスト | データ駆動 Mod は `mods/` に置くだけ — Java 不要 |

## 実測パフォーマンス

`WARM=1 bash tools/load_compare.sh 20 0` — 同一シード・同一描画距離・同一移動スクリプトで **移動するプレイヤー** に 20 秒間負荷をかける実測テスト（Linux x86_64）。バニラ 1.21.1 `server.jar` 対 `megu` の比較です。

| 指標 | **Megu** | バニラ 1.21.1 | 差分 |
| :--- | ---: | ---: | ---: |
| CPU 時間 | **3.42 秒** | 5.39 秒 | **−37%** |
| 配信チャンクあたり CPU コスト | **20.60 ms/チャンク** | 32.87 ms/チャンク | **−37%** |
| メモリ（VmRSS） | **331 MiB** | 1,122 MiB | **−70%** |
| スレッド数 | **16** | 66 | **−76%** |

<sub>**配信チャンクあたり CPU コスト**は計測区間のサーバー総 CPU 時間を実際に配信できたチャンク数（ログイン＋移動ウィンドウ）で割った値です。双方同一条件: シード `0`、`level-type=minecraft:normal`、描画距離 `4` / シミュレーション距離 `5`、同一移動スクリプト、ネットワーク圧縮無効（`-1`）、`megu` 側はアンチチート無効（`MEGU_ANTICHEAT=off`）。アイドル時の `megu` は約 122 MiB です。正直な留意点: Megu は未実装サブシステムが残る Beta 版のため、差の一部は「より安く処理している」だけでなく「処理対象が少ない」ことにも由来します。</sub>

## クイックスタート

### プレイヤー向け

**[megu.megumin.tech/#downloads](https://megu.megumin.tech/#downloads)** または **[GitHub Releases](https://github.com/nekomario28/megu-mc/releases)** からインストーラまたはユニバーサルバンドルを取得します：

| プラットフォーム | インストーラ / クイックコマンド | ユニバーサルバンドル |
| :--- | :--- | :--- |
| **Windows (x64)** | [`megu-installer-windows-x64.exe`](https://github.com/nekomario28/megu-mc/releases/download/v0.1.0-beta.2/megu-installer-windows-x64.exe)（`gui` 引数で GUI 起動） | [`megu-windows-x64.zip`](https://github.com/nekomario28/megu-mc/releases/download/v0.1.0-beta.2/megu-windows-x64.zip) |
| **macOS (Apple Silicon + Intel)** | [`megu-installer-macos-universal`](https://github.com/nekomario28/megu-mc/releases/download/v0.1.0-beta.2/megu-installer-macos-universal) | [`megu-macos-universal.tar.gz`](https://github.com/nekomario28/megu-mc/releases/download/v0.1.0-beta.2/megu-macos-universal.tar.gz) |
| **Linux (x86_64, glibc)** | `curl -fsSL https://raw.githubusercontent.com/nekomario28/megu-mc/main/tools/install_linux.sh \| sh` または [`megu-installer-linux-x64`](https://github.com/nekomario28/megu-mc/releases/download/v0.1.0-beta.2/megu-installer-linux-x64) | [`megu-linux-x64.tar.gz`](https://github.com/nekomario28/megu-mc/releases/download/v0.1.0-beta.2/megu-linux-x64.tar.gz) |
| **Linux (ARM64, glibc)** | [`megu-installer-linux-arm64`](https://github.com/nekomario28/megu-mc/releases/download/v0.1.0-beta.2/megu-installer-linux-arm64) | [`megu-linux-arm64.tar.gz`](https://github.com/nekomario28/megu-mc/releases/download/v0.1.0-beta.2/megu-linux-arm64.tar.gz) |
| **Prism Launcher** | [`megu-prism-1.21.1.zip`](https://github.com/nekomario28/megu-mc/releases/download/v0.1.0-beta.2/megu-prism-1.21.1.zip)（または `megu-installer prism`） | 任意ブリッジ Mod: [`megu-integrated.jar`](https://github.com/nekomario28/megu-mc/releases/download/v0.1.0-beta.2/megu-integrated.jar) |

- 各ユニバーサルバンドルには `megu`（専用サーバー）・`megu-client-gpu`（ネイティブ GPU クライアント）・`megu-installer` の 3 バイナリを同梱しています。
- 初回起動時、`megu-client-gpu` は公式ランチャー / PrismLauncher / Modrinth App の既存 1.21.1 クライアント JAR を再利用するか、Mojang CDN から SHA-1 検証付きで取得します。**クリーンルーム:** 本リポジトリに Mojang のコードやアセットは一切含まれません。
- Java も `-Xmx` 調整も不要です。必要であれば **設定 → ビデオ** の RAM 上限スライダーをいつでも調整できます。
- 追加ターゲット（静的 `*-musl` Linux サーバー、動的 `*-musl` GPU クライアント、FreeBSD x86_64、Linux RISC-V 64、Windows ARM64）はオプトインのリリースレーンです。詳細は [対応プラットフォーム一覧](docs/PLATFORMS.md) を参照してください。

### サーバー管理者向け

```sh
./megu-installer server --dir ./megu-server
# ./megu-server/eula.txt を確認して eula=true に変更後、起動：
cd ./megu-server && ./megu                 # 既定ポート 25565
```

既存のバニラワールドは `--import-anvil` または `MEGU_ANVIL_WORLD_DIR` でいつでも取り込めます。

<details>
<summary><strong>展開前に Linux バンドルの SHA-256 を検証する手順（v0.1.0-beta.2）</strong></summary>

リリースには `SHA256SUMS.txt` および `SHA256SUMS-all.txt` が公開されます。対象アーカイブの行だけを取り出して `sha256sum -c` で検証します：

```sh
TAG=v0.1.0-beta.2
TARGET=linux-x64
ARCHIVE="megu-${TARGET}.tar.gz"
BASE="https://github.com/nekomario28/megu-mc/releases/download/${TAG}"
curl -fLO "${BASE}/${ARCHIVE}"
curl -fLO "${BASE}/SHA256SUMS-all.txt"
grep -F "  ${ARCHIVE}" SHA256SUMS-all.txt > SHA256SUMS.txt
test "$(wc -l < SHA256SUMS.txt)" -eq 1
sha256sum -c SHA256SUMS.txt
tar -xzf "${ARCHIVE}"
"./megu-${TAG}-${TARGET}/megu-installer" server --dir ./megu-server
```

</details>

## 検証済み機能のハイライト（v0.1.0-beta.2）

- **サーバー（`megu`）:**
  - Vanilla 1.21.1 プロトコル 767（既定ポート **25565**）: C2S Play パケット **58/58**、GameRule **51/51**、Brigadier コマンドルート **92/92**、エンチャント **42/42**、エフェクト **39/39**、バニラ燃料・死亡メッセージに対応。
  - 1.21.1 バイトコード基準の自動仕様ゲート 4 本（レッドストーン／流体／ポータル、エンティティ物理、戦闘／サバイバル、スポーン／村人）で継続検証。
  - 純 Rust 製 TTY 自動判定 TUI / `--cli`、`systemd` `sd_notify`、Hub（`/server`・`/hub`・`/world`）、Survival Moderator（`/megu mod`）、強化認証／DDoS 制限／入口 unwrap 排除、NeoForge / Fabric 設定ネゴシエーション。
- **ネイティブ GPU クライアント（`megu-client-gpu`）:**
  - 純 `wgpu`（Vulkan / DX12 / Metal）による **厳密バニラ既定の描画パス**、初回ハードウェア自動調整、キーボード／マウス／コンテナ／Mod 統合キーバインド、パーツ別照明のエンティティ・Mob・ブロックエンティティ、Mob の影、データ駆動ダイナミックライト、手持アイテム・防具の 3D エンチャントグリント（2D アイコンの光沢パスは今後対応）。
  - 初回音量はマスター 50% / 音楽 45%、`Loud Sound Limiter` の dB 表示付き。
  - Installed / `[+ Browse]` の Mod Menu（プロセス内 Soft Reload 対応）、Tier-2 `megu:gui_v1` Mod オーバーレイ、E2EE フレンド、隔離 `127.0.0.1:0` LAN ホスト、OS 言語・クリップボード・日本語 IME・4 行看板編集に対応。
- **明示オプトイン拡張（厳密なバニラ互換のためすべて既定 OFF）:**
  - **Seamless Portals**（Mods → 内蔵モジュール）: 最大深度 3 の再帰ポータル透過描画、End 到達コンフォートカーブ、片道ポータル亀裂閉鎖演出。
  - **Seamless QoL**（設定 → QoL）: 自動再接続、チャットスクロールロック、通知トースト、満腹度／隠し満腹度プレビュー、シュルカーボックス中身プレビュー、自動補充、周囲チェストへのクイックスタック。
  - **拡張光学＆ワールドルール:** 目に優しい光学プリセット（`comfort_exposure`、`indirect_light_bounce`、Snell 水面屈折、3 層半透明雲）、3D 方向性影光源ゲームプレイ（`directional_shadow_light` / `/megu shadowlight`）、チャンクローダー不要の O(1) 非ロード中追いつき（`lazy_catchup` / `/megu lazycatchup`）、自由形状ネザーポータル（`MEGU_CUSTOM_PORTAL_SHAPES=1`）。

> これらは実配線・テスト済みの機能範囲であり、全シードでの 100% バニラワールド生成・AI 互換や任意の Java Mixin 実行を保証するものではありません。運用上の制限は [運用ガイド](docs/operator-guide.md) を参照してください。

## アーキテクチャ

ルートサーバーに加え **14 の独立クレート** — Cargo ワークスペースは使わず、各 `Cargo.toml` が独立した真実のソースです。全体図は **[クレート構成](docs/architecture-crates.md)**・**[DESIGN.md](DESIGN.md)** を参照してください。

| クレート | 担当領域 |
| :--- | :--- |
| `megu`（ルート） | 専用サーバー — プロトコル 767 ゲームプレイ・tick エンジン・ワールド生成・セーブ |
| `megu-core` | 正規バージョン定数、`ResourceLocation`、Java 完全一致 RNG、バニラ数学関数 |
| `megu-proto` | プロトコル IR・パケットテーブル（767/777）、コーデック、`VCR1` 近接ボイスリレー、シームレスポータル数学 |
| `megu-state-store` | 64 シャードランタイムストア、`STV1` スナップショット、`1.21.1 ↔ 26.3` DataFixer、Anvil インスペクタ |
| `megu-server-files` | `server.properties`/eula/ops 永続化、`megu-installer`/`megu-init`/`megu-admin`、クレーム＆パーティ |
| `mod-adapter-core`・`create-adapter`・`mod-offload` | JVM 不要の Mod 分類、Mixin→Event リフティング、Create／軌道オフロード、工場＆戦闘カーネル |
| `megu-wasm-mod-runtime` | 燃料計測・プラグイン単位障害隔離＆ロールバックを備えた Tier-2 WebAssembly Mod ランタイム |
| `megu-kernel`・`megu-client-mesh`・`megu-client-ui` | プロトコル 767 カーネル、ボクセルメッシャー + `VFX1` エンジン、純 Rust クライアント UI |
| `megu-client`・`megu-client-gpu` | ヘッドレス / CLI クライアント、`winit` + `wgpu` ネイティブ GPU クライアント |
| `megu-mod-sdk` | 型付きビルダー、`.mmod` パッケージング、インメモリ Mod テストハーネス |

## ソースからのビルド

ビルドには **Rust `1.98.0`**（[rust-toolchain.toml](rust-toolchain.toml) 固定）と Python 3 が必要です：

```sh
python3 tools/dev_check.py
cargo build --locked --release
```

## ドキュメント一覧

| トピック | ガイド |
| :--- | :--- |
| サーバー導入・設定・管理コマンド・Docker | **[運用ガイド](docs/operator-guide.md)** · **[SECURITY_NOTES.md](SECURITY_NOTES.md)** |
| 対応 OS / アーキテクチャ＆追加リリースレーン | **[対応プラットフォーム一覧](docs/PLATFORMS.md)** |
| Modpack 事前検査・JAR 互換階層 | **[Mod 互換性ガイド](docs/mod-compatibility.md)** |
| `.mmod`・WGSL シェーダー・WASM Mod 制作 | **[Mod SDK ガイド](docs/mod-sdk-guide.md)** · **[Mod・シェーダー作者ガイド](docs/mod-author-guide.md)** · **[Rust/WASM Mod ガイド](docs/rust-native-mods.md)** · **[SDK 開発ガイド](sdk/AGENTS.md)** |
| ポート開放なしのフレンド招待（`FRL3` E2EE） | **[フレンドプレイと E2EE](docs/friend-play-e2ee.md)** |
| ローカルテスト階層・クレート構成・設計原則 | **[開発ガイド](docs/development.md)** · **[クレート構成](docs/architecture-crates.md)** · **[DESIGN.md](DESIGN.md)** |
| Vanilla 1.21.1 サバイバル互換チェックリスト | **[Vanilla パリティチェックリスト](docs/VANILLA_PARITY_CHECKLIST.md)** |

## コミュニティ・支援・ライセンス

- **質問・アイデア:** [GitHub Discussions](https://github.com/nekomario28/megu-mc/discussions) · **不具合報告（GitHub アカウント不要）:** [megu.megumin.tech/#report](https://megu.megumin.tech/#report)
- **コントリビュート:** [CONTRIBUTING.md](CONTRIBUTING.md) と [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md) を参照してください。全コミットに DCO 署名（`git commit -s`）が必要です。脆弱性の非公開報告は [SECURITY.md](SECURITY.md) を参照してください。
- **開発支援:** Megu は完全無料の OSS です。継続的な CI 維持・実機 GPU 検証の支援は **[GitHub Sponsors](https://github.com/sponsors/nekomario28)**、ホスティング事業者・法人提携は **[partners@megumin.tech](mailto:partners@megumin.tech)** まで。
- **ライセンス:** **[LGPL-3.0-or-later](LICENSE)**（付随 GPLv3 全文は [docs/COPYING.GPL](docs/COPYING.GPL)、詳細は [LICENSING.md](LICENSING.md)・[NOTICE](NOTICE)・[THIRD_PARTY.md](THIRD_PARTY.md)）。実行時に動的ロードされる外部 Mod JAR にコピーレフトは波及しません。

*Not an official Minecraft product. Not approved by or associated with Mojang or Microsoft. ([TRADEMARK.md](TRADEMARK.md))*
