# 作業キュー

現在の作業状態は[specs/README.md](specs/README.md)、次に進む順序と出口条件は[specs/ROADMAP.md](specs/ROADMAP.md)、目標と合格条件は[specs/PLAN.md](specs/PLAN.md)を参照してください。

このファイルに別のチェックリストや過去の測定値を複製しません。詳細な試行・失敗・数値は対応する `evidence/` に、設計判断は各specに記録します。最初の変更を始めるときは [CONTRIBUTING.md](CONTRIBUTING.md) と [開発ガイド](docs/development.md) を参照してください。過去のTODOログはGit履歴に残っていますが、現在状態の根拠には使いません。

以下は「次に何を着地させるか」のキューです。数値の正本は各監査ツールの出力と `evidence/` にあり、ここには転記しません。

## 出荷済み（`v0.1.0-beta.18` — Vanilla 1.21.1 完全パリティ仕上げ ＋ Megu 独自機能の本配線＆無駄計算撤去 ＋ 全 CI/5 OS リリース全緑化）

- **Beta 18 — 視覚・プレイ最終パリティ、Megu 拡張の本配線＆フレーム最適化、レガシー整理**:
  - **ライブ 3D インベントリ・ペーパードール**: `InventoryPaperDollPass`（Vanilla `Lighting.setupForEntityInInventory` 準拠、フレーム毎割り当てゼロの grow-only ring buffer）により、サバイバル (`E`) とクリエイティブ・サバイバルタブの両方でプレイヤー本人のスキン・マント・防具・防具トリム・手持ちアイテム・カーソル追従 3D モデルを描画。
  - **作業台 UI ＆ 象徴エンティティ 3D パリティ**: 金床・エンチャント台・ビーコンの座標・スプライト・費用表示・ルーン文字列を Vanilla 1.21.1 バイトコード準拠へ刷新。クリーパー・ウィザー・アイアンゴーレム・クモ／洞窟グモ・ガスト・ブリーズ・ウォーデン・ボート／チェスト付きボート・トロッコ／スポナートロッコの 10 象徴シルエットを `ModelPart.Cube` ピクセル寸法で造形。
  - **サーバー挙動・保護・マルチ次元配線**: 壁掛け旗・壁掛け看板・壁掛け吊り看板の `canSurvive` / `updateShape` 連鎖ドロップ、`dispatch_damage_pre` の多次元化、土地保護（Claims）の乗り物境界（`step_live_vehicle`）およびメイス／ウィンドバースト吹き飛ばし（`wind_burst_apply`）へのライブ結線。
  - **Megu 拡張の連動＆無駄計算・レガシー整理**: 手持ち地図／額縁地図の毎フレーム再ステージング、外部シェーダーパック失敗時のバニラ維持＋画面通知 (`take_notice`)、統合サーバー稼働中の `shadowlight` / `lazycatchup` 即時反映、HUD エフェクト文字列メモ化、ネームタグ投影前 top-32 絞り込み、空パス uniform 書き込みスキップ、旧デッドコード回避シム撤去・`specs/client-1211-parity-manifest.json` 266/266 `WIRED_LIVE` 同期。
  - **全 CI / 5 プラットフォーム・リリース緑化**: Windows `\\?\` パス正規化（[tools/native_launcher_qa.py](tools/native_launcher_qa.py)）、クリーンルーム `scoreboard_criteria` テスト（[src/world_mechanisms.rs](src/world_mechanisms.rs)）、クリーンルーム `vanilla_mechanics_coverage_audit.py` データ駆動エンチャント判定。
- **Beta 17 — CI/リリース基盤・バニラハードコード 0 表化・実プレイ 13 欠陥修正・大規模 Modpack 耐久**:
  - [tools/block_behaviour_facts.py](tools/block_behaviour_facts.py) v8 でバニラ由来ハードコードテーブルを 0 表化、`live_runtime_seam_audit` 全 5 ルール 0 件、石切台・機織り機・作業台・カメラ揺れ・Adventure・壁掛け旗／吊り看板・戦闘 ID 撤去、12 Mod 4 クライアント耐久 E2E（[tests/modpack_soak_e2e.py](tests/modpack_soak_e2e.py)）＆3 OS デスクトップ QA ランブック（[docs/DESKTOP_QA_CHECKLIST.md](docs/DESKTOP_QA_CHECKLIST.md)）。
- **Beta 16 — 100% Vanilla 1.21.1 Survival & Creative 到達（Wave 0〜Wave 5）**:
  - Creative 13 タブ・Pick Block・Create New World・シングルプレイ Esc 一時停止、進捗 JSON 述語評価＆122 進捗 JAR フォールバック、レシピブック自動解放＋UI/ゴースト、統計全 9 カテゴリ＆`custom_stat` 全 75 種、スカルク 55 振動・レベルイベント 82 種・`SoundSource` 分離、チャット `ClickEvent`/`HoverEvent`/`insertion`、Tab 8×8 顔アイコン、独立 Resource Packs 画面、スポナー＆ストラクチャーブロック BER、物理オラクル tracked gaps 8→0、ライブ E2E（[tests/survival_creative_100_e2e.py](tests/survival_creative_100_e2e.py) 57/57・[tests/zero_setup_singleplayer_test.py](tests/zero_setup_singleplayer_test.py) 20/20・[tests/mod_compat_live_e2e.py](tests/mod_compat_live_e2e.py) 27/27）。
- **基盤出荷済み（`v0.1.0-beta.15` 以前から継続）**: ランチャー導入＆原子的アップグレード＆クロス OS 自動 QA（[tools/native_launcher_qa.py](tools/native_launcher_qa.py)）、11 strict ゲート＆フック/パケット網羅 gap 0、実 GPU 6 シーン視覚パリティ自動ゲート（[tools/visual_parity_ci_gate.py](tools/visual_parity_ci_gate.py)）、防具トリム・非 BMP Unifont・ホットパス割り当て削減。

## 次にやる（`v0.1.0-beta.18` 以降 → `0.1.0` stable）

1. **実機デスクトップ最終スモーク & コミュニティ QA** — [docs/DESKTOP_QA_CHECKLIST.md](docs/DESKTOP_QA_CHECKLIST.md) に沿った Windows 10/11（DX12/Vulkan）・macOS（Apple Silicon / Intel Metal）実機での GUI 起動・IME・オーディオ・ランチャー更新確認と、外部実 Modpack 長期プレイ。
2. **Claims クライアント GUI 双方向配線（`megu:claims_v1`）** — `proto` へのチャンク主張コーデック昇格＋`ClaimsUiState` ライブ同期・マップキー割り当て。
3. **Megu 独自拡張（`0.1.0` stable 以降）** — [specs/ROADMAP.md](specs/ROADMAP.md) のゲームプレイ拡張（ミニゲーム・MCChat 分散ソーシャル）および Two-Target（26.x）追従。
