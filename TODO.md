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

## 次にやる（beta.15 以降 → `0.1.0` stable）

1. **実機 GUI での手動スモーク（Windows / macOS）** — 自動サンドボックス QA（[tools/native_launcher_qa.py](tools/native_launcher_qa.py)）を超えた部分として、実機の Official Minecraft Launcher / Prism GUI から `Megu (1.21.1)` を起動・プレイ・上書き更新し、OS 固有の IME・フルスクリーン・ウィンドウリサイズを目視確認する。
2. **外部コミュニティ製 modpack での長期実地テスト** — 合成フィクスチャ検証（[tests/mod_compat_live_e2e.py](tests/mod_compat_live_e2e.py)）に加え、実在する大規模 NeoForge / Fabric modpack の実地稼働から未対応フックや互換課題を吸い上げて潰す。
