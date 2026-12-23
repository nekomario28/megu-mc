# Contributing / 貢献について

megu は Minecraft Java Edition 向けのクリーンルーム実装で、Rust サーバーと `wgpu` のみで描画するネイティブ GPU クライアントを開発しています。小さく検証できる変更を歓迎します。
このページは**作業の進め方**と**提出時の契約**を持ちます。環境・データ・テストの詳細は
[開発ガイド](docs/development.md)、現在の作業は [specs/README.md](specs/README.md)、
次の順序は [specs/ROADMAP.md](specs/ROADMAP.md) を参照してください。

対象範囲は Megu `v0.1.0-beta.19`（2026-12-23）、Minecraft `1.21.1`（Protocol 767）、
ライセンス `LGPL-3.0-or-later` です。このページのコマンドと数値はそのツリーの `main` で測ったものです。

## 最初の一歩

公開 `main` は `datapacks/vanilla/`、`assets/block_states_1211.json`、`config_packets.bin` を追跡しません。クローン後、vanilla データを生成せずに T0 の静的ゲートと各クレートのデータ不要の unit テストから始められます。

```sh
# 1. ツールチェーン (Rust 1.98.0, Python 3, Java 21) と入力データの確認
python3 tools/dev_check.py

# 2. CI の高速ゲート 111 本（公開時の衛生、ハードコード・安全性・プレイ阻害、文書リンク、バージョン等）
python3 tools/run_fast_gates.py

# 3. モジュール境界（depsgx が必要）、負債、clippy、来歴。来歴ゲートは単独でも実行可能
bash tools/layers_check.sh
bash tools/debt_ratchet.sh      # 上限超過で失敗（lock/rwlock unwrap 0・allow(dead_code) 10 を固定）
bash tools/clippy_ratchet.sh    # ルート＋14 クレートすべて 0 警告
python3 tools/provenance_check.py --strict-zero-gl

# 4. 変更対象クレートの unit テスト（例）。並列ビルドでメモリを圧迫する機械では
#    `tools/cargo_memsafe.sh` 経由で cargo を直列化する
cargo test --locked --manifest-path core/Cargo.toml
```

上の数値は `v0.1.0-beta.19`（2026-12-23）の `main` での実測です。手元で再実行して違う数が出たら、このページではなく手元のツリーを疑い、差分を issue に書いてください。

実サーバーへの接続や vanilla データを使う T2/T3 照合の前には、自分の 1.21.1 `server.jar` から `tools/vanilla_data/gen_vanilla_data.sh` でローカル生成してください。必要な引数と `--accept-eula` の意味は[開発ガイド §2.2](docs/development.md#22-生成器)を参照してください。

1. [specs/README.md](specs/README.md) で、いま何が未確認かを読む。
2. [specs/ROADMAP.md](specs/ROADMAP.md) で、次に閉じる出口を確認する。
3. [docs/development.md](docs/development.md) で、環境・データ・テストの段階を確認する。
4. 変更する owner（モジュール）を 1 つに絞る。`rg` でシンボルと呼び出し元を確認し、既存のテストを読む。
5. 実行したコマンドと exit、実行しなかった段階を控える。提出時にそのまま書く。

## モジュール分担（コンフリクト防止の目安）

大きな変更を並行して進める際は、以下の領域を目安にブランチを分けると競合を避けやすくなります：

- **Worldgen & Structure Parity**: `src/worldgen.rs`, `src/feature.rs`, `src/structure_*.rs`, `src/jigsaw_structures.rs`, `src/template_structures.rs`, `src/single_piece_structures.rs`, `src/end_city_mansion.rs`, `tools/structure_capture.py`
- **Mod 互換レイヤ & SDK**: `compat/neoforge-events/`, `compat/fabric-probe/`, `src/java_compat.rs`, `src/landing*.rs`, `tools/shimcheck.py`, `sdk/megu-mod-sdk/`
- **Runtime / Protocol 767 / Gameplay / Networking**: `src/main.rs`, `src/entity_*.rs`, `src/lighting.rs`, `src/paletted.rs`, `command/`, `tests/*_wire.py`
  - 新しいロジックは専用サブモジュールに切り出し、`src/main.rs` 側は最小限の配線に留めてください。
- **Native GPU Client**: `client-gpu/`, `client-port/`, `client-ui/`, `client-app/`, `client-kernel/`

意図しないローカル生成物や無関係なファイルを巻き込まないよう、`git add -A` ではなく対象パスを指定して stage してください。

## 変更の進め方

- **1変更1責務**。無関係な整形・改名・移動を混ぜない。
- **手書きテーブルや重複分岐を新たに増やさない**。バージョン定数・アイテム／コンポーネント表・ワイヤー契約・座標／スロット変換・共有物理・UI 幾何は [DESIGN.md](DESIGN.md) の原則（内側 Rust の型／単一所有 × 外側 Go の単純さ／メッセージ境界、単一生成・数式導出・密配列索引）に従い、既存の正本または `megu-core` / `megu-proto` の共有核へ寄せる。
- **バニラの内容表は artifact 経由で持つ**。per-block／per-item の behaviour は `tools/block_behaviour_facts.py`（v8。artifact の唯一の reader は `src/block_registry.rs`）、per-block の sound group と 23 個の `NoteBlockInstrument` は `tools/block_sound_facts.py`（v2。`src/datapack.rs` と `client-gpu/src/block_sound_facts.rs`）が固定 jar から生成し、追跡するのは digest だけの pin。手書きの一覧表を足すと `tools/hardcode_guard_audit.py` が落ちる。
- **実装とテストを同じ変更に入れる**。境界条件は、既存テストの隣に1ケース足す。
- **速い段階から確認する**。[開発ガイド](docs/development.md#4-テストの段階) のT0（生成データ・サーバー不要）→ T1（cargoのunit）→ T2（`tests/verify.sh`）の順。
- **緑の意味を広げない**。T0やT1の成功は、`tests/verify.sh` 全体・native照合・hosted CI・M2/M3の代用ではない。
- **数値が動かない変更を「効果なし」と読まない**。新しい経路が実行されたことを、カウンタ・trace・意図的な失敗のいずれかで先に示す（[DESIGN.md](DESIGN.md#比較の約束)）。
- **生成stageと入力順を変えない**。worldgenの比較は、seed・datapack・structures・source順・stageを固定して初めて成立する。

提出物には次を書いてください。

- 変更したowner（ファイル）と、なぜそこか。
- 実行したコマンド、exit、所要時間。実行していないコマンドは依存（jar、EULA、`depsgx`、時間）とともに「未実行」と書く。
- 追加・更新したテスト名と、そのテストが失敗しうることの確認（mutationや意図的な破壊）。
- 残る限界。fixture 1件の一致を全seedへ広げない。

## コミット

- コミットは必ず `git commit -s` で `Signed-off-by:` を付ける（[DCO 1.1](https://developercertificate.org/)）。
- AI支援ツールの attribution 行（`Generated with ...`、`Co-Authored-By: <agent>` など）を入れない。
- 生成データ・`*.jar`・`*.class`・マッピング・`world_overlay.bin`・秘密情報をコミットしない。
- マージ競合が発生した場合は、その場で解消するか `git merge --abort` で戻し、conflict marker を残さない。

## データと来歴

- **C2ME (`MIT`) や Lithium (`LGPL-3.0`) などの互換ライセンス実装との関係**:
  - `megu` 本体は `LGPL-3.0-or-later` で配布されるため、**C2ME (`MIT`)** や **Lithium (`LGPL-3.0`)**、**Brigadier (`MIT`)** などの `MIT` / `Apache-2.0` / `BSD` / `LGPL-2.1` / `LGPL-3.0` プロジェクトは `LGPL-3.0-or-later` と完全にライセンス互換です（LGPLv3 §2 により下流は GPLv3 としても利用できます）。
  - もし他プロジェクト（C2ME / Lithium 等）からアルゴリズムやコードを取り込む場合は、①クリーンルームで仕様から実装する、または②取り込む場合は必ず上流の著作権表示とライセンス（`MIT` / `LGPL-3.0` 等）を [THIRD_PARTY.md](THIRD_PARTY.md) と [NOTICE](NOTICE) に明記します。ファーストパーティのファイルには `MIT` / `Apache-2.0` / `BSD` / `LGPL` 互換のコードのみを入れてください。外部の `GPL-3.0-only` や `AGPL-3.0-only` のコードを直接コピーするとそのファイルが `LGPL-3.0-or-later` 単独で頒布できなくなるため、必要な場合は専用モジュール/クレート境界で分離します。
- Mojang由来のデータ（jar・マッピング・`datapacks/vanilla/`・`config_packets.bin`・javap出力・生成JSON）を**新たに追加しない**。
  必要なデータは手元のjarから [開発ガイド](docs/development.md#22-生成器) の手順で生成し、コミットしない。
- `--accept-eula` はMinecraft EULAへの同意です。自分が同意するときだけ使い、他人・CIの代わりに付けない。
- NeoForge／Fabric Loader／Mixinなどのjarとソースをコミットしない。`compat/*/dependencies.json` のURLとSHA-256で取得する。
- 旧 `assets/pblocks.json` / `assets/properties.json` および `resourcepack.zip` は削除済みで、`tools/provenance_check.py` で再混入を禁止しています。

## ライセンス

- **本体ライセンスおよび寄稿コード**: `LGPL-3.0-or-later`（[LICENSE](LICENSE)）。全ワークスペースの `Cargo.toml` の `license` フィールドも `LGPL-3.0-or-later` です。LGPLv3 が要求する GPLv3 付随文として [docs/COPYING.GPL](docs/COPYING.GPL) を同梱しています。
- LGPLv3 §2 により、下流の利用者は本ソフトウェアを GPLv3 の条件で利用・再配布できます。`MIT` / `Apache-2.0` / `BSD` / `LGPL-2.1` / `LGPL-3.0` のコード（C2ME、Lithium、NeoForge、Fabric など）と完全互換であり、実行時に動的ロードされる独立した外部 Mod JAR は派生物とみなさないためコピーレフトは波及しません。
- 自分が書いた、または `LGPL-3.0-or-later` でライセンスする権利のあるコードだけを提出してください。
- ライセンスの技術的整理は [LICENSING.md](LICENSING.md)、ファイルごとの出所は [THIRD_PARTY.md](THIRD_PARTY.md)。
- 秘密情報（`.env`、鍵、トークン）をコミットしない。見つけたら [SECURITY.md](SECURITY.md) へ。

## English summary

This page describes Megu `v0.1.0-beta.19` (2026-12-23) on Minecraft `1.21.1` (protocol 767); the counts and commands below are what that tree's `main` printed.

The project is distributed under `LGPL-3.0-or-later` ([LICENSE](LICENSE), with the GPLv3 text in [docs/COPYING.GPL](docs/COPYING.GPL) as the LGPLv3-required companion), and contributed code is provided under `LGPL-3.0-or-later`; LGPLv3 section 2 lets downstream users take the work under GPLv3. Commits must be signed off (`git commit -s`, DCO 1.1).
When referencing or adapting permissive or LGPL-3.0 projects (such as C2ME under MIT or Lithium under LGPL-3.0), record attribution in [THIRD_PARTY.md](THIRD_PARTY.md) and [NOTICE](NOTICE), and avoid mixing third-party `GPL-3.0-only` or `AGPL-3.0-only` code directly into first-party files so they remain distributable under `LGPL-3.0-or-later`. Follow the Rust-core / Go-shell design principles and single-source de-hardcoding rules in [DESIGN.md](DESIGN.md) rather than adding new handwritten lookup tables or duplicated branches. Vanilla content columns stay data-driven: `tools/block_behaviour_facts.py` (v8, read only by `src/block_registry.rs`), `tools/block_sound_facts.py` (v2, `src/datapack.rs` and `client-gpu/src/block_sound_facts.rs`) and the other `*_facts` extractors produce gitignored artifacts with tracked digest pins, and `tools/hardcode_guard_audit.py` fails a new handwritten table. Do not add Mojang-derived data, mappings, or third-party jars. On a clean clone of `main`, start with `python3 tools/dev_check.py`, the 111 fast gates in `python3 tools/run_fast_gates.py`, and the affected crate’s data-independent unit tests. The fast gates include `python3 tools/provenance_check.py --strict-zero-gl`; also run `bash tools/layers_check.sh` (requires `depsgx`), `bash tools/debt_ratchet.sh` (fails when a frozen count grows) and `bash tools/clippy_ratchet.sh` (root plus every top-level crate at zero warnings). On a machine where parallel Rust builds exhaust memory, serialize cargo through `bash tools/cargo_memsafe.sh`. Live server and vanilla-data parity tests need locally generated inputs: use `tools/vanilla_data/gen_vanilla_data.sh` with your own 1.21.1 server jar as described in the [development guide](docs/development.md).
