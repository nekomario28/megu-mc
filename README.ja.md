<div align="center">
  <img src="website/logo.svg" width="96" height="96" alt="Megu ロゴ">
  <h1>Megu</h1>
  <p><strong>Minecraft: Java Edition 1.21.1 向け クリーンルーム Rust サーバー＆ネイティブ GPU クライアント — JVM ゼロ・OpenGL ゼロ。</strong></p>
  <p>
    <a href="https://github.com/nekomario28/megu-mc/releases"><img src="https://img.shields.io/github/v/release/nekomario28/megu-mc?include_prereleases&style=flat-square&label=release&color=e05d44" alt="Latest Release"></a>
    <a href="https://github.com/nekomario28/megu-mc/actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/nekomario28/megu-mc/ci.yml?style=flat-square&label=CI" alt="CI"></a>
    <a href="https://megu.megumin.tech/"><img src="https://img.shields.io/badge/minecraft-1.21.1-2ea44f?style=flat-square" alt="Minecraft 1.21.1"></a>
    <a href="LICENSE"><img src="https://img.shields.io/badge/license-LGPL--3.0--or--later-blue?style=flat-square" alt="License: LGPL-3.0-or-later"></a>
  </p>
  <p>
    <a href="README.md"><strong>English</strong></a> · <strong>日本語</strong> · <a href="https://megu.megumin.tech/"><strong>公式サイト</strong></a> · <a href="https://github.com/nekomario28/megu-mc/releases"><strong>ダウンロード</strong></a> · <a href="docs/operator-guide.md"><strong>ドキュメント</strong></a> · <a href="https://github.com/nekomario28/megu-mc/discussions"><strong>Discussions</strong></a>
  </p>
</div>

---

Megu は、**Minecraft: Java Edition 1.21.1** のオープンソース・クリーンルーム再実装です。専用サーバー（`megu`）と純 `wgpu` ネイティブ GPU クライアント（`megu-client-gpu`）を Rust で構築し、低 CPU / 省メモリ・高速起動・JVM / OpenGL 依存ゼロを実現しています。

> **Beta（`v0.1.0-beta.19`）** — 現在動作する範囲：**Vanilla 1.21.1 のサバイバル＆クリエイティブ完全プレイ**、**全範囲ワールド生成パリティ**（6 つの符号付きシード × 3 次元 × 到達可能 63 バイオーム × 34 構造物で **85,065,728 / 85,065,728 セル、ブロック差 0・ブロックエンティティ差 0**）、GPU 遠景 LOD を含む純 Vulkan / DX12 / Metal 描画、データ駆動／段階的 Mod。開発進行中：任意の Java Mixin 実行、第三者実 Modpack の長時間 QA（[ロードマップ](specs/ROADMAP.md) · [運用ガイド](docs/operator-guide.md)）。

## 主な特長

- **専用サーバー（`megu`）**: バニラ 1.21.1 プロトコル 767（既定ポート `25565`）、非同期チャンク配信、Aeronautics などの物理系 Mod に配慮した既定値のアンチチート、強化認証・DDoS 制限、可逆な Anvil ワールドのインポート／エクスポート、TTY TUI / `--cli`、`systemd` `sd_notify`、Docker に対応。
- **ネイティブ GPU クライアント（`megu-client-gpu`）**: 純 `wgpu`（Vulkan / DX12 / Metal）による **Pure Vanilla** 既定パス（ポストプロセス負荷ゼロ）、ライブな Vanilla **`Graphics: Fast / Fancy / Fabulous!`**（`options.txt` `graphicsMode:` 永続化）、**GPU 遠景 LOD**（オプトイン `LodMode`・状態ごとの Vanilla マップ色・`Off` 時は計算ゼロ）、明示オプトインの **Rich** 描画・オーディオ切替、初回ハードウェア自動調整、任意 RAM 上限スライダー、E2EE フレンド、隔離 `127.0.0.1` LAN ホストを搭載。公式ランチャー・PrismLauncher・Modrinth App の 1.21.1 JAR を再利用（未導入時は Mojang CDN から SHA-1 検証付きで取得。本リポジトリに Mojang 資産は含みません）。
- **データ駆動の Vanilla オーディオ**: データパック／JAR のバイオーム BGM と `#minecraft:plays_underwater_music`、洞窟の環境音（mood）、水中ループ／追加音、雨の環境音、そして全 23 種の Vanilla `NoteBlockInstrument` 音（モブヘッドの `imitate.*` を含む）を実 `SoundSource` バスで再生。初回起動時は純 Vanilla のユニティゲイン（`master: 100`・`music: 100`・`Loud Sound Limiter` は `100%` で OFF）。
- **オプトイン拡張（すべて既定 OFF）**: **Immersive / Seamless Portals**（再帰透過ポータル描画）、QoL 機能（自動再接続、シュルカー中身プレビュー、クイックスタック、満腹度プレビュー）、拡張ライティング＆ワールドルール、**`VCR1` 近接ボイス**（追加依存ゼロ：`MEGU_VOICE_*` で有効化する埋め込み UDP リレー（既定 OFF・ループバック既定・セッション秘密鍵を `megu:voice_v1` / `VCFG` で配布）と、IMA-ADPCM 48 kHz フレーム・OS マイク取り込み・Settings → Audio トグル・`KeyV` 押して話す／`KeyN` ミュートを備えたクライアントコア）。
- **Mod・ネイティブ SDK**: データ駆動 Mod は `mods/` に置くだけで Java 不要。JVM なしの段階的 NeoForge / Fabric 互換（`--compat-jar`、Create オフロード、`megu-mod-check` / [megu.megumin.tech/#checker](https://megu.megumin.tech/#checker) による事前検査）、および [`sdk/megu-mod-sdk`](sdk/megu-mod-sdk) によるネイティブ `.mmod` / サンドボックス WASM Mod に対応。

## 実測パフォーマンス

`WARM=1 bash tools/load_compare.sh 20 0` — 移動するプレイヤーへの 20 秒負荷テスト（Linux x86_64、バニラ 1.21.1 `server.jar` 対 `megu`）：

| 指標 | **Megu** | バニラ 1.21.1 | 差分 |
| :--- | ---: | ---: | ---: |
| CPU 時間 | **3.42 秒** | 5.39 秒 | **−37%** |
| 配信チャンクあたり CPU | **20.60 ms/チャンク** | 32.87 ms/チャンク | **−37%** |
| メモリ（VmRSS） | **331 MiB** | 1,122 MiB | **−70%** |
| スレッド数 | **16** | 66 | **−76%** |

<sub>同一シード（`0`）、`level-type=minecraft:normal`、描画距離 `4` / シミュレーション距離 `5`、同一移動スクリプト、圧縮 `-1`、`MEGU_ANTICHEAT=off`。アイドル時の `megu` は約 122 MiB。未実装サブシステムが残る Beta 版のため、差の一部は処理対象が少ないことにも由来します。</sub>

## クイックスタート

### ダウンロード

インストーラとユニバーサルバンドル（`megu`・`megu-client-gpu`・`megu-installer`）は **[megu.megumin.tech/#downloads](https://megu.megumin.tech/#downloads)** と **[GitHub Releases](https://github.com/nekomario28/megu-mc/releases)** で `SHA256SUMS.txt` とともに公開しています：

インストーラまたはワンライナーを実行すると、Minecraft ランチャーに **`Megu (1.21.1)`** がバージョンとして登録されます。あとはそれを選んで Play するだけです（Java・Python その他の導入は不要）。

| プラットフォーム | インストーラ / コマンド | ユニバーサルバンドル |
| :--- | :--- | :--- |
| **Windows (x64)** | [`megu-installer-windows-x64.exe`](https://github.com/nekomario28/megu-mc/releases/download/v0.1.0-beta.19/megu-installer-windows-x64.exe) · `irm https://raw.githubusercontent.com/nekomario28/megu-mc/main/tools/install_windows.ps1 \| iex` | [`megu-windows-x64.zip`](https://github.com/nekomario28/megu-mc/releases/download/v0.1.0-beta.19/megu-windows-x64.zip) |
| **macOS (Universal)** | [`megu-installer-macos-universal`](https://github.com/nekomario28/megu-mc/releases/download/v0.1.0-beta.19/megu-installer-macos-universal) · `curl -fsSL https://raw.githubusercontent.com/nekomario28/megu-mc/main/tools/install_macos.sh \| sh` | [`megu-macos-universal.tar.gz`](https://github.com/nekomario28/megu-mc/releases/download/v0.1.0-beta.19/megu-macos-universal.tar.gz) |
| **Linux (x64, glibc)** | [`megu-installer-linux-x64`](https://github.com/nekomario28/megu-mc/releases/download/v0.1.0-beta.19/megu-installer-linux-x64) · `curl -fsSL https://raw.githubusercontent.com/nekomario28/megu-mc/main/tools/install_linux.sh \| sh` | [`megu-linux-x64.tar.gz`](https://github.com/nekomario28/megu-mc/releases/download/v0.1.0-beta.19/megu-linux-x64.tar.gz) |
| **Linux (ARM64, glibc)** | [`megu-installer-linux-arm64`](https://github.com/nekomario28/megu-mc/releases/download/v0.1.0-beta.19/megu-installer-linux-arm64) | [`megu-linux-arm64.tar.gz`](https://github.com/nekomario28/megu-mc/releases/download/v0.1.0-beta.19/megu-linux-arm64.tar.gz) |
| **Prism Launcher** | [`megu-prism-1.21.1.zip`](https://github.com/nekomario28/megu-mc/releases/download/v0.1.0-beta.19/megu-prism-1.21.1.zip) | ブリッジ Mod: [`megu-integrated.jar`](https://github.com/nekomario28/megu-mc/releases/download/v0.1.0-beta.19/megu-integrated.jar) |

追加ターゲット（`musl`・FreeBSD・RISC-V 64・Windows ARM64）は [対応プラットフォーム一覧](docs/PLATFORMS.md) を参照してください。実行前に `SHA256SUMS-all.txt` でアーカイブを検証できます：

```sh
TAG=v0.1.0-beta.19; TARGET=linux-x64; ARCHIVE="megu-${TARGET}.tar.gz"
curl -fsSLO "https://github.com/nekomario28/megu-mc/releases/download/${TAG}/${ARCHIVE}"
curl -fsSLO "https://github.com/nekomario28/megu-mc/releases/download/${TAG}/SHA256SUMS-all.txt"
grep "  ${ARCHIVE}$" SHA256SUMS-all.txt | sha256sum -c - && tar -xzf "${ARCHIVE}" && "./megu-${TAG}-${TARGET}/megu-installer"
```

### サーバー起動

```sh
./megu-installer server --dir ./megu-server
# ./megu-server/eula.txt を確認して eula=true に変更後、起動：
cd ./megu-server && ./megu   # 既定ポート 25565
```

既存のバニラワールドは `--import-anvil` または `MEGU_ANVIL_WORLD_DIR` で取り込めます。

### ソースからのビルド

**Rust `1.98.0`**（[rust-toolchain.toml](rust-toolchain.toml) 固定）と Python 3 が必要です：

```sh
python3 tools/dev_check.py
cargo build --locked --release                                        # 専用サーバー (megu)
cargo build --locked --release --manifest-path client-gpu/Cargo.toml  # ネイティブ GPU クライアント
```

## ドキュメント

| トピック | ガイド |
| :--- | :--- |
| サーバー導入・設定・コマンド・Docker | **[運用ガイド](docs/operator-guide.md)** · **[SECURITY_NOTES.md](SECURITY_NOTES.md)** |
| 対応 OS / アーキテクチャ | **[対応プラットフォーム一覧](docs/PLATFORMS.md)** |
| Modpack 事前検査・JAR 互換 | **[Mod 互換性ガイド](docs/mod-compatibility.md)** |
| `.mmod`・WGSL シェーダー・WASM Mod 制作 | **[Mod SDK ガイド](docs/mod-sdk-guide.md)** · **[Mod 作者ガイド](docs/mod-author-guide.md)** · **[Rust/WASM Mod](docs/rust-native-mods.md)** |
| ポート開放なしのフレンド招待 | **[フレンドプレイと E2EE](docs/friend-play-e2ee.md)** |
| クレート構成・設計原則・開発手順 | **[開発ガイド](docs/development.md)** · **[クレート構成](docs/architecture-crates.md)** · **[DESIGN.md](DESIGN.md)** |
| Vanilla 1.21.1 サバイバル互換状況 | **[Vanilla パリティチェックリスト](docs/VANILLA_PARITY_CHECKLIST.md)** |

## コミュニティ・ライセンス

- **議論・不具合報告:** [GitHub Discussions](https://github.com/nekomario28/megu-mc/discussions) · [不具合報告フォーム](https://megu.megumin.tech/#report)（GitHub アカウント不要）
- **コントリビュート:** [CONTRIBUTING.md](CONTRIBUTING.md) と [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md) を参照してください。全コミットに DCO 署名（`git commit -s`）が必要です。脆弱性は [SECURITY.md](SECURITY.md) から非公開報告してください。
- **支援:** 完全無料の OSS です。CI 維持・実機検証の支援は **[GitHub Sponsors](https://github.com/sponsors/nekomario28)**、法人提携は **[partners@megumin.tech](mailto:partners@megumin.tech)** まで。
- **ライセンス:** **[LGPL-3.0-or-later](LICENSE)**（付随 GPLv3 全文は [docs/COPYING.GPL](docs/COPYING.GPL)、詳細は [LICENSING.md](LICENSING.md)・[NOTICE](NOTICE)・[THIRD_PARTY.md](THIRD_PARTY.md)）。実行時にロードされる外部 Mod JAR はそれぞれのライセンスに従います。

*Not an official Minecraft product. Not approved by or associated with Mojang or Microsoft. ([TRADEMARK.md](TRADEMARK.md))*
