# 最終目標への計画

Status: 実装中。現在の作業状態は[状態ページ](README.md)、個別監査の過去記録は[close-defects](close-defects/README.md)を参照。
この文書は目標・検証契約・作業順を持ち、過去のチェックポイントやソースの行数を複製しない。
**ユーザー指示により実画面・KDE経由の試験は不要。接続と操作はCLI経由で検証する。**

## Current Status（2026-12-23、`main`）

外部読者向けの現在値。**下の「現在のcheckpoint（2026-10-27）」節は履歴**であり、`M2/M3 は未達` はその時点の記録で現在値ではない。

| 条件 | 現在の結果 |
|---|---|
| **M2 同じ結果（全範囲ワールド生成）** | **PASS — 0 差**。85,065,728 / 85,065,728 セル・970 チャンク・ブロック差 0・ブロックエンティティ差 0（6 つの全範囲符号付きシード × 3 次元 × 到達可能 63 バイオーム × 34 構造物）。receipt: `/data/m2/unified-full-proof/receipt-unified-pass.json`（`tools/m2_worldgen_parity_proof.py --compare` / `--verify-receipt`）。**限界**: 一般シードの populate 順は記録／明示入力であり vanilla の非同期スレッドスケジューラの再現ではない |
| **プロトコル 767 被覆** | **gap 0**。Play C2S 58/58・S2C 124/124、Configuration 17/17 & 8/8、Login 6/6 & 5/5、registry 全 100%、strict 監査 11/11 PASS |
| **M2 gameplay（サバイバル＆クリエイティブ）** | Vanilla 1.21.1 のサバイバル／クリエイティブを完走（Beta 16 以降、live E2E 57/57・20/20・27/27・12 Mod 4 クライアント耐久） |
| **M3 同じ仕事で軽量** | **未了**。equal-work live スループット比較と G3 50 ms tick 予算の証明が残る |
| **任意の Java Mixin 実行 / 第三者 Modpack 長期 QA** | **未了 / 未検証**（対象外ではなく残作業） |

現在の「次」は[状態ページ](README.md)と[TODO](../TODO.md)、順序と出口条件は[ロードマップ](ROADMAP.md)。

## 現在のcheckpoint（2026-10-27・履歴）

**当時は M2/M3 未達**（現在は M2 の全範囲ワールド生成が 0 差 PASS、M3 equal-work は未了 — 冒頭の Current Status を参照）。`5b0e4a2` のcheckpointで、R1の限定した生成境界・700回の通常game_tick後・5 tickで保存して別プロセスで695 tick再開した後のいずれも、同じsource順のnativeと3×3全セル一致を確認しました。現在は[全worldgenの実装](worldgen-parity/README.md)へ範囲を拡張しています。checkpointの測定を、その後の未検証変更や全worldgenの合格へ読み替えません。

| 現在できていること | 現在できていないこと |
|---|---|
| 通常の生成バイナリとruntime・再読込が対象884,736セルでnativeと0差（上記checkpoint） | 全ディメンション・biome・構造物での同じ受け入れ |
| 新しいnative tick有効worldが元のcanonicalと0差 | vanilla ticket schedulerの再現（生成順は明示入力） |
| 独立したnative feature/leaf/HashSet vectors | 全seed・biome・構造物での受け入れ |
| 同一source footprint・生成順・stageを固定した比較 | whole-world、hosted CI、main統合 |

測定値・hash・writer帰属は[feature contracts](../evidence/gameplay/forest-r1/feature-contracts.md)、次の境界は[ROADMAP](ROADMAP.md)を正本とします。属性名による除外は廃止しました。生成順またはstageを変えた結果を同じ測定として扱いません。

## 目標とチェックポイント

Minecraft Java 1.21.1（protocol 767）の超軽量サーバーを作り、観測可能なvanilla挙動を維持する。
必要なModとの互換も、コンパイルだけでなく実際の経路で確認する。
以下は中間到達点であり、未修正項目がある状態を「すべて完了」とは呼ばない。

| 段階 | 完了の契約 |
|---|---|
| M1 測定可能 | CLIクライアントが接続・操作でき、代表負荷を固定し、vanillaと同じ仕事で比較できる |
| M2 遊べる | 移動・破壊設置・所持品・クラフト・精錬・収納・明暗・昼夜・天候・戦闘・死亡/リスポーン・基本mobを含むセッションが完走し、同じ入力でvanillaと結果が一致する |
| M3 軽量の証明 | M2の同一負荷・同一設定で20TPSを維持し、vanillaよりCPU時間が小さい。メモリも測定して併記する |
| M4 準拠 | エンティティ・レッドストーン・ディメンション・コマンドを含む要求範囲が埋まり、要素ごとの一致を確認する |

相違を列挙することは調査には必要だが、近似を文書化するだけではvanilla維持の要求を閉じない。
現状をM1達成や全機能準拠とは扱わない。

現在の詳細は[状態ページ](README.md)と[ロードマップ](ROADMAP.md)、測定値・比較条件・過去の測定訂正は
[代表負荷比較](../evidence/gameplay/load-compare/README.md)と
[生成器の費用](../evidence/gameplay/worldgen-cost/README.md)を参照してください。
これらの証拠は限定したfixtureの結果であり、機能範囲が変わる測定を単一の代表値として混ぜません。

## 合格条件

| 条件 | 必要な証拠 |
|---|---|
| G1 同じ仕事で軽量 | 同一seed・機能・view/simulation distance・代表負荷のback-to-back比較。CPU時間とメモリを測る |
| G2 同じ結果 | 同一入力列で、ブロック・衝突・ダメージ・ドロップ/個数・釣り・RNG消費・イベント時刻・保存/再読込の結果を照合する |
| G3 20TPS | 固定した代表負荷でtickの50ms予算を検査する。基準周期への切替と、負荷時に予算内であることは別の証明 |
| G4 CLIで操作可能 | 実通信の接続・チャンク復号・移動・操作をassertで検査する。送信側の更新だけでなく、新しい接続で状態を再取得する |

CLIで既に検査した範囲と限界は [CLIクライアントの証拠](../evidence/gameplay/cli-client/README.md) にある。
この範囲を戦闘などを含むM2全体の一致へ広げない。
アイドル比較やdebug CIの受信時間は診断用であり、G1/G3の代表負荷の証明ではない。
ノイズ床は4%。x1.10未満の改善は主張せず、入力や計測器が不適切なら旧測定を撤回する。

代表負荷はプレイヤー、チャンク、エンティティ、配線、炉/ホッパーなどの仕事量を数値で固定する。
fixtureを変えたら、旧測定との比較可能性を再判定する。片側に存在しない機能を黙って省略しない。

## 作業順と所有者

実装順と各段階の出口条件は[ロードマップ](ROADMAP.md)に集約する。
検証済みコミットはチェックポイントであり、残件があれば次のパスへ進む。

長期の設計は次の文書が所有する。

- [foundation](foundation/README.md): 共有registry、キュー、Entity framework、永続化、チャンクパイプライン。
- [gameplay](gameplay/README.md): データ駆動の挙動、衝突形状、光、植生など。
- [time-contract](time-contract/README.md): tickと保存期間の単位、20TPSへの切替。
- [mod-compatibility](mod-compatibility/README.md): Java backendとModの実経路。

層の抽出はファイルを短くする競争ではない。共有値を下位に置き、状態と呼び出しの所有者を分ける。
ファイル長だけからCPUの支配箇所を推定しない。
生成系の実ソースのゲートと、その射影の限界は [module-layers](../evidence/foundation/module-layers/README.md) にある。
設計図が無循環でも実装の無循環や挙動不変を証明したことにはならない。

基盤後の機能拡張は、既存の素子を使うレッドストーン伝播、Entity frameworkを使う型追加、
Nether/End、プレイヤー/世界機構・コマンドへ進む。どれも同一入力のvanilla対照を要求する。
座標換算や時間に触る変更では、その契約のゲートを再実行する。

## 横断的な規律

- 資産がregistry。新しい手書き表の前に `tools/asset_coverage.py` で中身を調べる。
  衝突形状を`block/empty`のラベルで代用しない。
- 1つの振る舞い・状態の所有者は1つ。並行した世界/効果の状態や不要な設定モードを作らない。
  名前の付いた消費者が現れる前に一般化したスケジューラを作らない。
- 必須ゲートの未実行は成功ではない。通常の入口は `tests/verify.sh`。
  意図した失敗と前後の正常系、復元後に本当に再ビルドされた出自まで確認する。
- Cargoが出したartifactを検査する。推測した`target/debug`の古い実行ファイルを使わない。
  検証の終了値をログ整形や外側のパイプで消さない。
- 独立レビューは実質的な変更ごとに範囲を固定する。静的推論と実行した結果を分ける。
  統合線は一度 `main` に入れた（2026-10-23、fast-forward）。以後の変更も
  同じ線で検証してから `main` を進める（旧 main は tag `checkpoint/pre-consolidation-main`）。
- Pumpkin/Starlight/Lithium/FerriteCoreは設計・挙動の参照であり、コードや文面を写さない。
  静的`javap`、手書きモデル、コンテナへの`black_box`を実行時の証明へ読み替えない。

判断の理由は [choices](close-defects/choices.md) が持つ。
gxkitは検査対象に合う道具を使い、モデルの健全性を実装の効果と混同しない。
