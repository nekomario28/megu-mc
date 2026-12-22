# 作業キュー

現在の作業状態は[specs/README.md](specs/README.md)、次に進む順序と出口条件は[specs/ROADMAP.md](specs/ROADMAP.md)、目標と合格条件は[specs/PLAN.md](specs/PLAN.md)を参照してください。

このファイルに別のチェックリストや過去の測定値を複製しません。詳細な試行・失敗・数値は対応する `evidence/` に、設計判断は各specに記録します。最初の変更を始めるときは [CONTRIBUTING.md](CONTRIBUTING.md) と [開発ガイド](docs/development.md) を参照してください。過去のTODOログはGit履歴に残っていますが、現在状態の根拠には使いません。

以下は「次に何を着地させるか」のキューです。数値の正本は各監査ツールの出力と `evidence/` にあり、ここには転記しません。

## 出荷済み（`v0.1.0-beta.14` を切る直前の main）

- **ランチャー導入と自動更新** — `megu-installer` と OS 別スクリプト（[tools/install_windows.ps1](tools/install_windows.ps1) / [tools/install_macos.sh](tools/install_macos.sh) / [tools/install_linux.sh](tools/install_linux.sh)）が `Megu (1.21.1)` を Official Minecraft Launcher と Prism に登録する。ランチャーのバイナリは staging コピー + `mv -f`（rename）で原子的に置換し、走行中の旧クライアントがあっても ETXTBSY や半端な書き込みにならない。アップグレード時は beta.12 以前の残骸（`%LOCALAPPDATA%\megu` と User PATH エントリ、`~/.local/share/megu/megu-v*` と `~/.local/bin` の symlink）を毎回掃除する。配布経路は [docs/RELEASE_AND_DISTRIBUTION_PLAN.md](docs/RELEASE_AND_DISTRIBUTION_PLAN.md)、インストール検証は [docs/installer-e2e.md](docs/installer-e2e.md)、対象は [docs/PLATFORMS.md](docs/PLATFORMS.md)。
- **ゼロ依存シングルプレイ** — バニラ `1.21.1.jar` と MIT の `blocks_1211.json` だけで起動・参加・チャンク受信・セーブ・再読込が成立する（`config_packets.bin` / `datapacks/vanilla` / `assets/block_states_1211.json` は不要）。クライアントはウィンドウをブロックしない非同期経路でシングルプレイを立ち上げ、Protocol 767 の二回起動（新規ワールド → 保存済みワールドの再読込）を [tests/zero_setup_singleplayer_test.py](tests/zero_setup_singleplayer_test.py) が実測する。検出は OS 別の探索で、生成ステップを要求しない。
- **Vanilla 1.21.1 パリティ** — 11 の strict ゲートは全 PASS。ブロックフック・メカニクス・インタラクション・Protocol 767 のレジストリ/パケット網羅も gap 0 まで到達し、多次元 tick と data-driven な biome tag / block predicate に接続済み。スコアカードの正本は [docs/VANILLA_PARITY_CHECKLIST.md](docs/VANILLA_PARITY_CHECKLIST.md)、再現コマンドもそこに置く。
- **描画・テキストの仕上げ** — 破壊ステージ別のクラックデカール、sRGB で計算する空と雲、エンティティ/BER のアトラス参照を LOD 0 に固定、CJK の HUD・チャット・9-slice の整列、IME カーソル位置と HiDPI スケール、アーマー層の分離と発光エンティティのアウトライン。
- **ホットパスの割り当て削減** — フレーム毎・ブロック毎の割り当てを除去し、ループ不変量を巻き上げ（`33f8509c1`）。

## 次にやる（beta.14 以降 → `0.1.0` stable）

1. **実 GPU ランナーでの視覚パリティ差分の自動化** — スクリーンショット比較を vanilla 参照と突き合わせ、現在は手動の spot-check に頼っている描画項目（空・雲・破壊ステージ・エンティティ層）を CI で判定できる形にする。GPU の無いランナーでは skip を観測可能にする。
2. **DEBT のデータ経路化** — `FlowerBlock.getSuspiciousEffects`、`WalkNodeEvaluator` の path-type oracle、設置向きの極性について、hand-maintained table ではなく extractor/oracle の artifact を生成して読む。方針は [AGENTS.md](AGENTS.md) の data-driven vanilla parity 節。
3. **mod 互換の実地検証** — NeoForge / Fabric の Tier-1/2 を実 modpack で回し、`megu-mod-check` の分類が実挙動と一致することを確かめる。段階は [docs/mod-compatibility.md](docs/mod-compatibility.md)。
4. **Windows / macOS のネイティブなランチャー QA** — 実機の Official Launcher / Prism で、導入・アップグレード・アンインストールと残骸掃除を一通り確認する。Linux は [docs/installer-e2e.md](docs/installer-e2e.md) の sandbox 経路で既に覆われている範囲を超える部分だけを対象にする。
