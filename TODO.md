# 作業キュー

現在の作業状態は[specs/README.md](specs/README.md)、次に進む順序と出口条件は[specs/ROADMAP.md](specs/ROADMAP.md)、目標と合格条件は[specs/PLAN.md](specs/PLAN.md)を参照してください。

このファイルに別のチェックリストや過去の測定値を複製しません。詳細な試行・失敗・数値は対応する `evidence/` に、設計判断は各specに記録します。最初の変更を始めるときは [CONTRIBUTING.md](CONTRIBUTING.md) と [開発ガイド](docs/development.md) を参照してください。過去のTODOログはGit履歴に残っていますが、現在状態の根拠には使いません。

以下は「次に何を着地させるか」のキューです。数値の正本は各監査ツールの出力と `evidence/` にあり、ここには転記しません。

## 出荷済み（`v0.1.0-beta.15` を切る直前の main）

- **ランチャー導入・自動更新・クロス OS 自動 QA** — `megu-installer` と OS 別スクリプト（[tools/install_windows.ps1](tools/install_windows.ps1) / [tools/install_macos.sh](tools/install_macos.sh) / [tools/install_linux.sh](tools/install_linux.sh)）が `Megu (1.21.1)` を Official Minecraft Launcher と Prism に登録し、staging コピー + 原子置換と旧残骸掃除を行う。クロス OS の導入・原子的アップグレード・Prism 検証は [tools/native_launcher_qa.py](tools/native_launcher_qa.py) に自動化し、[.github/workflows/release.yml](.github/workflows/release.yml) の全デスクトップランナー（Windows / macOS / Linux）へ組み込み済み。配布経路は [docs/RELEASE_AND_DISTRIBUTION_PLAN.md](docs/RELEASE_AND_DISTRIBUTION_PLAN.md)、インストール検証は [docs/installer-e2e.md](docs/installer-e2e.md)、対象は [docs/PLATFORMS.md](docs/PLATFORMS.md)。
- **ゼロ依存シングルプレイ** — バニラ `1.21.1.jar` と MIT の `blocks_1211.json` だけで起動・参加・チャンク受信・セーブ・再読込が成立する（`config_packets.bin` / `datapacks/vanilla` / `assets/block_states_1211.json` は不要）。クライアントはウィンドウをブロックしない非同期経路でシングルプレイを立ち上げ、Protocol 767 の二回起動（新規ワールド → 保存済みワールドの再読込）を [tests/zero_setup_singleplayer_test.py](tests/zero_setup_singleplayer_test.py) が実測する。検出は OS 別の探索で、生成ステップを要求しない。
- **Vanilla 1.21.1 パリティ & DEBT データ駆動化（v6）** — 11 の strict ゲートおよびブロックフック・メカニクス・インタラクション・Protocol 767 のレジストリ/パケット網羅は gap 0。`FlowerBlock.getSuspiciousEffects`、`WalkNodeEvaluator` の地表パス判定、設置向き極性（`placementFacing`）は [tools/block_behaviour_facts.py](tools/block_behaviour_facts.py) v6 の Java オラクル抽出 artifact へ完全移行し、`audit/hardcode_guard_baseline.json` を締め下げ済み。スコアカードの正本は [docs/VANILLA_PARITY_CHECKLIST.md](docs/VANILLA_PARITY_CHECKLIST.md)。
- **描画・テキスト・防具トリム・実 GPU 視覚パリティ自動ゲート** — 破壊ステージ別クラックデカール（RGB 乗算でスワップチェーン α を保護）、sRGB 計算の空・雲・End 空、LOD 0 エンティティ/BER アトラス、防具シェル分離と Vanilla 1.21.1 防具トリム（`paletted_permutations` + スロット別トリム層）、発光エンティティの GPU 常駐アウトライン、CJK HUD/9-slice 整列、IME/HiDPI、非 BMP（U+10000..U+10FFFF）・フル Unifont パック対応。6 シーンの自動実 GPU キャプチャ＆回帰検証は [client-gpu/tests/all_tests/visual_parity_ci_tests.rs](client-gpu/tests/all_tests/visual_parity_ci_tests.rs) と [tools/visual_parity_ci_gate.py](tools/visual_parity_ci_gate.py)（GPU 非搭載時の観測可能 skip 対応）で自動化済み。
- **Mod 互換ライブ E2E 検証** — NeoForge / Fabric の Tier-0/1/2/Superseded/Tier-3 JAR および Modrinth `.mrpack` / CurseForge `manifest.json` に対して、`megu-mod-check`・[tools/mod_launcher.py](tools/mod_launcher.py)・出荷構成 `megu --features mod-suite` 実起動の一致を [tests/mod_compat_live_e2e.py](tests/mod_compat_live_e2e.py) で自動検証済み。方針は [docs/mod-compatibility.md](docs/mod-compatibility.md)。
- **ホットパスの割り当て削減** — フレーム毎・ブロック毎の割り当てを除去し、ループ不変量を巻き上げ済み。

## 次にやる（`v0.1.0-beta.15` 以降 → 100% Vanilla 1.21.1 Survival & Creative / `0.1.0` stable）

詳細な波別計画・所有モジュール・出口条件は [specs/SURVIVAL_CREATIVE_100_PLAN.md](specs/SURVIVAL_CREATIVE_100_PLAN.md) を正本とする。

1. **Wave 0 — 全 CI 100% グリーン化** — [.github/workflows/release.yml](.github/workflows/release.yml) の JDK 21 判定修正、[tests/gate_scripts.py](tests/gate_scripts.py) の `vanilla_mechanics_audit_cases` フィクスチャ同期、全クレートの `clippy ratchet` 0 警告化。
2. **Wave 1 — Creative Mode 100% パリティ & ワールド新規作成 / シングル一時停止** — クリエイティブ全 13 タブ（Spawn Eggs / Operator Utilities 追加）・分類済みカタログ＆実アイテムアイコン・右/中クリック/ドラッグ/Shift 操作・本物の Survival Inventory タブ、Pick Block（NBT・エンティティ・クリエイティブ生成）、Create New World の World タブ＆`allow_commands` 貫通、Adventure 攻撃修正、クリエイティブ炎上/凍結表示、シングルプレイ Esc 一時停止。
3. **Wave 2 — Survival 進行ループ 100% パリティ** — 進捗全 49 トリガー扇出（122 進捗全取得可能化）、レシピブックのサーバー自動解放＋クライアント UI/ゴースト表示、統計全 9 カテゴリ＋データ駆動 Custom 統計、スカルク全 55 振動・レベルイベント 82 種・`SoundSource` カテゴリ扇出。
4. **Wave 3 — クライアント UX・UI・BER 仕上げ** — チャット `ClickEvent` / `HoverEvent` / `insertion`、Tab リスト 8×8 スキン顔＆チーム列、独立 Resource Packs 画面、ドラゴン/ウィザーボスバー確認、スポナー回転ミニ Mob・ストラクチャーブロック枠線。
5. **Wave 4 — 中長期負債ゼロ化** — [tools/entity_physics_oracle.py](tools/entity_physics_oracle.py) の 8 tracked gaps（24 Mob `setPathfindingMalus`＋ウサギ/スライム/マグマキューブ/スニッファー/キツネ/ヤギ/カエル跳躍）を 0 へ、`block_behaviour_facts` v7 と構造物/バイオームのデータ駆動化で [audit/hardcode_guard_baseline.json](audit/hardcode_guard_baseline.json) を極小化。
6. **Wave 5 — ライブ完全通貫 E2E & 実機/コミュニティ QA** — Survival＋Creative 通貫自動 E2E（`tests/survival_creative_100_e2e.py`）＋全 5 OS リリースビルド緑化。その上で実機 Windows / macOS GUI スモークと外部大規模 modpack の長期実地テストを行う。
