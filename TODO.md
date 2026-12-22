# 作業キュー

現在の作業状態は[specs/README.md](specs/README.md)、次に進む順序と出口条件は[specs/ROADMAP.md](specs/ROADMAP.md)、目標と合格条件は[specs/PLAN.md](specs/PLAN.md)を参照してください。

このファイルに別のチェックリストや過去の測定値を複製しません。詳細な試行・失敗・数値は対応する `evidence/` に、設計判断は各specに記録します。最初の変更を始めるときは [CONTRIBUTING.md](CONTRIBUTING.md) と [開発ガイド](docs/development.md) を参照してください。過去のTODOログはGit履歴に残っていますが、現在状態の根拠には使いません。

以下は「次に何を着地させるか」のキューです。数値の正本は各監査ツールの出力と `evidence/` にあり、ここには転記しません。

## 出荷済み（`v0.1.0-beta.17` — 100% Vanilla 1.21.1 Survival & Creative ＋ バニラハードコード 0 表化 ＋ 実プレイ 13 欠陥修正）

- **Beta 17 — CI/リリース全緑化・バニラハードコード 0 表化・実プレイ 13 欠陥修正・大規模 Modpack 耐久**:
  - **CI & リリース修正**: [tools/native_launcher_qa.py](tools/native_launcher_qa.py) の相対パス absolutize（Linux x64/ARM64 ENOENT 解消）、[.github/workflows/release.yml](.github/workflows/release.yml) の Windows JDK 21 `cygpath`＋再検証、`ruff` 0 件化、[tests/structure_oracle_test.py](tests/structure_oracle_test.py) クリーンルーム対応、クリーンルーム Rust テスト 16 件修正＋`src/test_support.rs` の `$HOME` 隔離、全オフラインセルフテストの [tools/run_ci_gates.py](tools/run_ci_gates.py) 統合。
  - **バニラ由来ハードコードテーブル 0 表達成**: [tools/block_behaviour_facts.py](tools/block_behaviour_facts.py) v8 で残存 9 表すべて（`blocksMotion` / `shapeCheckBlock` / `overridesUpdateShape` / `randomizableContainer` / `legacyIronGolemFloorBlocked` / `basalt_columns_cannot_place_on` / `blackstone_replacements` / `boss_bar_colors` / `chat_formattings`）を JAR から抽出し Rust へ全面結線（`vanilla_tables` 2→0、`vanilla_registry_tables` 9→2［非バニラ独自表のみ］）。[audit/live_runtime_seam_baseline.json](audit/live_runtime_seam_baseline.json) も全 5 ルール 0 件化。
  - **実プレイ 13 欠陥修正**: 石切台リアルタイムレシピ同期、機織り機バナーパターンタグ同期＆4 列スクロール修正、作業台の偽ゴーストアイテム・ASCII/独自ラベル撤去、バニラ `GameRenderer.bobView` カメラ揺れ本配線、サバイバル 3D ペーパードール枠統一、Adventure 無限設置・ネザーポータル 1 GT バグ修正、旗 16 種・吊り看板 11 種の汎用 `breg()` 壁設置対応、近接攻撃での盾/弓/食事強制解除撤去、全次元 2 GT 落下予約統一、戦闘コードの数値アイテム ID 全撤去。
  - **Modpack 耐久 & 3 OS 実機 QA 基盤**: 12 Mod 複合（NeoForge＋Fabric Tier 0/1/2）4 クライアント耐久 E2E（[tests/modpack_soak_e2e.py](tests/modpack_soak_e2e.py)）と 3 OS 実機デスクトップ QA ランブック（[docs/DESKTOP_QA_CHECKLIST.md](docs/DESKTOP_QA_CHECKLIST.md)）を追加。
- **Beta 16 — 100% Vanilla 1.21.1 Survival & Creative 到達（Wave 0〜Wave 5）**:
  - Creative 13 タブ・Pick Block・Create New World・シングルプレイ Esc 一時停止、進捗 JSON 述語評価＆122 進捗 JAR フォールバック、レシピブック自動解放＋UI/ゴースト、統計全 9 カテゴリ＆`custom_stat` 全 75 種、スカルク 55 振動・レベルイベント 82 種・`SoundSource` 分離、チャット `ClickEvent`/`HoverEvent`/`insertion`、Tab 8×8 顔アイコン、独立 Resource Packs 画面、スポナー＆ストラクチャーブロック BER、物理オラクル tracked gaps 8→0、ライブ E2E（[tests/survival_creative_100_e2e.py](tests/survival_creative_100_e2e.py) 57/57・[tests/zero_setup_singleplayer_test.py](tests/zero_setup_singleplayer_test.py) 20/20・[tests/mod_compat_live_e2e.py](tests/mod_compat_live_e2e.py) 27/27）。
- **基盤出荷済み（`v0.1.0-beta.15` 以前から継続）**: ランチャー導入＆原子的アップグレード＆クロス OS 自動 QA（[tools/native_launcher_qa.py](tools/native_launcher_qa.py)）、11 strict ゲート＆フック/パケット網羅 gap 0、実 GPU 6 シーン視覚パリティ自動ゲート（[tools/visual_parity_ci_gate.py](tools/visual_parity_ci_gate.py)）、防具トリム・非 BMP Unifont・ホットパス割り当て削減。

## 次にやる（`v0.1.0-beta.17` 以降 → `0.1.0` stable）

1. **実機デスクトップ最終スモーク & コミュニティ QA** — [docs/DESKTOP_QA_CHECKLIST.md](docs/DESKTOP_QA_CHECKLIST.md) に沿った Windows 10/11（DX12/Vulkan）・macOS（Apple Silicon / Intel Metal）実機での GUI 起動・IME・オーディオ・ランチャー更新確認と、外部実 Modpack 長期プレイ。
2. **Megu 独自拡張（`0.1.0` stable 以降）** — [specs/ROADMAP.md](specs/ROADMAP.md) のゲームプレイ拡張（ミニゲーム・MCChat 分散ソーシャル）および Two-Target（26.x）追従。
