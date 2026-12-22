# 作業キュー

現在の作業状態は[specs/README.md](specs/README.md)、次に進む順序と出口条件は[specs/ROADMAP.md](specs/ROADMAP.md)、目標と合格条件は[specs/PLAN.md](specs/PLAN.md)を参照してください。

このファイルに別のチェックリストや過去の測定値を複製しません。詳細な試行・失敗・数値は対応する `evidence/` に、設計判断は各specに記録します。最初の変更を始めるときは [CONTRIBUTING.md](CONTRIBUTING.md) と [開発ガイド](docs/development.md) を参照してください。過去のTODOログはGit履歴に残っていますが、現在状態の根拠には使いません。

以下は「次に何を着地させるか」のキューです。数値の正本は各監査ツールの出力と `evidence/` にあり、ここには転記しません。

## 出荷済み（`v0.1.0-beta.16` — 100% Vanilla 1.21.1 Survival & Creative 到達）

- **Wave 0 — 全 CI 100% グリーン化 & Clippy ゼロ警告**: [.github/workflows/release.yml](.github/workflows/release.yml) の JDK 21 優先検出とフォールバック、[tests/gate_scripts.py](tests/gate_scripts.py) の `vanilla_mechanics_audit_cases` 同期、全ワークスペース（`megu`, `client-gpu`, `client-port`, `client-ui`, `client-app`, `proto`）の `clippy --all-targets -- -D warnings` 0 警告を達成。
- **Wave 1 — Creative Mode 100% パリティ・Create New World・シングルプレイ一時停止**: [client-ui/src/creative_screen.rs](client-ui/src/creative_screen.rs) の全 13 タブ（Spawn Eggs / Operator Utilities 追加）・分類済みカタログ＆実アイテムアイコン・右/中クリッククローン/ドラッグ/Shift/ゴミ箱・本物の Survival Inventory タブ、Pick Block（非同名ブロック・エンティティ・クリエイティブ `0x32` 生成・Ctrl+中クリック NBT `0x01`）、Create New World の World タブ（World Type / Structures / Bonus Chest / Allow Commands）貫通、Adventure 攻撃修正、クリエイティブ環境状態分離（炎上/凍結しつつ無敵）、`minecraft:light` レベル設置＆サイクル、シングルプレイ限定 Esc ワールド一時停止（`__megu_sp_pause`）を実装。
- **Wave 2 — Survival 進行ループ 100% パリティ**: [src/commands_core.rs](src/commands_core.rs) の進捗 JSON `conditions` 述語評価＆全トリガー扇出（122 進捗を JAR フォールバック含め取得可能化）、[client-ui/src/container_screen.rs](client-ui/src/container_screen.rs) / [src/recipes_and_stats.rs](src/recipes_and_stats.rs) のレシピブック自動解放＋カテゴリタブ＋UI/ゴースト表示、全 9 統計カテゴリ＋[proto/src/data_v767.rs](proto/src/data_v767.rs) の `minecraft:custom_stat` 全 75 種抽出、スカルク全 55 振動・レベルイベント 82 種・`SoundSource` カテゴリ分離を実装。
- **Wave 3 — クライアント UX・UI・BER 仕上げ**: チャット `ClickEvent`（`open_url` 安全ゲート / `run_command` / `suggest_command` / `copy_to_clipboard`）・`HoverEvent`・Shift+クリック `insertion`、Tab リスト 8×8 プレイヤーヘッド＆20 行マルチカラム、[client-ui/src/resource_packs_screen.rs](client-ui/src/resource_packs_screen.rs) の独立バニラ Resource Packs 画面（2 列・優先順変更・非同期スキャン・`options.txt` 反映・インプロセスリロード）、スポナー回転ミニ Mob＆ストラクチャーブロック枠線 BER（[client-port/src/ber_instancing.rs](client-port/src/ber_instancing.rs)）を実装。
- **Wave 4 — 中長期負債ゼロ化**: [tools/entity_physics_oracle.py](tools/entity_physics_oracle.py) の全 8 tracked gaps を **0** へ解消（31 pinned facts, 0 tracked gaps — 24 Mob `setPathfindingMalus`＋ウサギ/スライム/マグマキューブ/スニッファー/キツネ/ヤギ/カエル跳躍）、[tools/block_behaviour_facts.py](tools/block_behaviour_facts.py) v7 抽出＆[src/block_registry.rs](src/block_registry.rs)・[src/main.rs](src/main.rs)・[src/worldgen.rs](src/worldgen.rs)（`BIOME64` データ駆動化・ゼロ依存気候ツリー合成）・[src/template_structures.rs](src/template_structures.rs) へ移行して [audit/hardcode_guard_baseline.json](audit/hardcode_guard_baseline.json) を極小化。
- **Wave 5 — ライブ完全通貫 E2E**: [tests/survival_creative_100_e2e.py](tests/survival_creative_100_e2e.py)（57/57 実機 PASS + 42/42 `--self-test` PASS）と [tests/zero_setup_singleplayer_test.py](tests/zero_setup_singleplayer_test.py)（20/20 実機 PASS）で、Join・サバイバルクラフト/進捗/レシピブック/統計・クリエイティブ・シングルプレイ一時停止・再起動永続化を Protocol 767 実通信で証明。
- **基盤出荷済み（`v0.1.0-beta.15` 以前から継続）**: ランチャー導入＆原子的アップグレード＆クロス OS 自動 QA（[tools/native_launcher_qa.py](tools/native_launcher_qa.py)）、11 strict ゲート＆フック/パケット網羅 gap 0、実 GPU 6 シーン視覚パリティ自動ゲート（[tools/visual_parity_ci_gate.py](tools/visual_parity_ci_gate.py)）、Mod 互換ライブ E2E（[tests/mod_compat_live_e2e.py](tests/mod_compat_live_e2e.py)）、防具トリム・非 BMP Unifont・ホットパス割り当て削減。

## 次にやる（`v0.1.0-beta.16` 以降 → `0.1.0` stable）

1. **実機デスクトップ最終スモーク & コミュニティ QA** — Windows 10/11（DX12/Vulkan）および macOS（Apple Silicon / Intel Metal）実機での GUI 起動・IME・オーディオ・ランチャー更新の長期確認と、外部大規模 NeoForge / Fabric modpack での実地テスト。
2. **残存バイトコード専用表のオラクル抽出化（任意 DEBT 追撃）** — [audit/hardcode_guard_baseline.json](audit/hardcode_guard_baseline.json) に明示 debt マーカー付きで残る構造的 10 表（`blocksMotion` / `overridesUpdateShape` / `BlackstoneReplaceProcessor` / `BasaltColumnsFeature` 等）をオラクル列へ昇格。
3. **Megu 独自拡張（`0.1.0` stable 以降）** — [specs/ROADMAP.md](specs/ROADMAP.md) のゲームプレイ拡張（ミニゲーム・MCChat 分散ソーシャル）および Two-Target（26.x）追従。
