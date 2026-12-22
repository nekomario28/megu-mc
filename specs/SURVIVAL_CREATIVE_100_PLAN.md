# 100% Vanilla 1.21.1 Survival & Creative 完全プレイ可能化 実行計画

状態: **全 Wave（Wave 0〜Wave 5）実装・検証完了**（`v0.1.0-beta.16` にて出荷）。
基準時点: `v0.1.0-beta.15`（`bea45ca19` / CI 修正 `14c74f34b`）→ 完了時点: `0254245e5`（`v0.1.0-beta.16`）。
本計画は、2 本のコード実測監査（サーバー側・クライアント側の全ライブ経路インデックス）と現行の負債台帳（`audit/hardcode_guard_baseline.json`・`tools/entity_physics_oracle.py`・`clippy ratchet`）に基づき、**Minecraft: Java Edition 1.21.1 のサバイバルおよびクリエイティブをシングルプレイ・マルチプレイの両方で 100% 同一に遊べる状態**へ到達するための波別実行計画を定める。

数値・検証の正本は各監査ツールと [VANILLA_PARITY_CHECKLIST.md](../docs/VANILLA_PARITY_CHECKLIST.md) に置き、本計画では **何を・どの所有モジュールで・どの順序と出口条件で閉じるか** のみを固定する。

---

## 設計原則（[AGENTS.md](../AGENTS.md) 準拠）

- **データ駆動パリティ**: ブロック・アイテム・エンティティ・サウンド・malus・進捗・レシピ・統計の事実は 1.21.1 JAR / datapack / extractor artifact から読み込み、手書きハードコード表を増やさない。
- **構造的所有者の修正**: 下流の対症パッチではなく上流の所有抽象（例: クリエイティブ画面は `ContainerScreenState` と同等のクリックモデル、進捗/統計/レシピブックは単一のゲームプレイイベント扇出、スカルク/レベルイベントは既存 artifact 駆動）で閉じる。
- **並列レーン規律**: 委譲レーンはファイル境界を厳密に分離し、Cargo を一切呼ばずコード＋テストを仕上げる。ビルド・clippy・実 Vulkan 描画・ライブ E2E 検証は中央で波ごとに一括シリアル実行する。

---

## Wave 0 — 全 CI 100% グリーン化（最優先土台）

- **リリース CI クロス OS ランチャー QA の JDK 21 判定** ([.github/workflows/release.yml](../.github/workflows/release.yml)): `ubuntu-22.04` の既定 JDK 17 で `javac --release 21` が失敗する問題を、`JAVA_HOME_21_*` 優先検出＋非 21 環境での `--write-synthetic-jar` フォールバックで解消する。
- **`gate_scripts.py` の `vanilla_mechanics_audit_cases` 同期** ([tests/gate_scripts.py](../tests/gate_scripts.py)): `vanilla_mechanics_coverage_audit.py` の `MIN_SCANNED_FLOOR` を緩めず、合成フィクスチャ側が下限件数を満たすよう更新する。
- **全ワークスペース `clippy ratchet` = 0 警告**: `src/`・`client-gpu/`・`client-ui/` に残る全 clippy 警告を解消し、`Rust regression checks` を 100% PASS に戻す。

**出口条件**: `tools/clippy_ratchet.py` 全クレート 0 警告、`tests/gate_scripts.py` 全 PASS、`tests/release_workflow_test.py` PASS、`ruff` / `shellcheck` 0 警告。

---

## Wave 1 — Creative Mode 100% パリティ & ワールド新規作成 / シングル一時停止

4 並列レーン（ファイル衝突ゼロ）でクリエイティブ操作とシングルプレイ基本 UX の P0 を全閉鎖する。

1. **Lane 1A — クリエイティブ画面の完全バニラ化** ([client-ui/src/creative_screen.rs](../client-ui/src/creative_screen.rs), [client-ui/src/vanilla_metrics.rs](../client-ui/src/vanilla_metrics.rs)):
   - 不足タブ 2 種（**Spawn Eggs**・**Operator Utilities**）を追加し Vanilla 1.21.1 全 13 タブを揃える。
   - スロット描画で `minecraft:` 名前空間を保持し、1 文字フォールバックではなく実アイテムアイコン＋ローカライズ表示名＋ホバーツールチップ＋カーソル追従スタックを描画する。
   - 左クリック限定モデルを廃止し、右クリック・**中クリッククローン**・ドラッグ分配・Shift クリック移動＆ゴミ箱全消去・パネル外ドロップ・スクロールバーつまみドラッグ・テクスチャ経路での検索ヒントを実装する。
   - **Survival Inventory タブ**を本物の装備・オフハンド・27 インベントリ・9 ホットバー・回転プレイヤーモデル＋ゴミ箱構成にし、スロット `5..=45` を `SetCreativeModeSlot` へ同期する。
2. **Lane 1B — クリエイティブカタログ配線・Pick Block・ワールド作成・アドベンチャー修正** ([client-gpu/src/window.rs](../client-gpu/src/window.rs), [client-gpu/src/live_session.rs](../client-gpu/src/live_session.rs), [client-ui/src/state.rs](../client-ui/src/state.rs), [client-app/src/cli.rs](../client-app/src/cli.rs), [client-app/src/integrated.rs](../client-app/src/integrated.rs)):
   - `window.rs` のフラットな旧 `set_items` を撤去し、分類済み `CreativeCatalog`・`creative_count()`・`localized_item_stack` を接続する。
   - **Pick Block（中クリック / Ctrl+中クリック）** を `getCloneItemStack` 相当（作物/植木鉢/スポナー/ワックス等の非同名ブロック、ブロックエンティティ NBT `0x01` 取得）、エンティティピック（スポーンエッグ/絵画/ボート/トロッコ/額縁/防具立て）、クリエイティブ時の `SetCreativeModeSlot` (`0x32`) スワップ＆新規生成へ統一する。
   - **Create New World** に `allow_commands` の統合サーバー貫通、World Type（Default / Superflat / Large Biomes / Amplified / Single Biome）、Generate Structures、Bonus Chest、Game Rules 設定を実装する。
   - **Adventure Mode**（`game_mode == 3`）でエンティティ攻撃および `CanDestroy` 採掘が遮断されていたバグを修正する。
3. **Lane 1C — クリエイティブ環境状態・シングルプレイ一時停止・ライトブロック** ([src/main.rs](../src/main.rs), [src/play_protocol.rs](../src/play_protocol.rs), [src/menus_and_items.rs](../src/menus_and_items.rs)):
   - 環境 tick を「状態更新（炎上/凍結/空気残量）」と「ダメージ適用」へ分離し、クリエイティブでも溶岩炎上・水消火・粉雪凍結がバニラ同様に発生しつつ無敵を保つようにする。
   - **シングルプレイ限定ワールド一時停止**: Esc ポーズメニュー中にサーバー tick（空腹・Mob AI・天候・作物・デスポーン）を一時停止する安全ハンドシェイクを実装する（マルチプレイ / Open-to-LAN では無効）。
   - `minecraft:light` ブロック設置時の `level` プロパティ反映を検証・修正する。

**出口条件**: クリエイティブ全 13 タブのアイコン・検索・装備・中クリックピック・ドラッグ操作・ワールド作成オプション・シングル一時停止が単体＋統合テストで証明される。

---

## Wave 2 — Survival 進行ループ 100% パリティ（進捗・レシピブック・統計・スカルク/音響）

4 並列レーンで、サバイバル通常プレイで欠けていた進行・フィードバックの扇出経路をすべて接続する。

1. **Lane 2A — 進捗トリガー全 49 種扇出（122 進捗全取得可能化）**:
   - `adv_event` を採掘/拾得/クラフト/コンテナ移動（`inventory_changed`）・次元移動（`changed_dimension`）・飲食/ポーション（`consume_item`）・クラフト完成（`recipe_crafted`）・設置（`placed_block`）・ブロック使用（`item_used_on_block`）・エンティティ対話・繁殖（`bred_animals`）・狼/猫/オウム/馬すべての手懐け（`tame_animal`）・バケツ汲み・エンチャント・醸造・村人取引・ベッド就寝・位置（`location`）・トーテム発動・クロスボウ・的命中・浮遊・村の英雄・スカルク振動回避・蜂の巣破壊等へ扇出し、JSON `conditions` 述語を評価する。
2. **Lane 2B — レシピブック完全統合（サーバー＋クライアント）**:
   - サーバー: 素材入手・クラフト・コンテナ移動・`knowledge_book` 使用から UUID キー統一の `PlayerRecipeBook::unlock` と `0x41` ADD 配信へ接続し、死蔵の `learned_recipes()` を撤去する。
   - クライアント: `recipe_book_update` デコード、インベントリ/作業台/かまど/溶鉱炉/燻製器の緑レシピブックボタン・カテゴリタブ・クラフト可能フィルタ・ゴーストレシピ表示、`recipe_book_change_settings` / `seen_recipe` 送信を実装する。
3. **Lane 2C — 統計全 9 カテゴリ＋データ駆動 Custom 統計**:
   - `Mined` / `Killed` 以外の `Crafted` / `Used` / `Broken` / `PickedUp` / `Dropped` / `KilledBy` と、JAR レジストリ由来の `minecraft:custom`（プレイ時間・歩行/ダッシュ距離・ジャンプ・死亡・与/被ダメージ・繁殖・取引・コンテナ開閉・釣り・襲撃勝利等）を全ゲームプレイ境界から加算する。
4. **Lane 2D — スカルク 55 振動・レベルイベント 82 種・`SoundSource` カテゴリ**:
   - `assets/sound_facts_1211.json` の全 55 `game_event` を破壊/開閉/作動/液体/飲食/ダメージ/足音/発射/爆発/テレポート/音符ブロック/落雷等から `dispatch_sculk_sensor_vibration` へ扇出する。
   - `assets/level_event_sounds_1211.json` の未送出レベルイベント（ディスペンサー 1000–1002、花火 1004、消火 1009、ガスト/ブレイズ/ドラゴン火球 1015–1018、ウィザー召喚 1023、ポータル 1030–1031、コンポスター 1500、骨粉 1505、スプラッシュ 2002、エンダーアイ 2003、スポナー 2004 等）を送出する。
   - `sound_pkt_named` の固定 `SoundSource.MASTER` を適切なカテゴリ（`BLOCKS` / `HOSTILE` / `NEUTRAL` / `PLAYERS` / `WEATHER` / `AMBIENT` / `RECORDS`）へ修正する。

**出口条件**: 通常サバイバル操作で `story/root`〜`end/kill_dragon` の進捗・レシピブック自動解放・統計全カテゴリ・スカルク振動・各種レベルイベント音がライブ発火するテストが PASS。

---

## Wave 3 — クライアント UX・UI・BER 仕上げ

3 並列レーンで残る視覚・操作の差異をすべて閉じる。

1. **Lane 3A — チャット `ClickEvent` / `HoverEvent` / `insertion` & Tab リスト顔アイコン**:
   - チャットコンポーネントの URL・コマンド実行/補完・クリップボードコピー・ツールチップホバー・Shift+クリック挿入を実装。
   - Tab プレイヤーリストに 8×8 スキン顔＋帽子レイヤーおよびチーム順カラムを描画し、非バニラ文言（`+N more`）を除去。
2. **Lane 3B — バニラ Resource Packs 画面 & エンダードラゴン / ウィザー ボスバー実配線検証**:
   - Options から独立した 2 カラム Resource Packs 画面（有効/無効・順序入替・フォルダを開く・Done で即時リロード）を実装。
   - エンダードラゴン・ウィザー戦の `0x0a` `BossEvent` 登録・更新・撤去がクライアント HUD まで貫通することを検証・修正。
3. **Lane 3C — 残存 BER 描画（スポナー回転ミニ Mob・ストラクチャーブロック枠線）**:
   - モブスポナー内部の回転ミニエンティティ描画とストラクチャーブロックのバウンディングボックス枠線描画を追加。

**出口条件**: チャット対話・Tab 顔描画・Resource Packs リロード・ボスバー・スポナー/ストラクチャーブロック描画が単体＆実 Vulkan テストで PASS。

---

## Wave 4 — 中長期技術的負債の完全バーンダウン

3 並列レーンで現行の監査残件をゼロ近傍まで一気に焼却する。

1. **Lane 4A — 物理オラクル tracked gaps 8 → 0** ([tools/entity_physics_oracle.py](../tools/entity_physics_oracle.py), [src/mob_ai.rs](../src/mob_ai.rs), [src/main.rs](../src/main.rs)):
   - 24 Mob サブクラスの `setPathfindingMalus` を pinned 抽出データからデータ駆動ロード。
   - `rabbit_jump_from_ground`・`slime_jump_from_ground`・`magma_cube_jump_from_ground`・`sniffer_jump_from_ground`・`FoxPounceGoal`・`goat_long_jump`・`frog_long_jump` をバニラバイトコード一致で実装し、`LEDGER` を空（`0 tracked gaps`）にする。
2. **Lane 4B — `block_behaviour_facts` v7（ブロック系ハードコード表 12 件の一掃）**:
   - `BlockBehaviourFactsOracle.java` / `block_behaviour_facts.py` を v7 へ拡張（`canBeReplaced`・`isFallingBlock`・`isRedstoneConductor`・`isSolidRender`・`fireBurnOdds` / `fireIgniteOdds`・`isSuffocating`）。
   - `src/block_registry.rs` (6)・`src/main.rs` (2)・`src/villager_raid.rs` (1)・`src/jigsaw_structures.rs` (1)・`src/template_structures.rs` (2) をすべてデータ駆動へ移行する。
3. **Lane 4C — 残存ワールド生成・構造物・コマンド表の整理**:
   - `src/worldgen.rs` (2) のバイオーム一覧をデータパック／レジストリ読込へ、`src/structure_template.rs` (1)・`src/feature.rs` (1) をデータ駆動へ移行し、`audit/hardcode_guard_baseline.json` を極小化する。

**出口条件**: `entity_physics_oracle.py --audit` が **0 tracked gaps**、`hardcode_guard_audit.py` のベースライン大幅削減かつ 0 findings、`debt_ratchet.sh` 0 over limit。

---

## Wave 5 — 100% Survival & Creative ライブ完全通貫証明 & リリース

- **ライブ通貫 E2E** (`tests/survival_creative_100_e2e.py`):
  - **Creative**: 全 13 タブ分類、アイコン ID、`SetCreativeModeSlot`、即破壊、飛行、Pick Block、炎上無敵、コマンドブロック。
  - **Survival**: 採掘 → 作業台クラフト（`story/root` 進捗＋レシピブック解放＋統計増加）→ 精錬/エンチャント → ネザー突入（`story/enter_the_nether`）→ エンド突入（`story/enter_the_end`）→ シングルプレイ一時停止 → セーブ/再読込往復。
- **最終一括ゲート**: 全ワークスペース `cargo test`・`clippy ratchet = 0`・`mutation_check.sh` 100%・`run_fast_gates.py` 100%・`strict_vanilla_parity_audit.py` 11/11・実 Vulkan `visual_parity_ci_gate.py --require-gpu` 6/6・`mod_compat_live_e2e.py`・`native_launcher_qa.py`・GitHub Actions 全 5 プラットフォームリリースビルド全緑。
