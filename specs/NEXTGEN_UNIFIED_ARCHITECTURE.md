# Megu 次世代統合アーキテクチャ ＆ ゼロ浪費エンジニアリングOS設計書（v3・正本）

日付: 2027-01-01  
対象リポジトリ: `nekomario28/megu-mc` (`/home/yuu/mc-spine`)  
現行規模（実測）: 1,716,904 LOC（20クレート、`src/` 419,496行、`src/main.rs` 36,864行）、`tools/` 714ファイル（Python 271本）、`/data/tmp/megu-*` 543ディレクトリ  
ライセンス方針: `LGPL-3.0-or-later` 厳密クリーンルーム（Calcite 等の検証・並列思想と最新クライアント工学の課題領域・目標水準を参考にしつつ、PolyForm Shield 等の非互換コード・内部設計は一切参照・転記せず、数理・Vanilla 1.21.1 契約・一般計算機科学から独立設計する）

> **厳密な事実・仮説分離ポリシー（`DESIGN.md` 原則6準拠）**
> 本文書内のすべての性能目標値（例: `7,000 chunk/s`、`5,000fps`、`<0.2ms CPU`、削減倍率）、設計目標表現（**「仮説: 構造的な黒穴・重なりゼロ（目標）」**、**「仮説: 定常 Zero-Tick 駆動（目標）」**）は、**同一条件・再現可能コマンド・ノイズ床（4%）以上の実測およびオラクル証明が完了するまで「目標・仮説」として扱う**。未証明の仮説を完了事実として扱わない。

---

## 0. 核心思想：競合を構造で上回るための「3つの大転換」

最新ハイエンド機やGPUの暴力に頼る設計では真の勝利にならない。**「少し古い2〜4コア低スペ機・GPUなしサーバーでも異次元に軽く、ハイエンド機では天井を突き抜ける」** ための基本方針は以下の3本柱である。

1. **原則①：Zero Wasted Computation（計算を速くする前に、不要な計算そのものを消す）**
   - サーバーは **GPUなし・旧世代CPU（SSE4.2 / AVX2 / ARM64 NEON、2〜4コア、低RAM）を最優先の一級市民** として設計する。AVX-512 や任意 GPU Compute は同一アルゴリズム基盤上の追加アクセラレータとして位置づける。
   - 厳密区間演算プルーン・4×4マクロタイル共有ノイズ格子・一様セクション0バイトスタブ・定常イベント駆動化により、計算量自体をアルゴリズム段階で削減することを狙う（各削減率は実測で検証）。
2. **原則②：Universal Diff Architecture（生成・描画・保存・通信・Create・検証を「差分」で貫通）**
   - 変わらないものは再計算・再転送・再描画しない。全12層を共通の **世代番号（`epoch / rev`）＋ダーティビットマスク（`u64`）＋不変ベース＋疎デルタ（`BlockDelta / MerkleCAS`）** で統一する。
3. **原則③：Zero-Quota Engineering OS（LLMに不要・反復的な作業を一切させない）**
   - 文脈収集・ログ解析・機械的型補完・インポート修正・スキーマ同期・回帰二分探索・雑多スクリプト整理など、決定論ツールが 0 LLMトークンで解ける作業をすべて `tools/megu` v2 へ移管する。

---

## 1. 実コードに基づく現行の「穴・無駄・幻想」（実測事実）

1. **緑テスト幻想（観測深度の混同）**: `gui-parity` は `full=236/236 (diff=0, unk=0)` を報告するが、`tools/gui_parity/ledger.py` の抽象伝播と Tier 1 セマンティック比較が中心であり、`tools/gui_parity/tier2_pixel.py` の実ピクセル比較は `title`/`multi` のみ。実 `wgpu` フレームバッファ描画・全画面・CJKグリフ実ピクセル・実入力・音声/カーソル/パケット往復の `UNKNOWN` が未分離。
2. **GPU/CPU 二重課税と同期ストール**:
   - `client-gpu/src/renderer/gpu_culling.rs:825` と `client-gpu/src/renderer/arena_upload.rs:572` に `device.poll(PollType::Wait)` が残存。
   - `client-gpu/src/renderer/frame.rs`（`273, 284, 314, 325, 353`）と `gpu_culling.rs`（`685, 804, 819`）等で1フレーム複数 `queue.submit`。
   - CPU `GraphCuller` BFS（`gpu_culling.rs:321`）と GPU カリングを二重実行し、常駐変化時に CPU で `rebuild_records`（`arena_upload.rs:313`）が全件再構築される。
   - 現行 `12B/vertex × 4 + 12B Index = 60 B/quad` 帯域コストと、`arena_upload.rs:831-961` の実行時 WGSL 文字列置換。
3. **Full と LoD の二元管理**: 別テーブル・別カリング・CPU `loaded_full` 判定の分離により、チャンク受信・メッシング待ち・アップロード予算超過・退避の競合で黒穴・重なり・Z-fighting・光段差が再発しやすい構造。
4. **チャンク生成の計測不在と不要計算**: 現行実測は `11.95 ms/chunk`（9800X3D、64スレッド移動ビューア、`README.md`）。`tools/perf_baselines.json` は 2コア `dev-fast` の7指標のみで、12段階の `µs/chunk` 分解計器が未整備。
5. **Create 既設資産の未統合**: `create-adapter`（37.8k行）・`mod-offload`（26.2k行）・`client-gpu/src/subworld_render.rs`・`client-gpu/src/live_session/kinetic.rs`・`DESIGN.md` の6大汎用カーネルが、GPU-Driven アリーナや解析的イベント駆動と未統合。
6. **ツール乱立とモノリス**: `tools/` 714ファイル（Python 271本）、`/data/tmp/megu-*` 543残骸、`src/main.rs` 36,864行がビルド時間・探索トークンを圧迫。

---

## 2. 実装前必須の4大証明・プロトタイプゲート（Pre-Implementation Gates）

本設計の中核仮説は、**本番実装に入る前に必ず以下の4つの独立証明またはプロトタイプ検証を合格**させること。未合格のまま本番コードへ組み込まない。

| ゲート | 検証対象（仮説） | 実装前の必須証明・プロトタイプ条件 |
|---|---|---|
| **Gate P1** | **区間演算プルーンの 0-diff 安全性** | 2D気候パラメータ＋各ノイズの厳密上界/下界 `[lb, ub]` による3D Density早期スキップが、M2 全範囲オラクル（**85,065,728 / 85,065,728 セル、6符号付きシード × 3次元**）および境界ケースで **ブロック差 0・ブロックエンティティ差 0** であることを証明（スキップ率と速度向上も実測）。 |
| **Gate P2** | **`MDW1` 未変更チャンク 0B 保存の安全性** | 未変更チャンクを 0B（`seed + worldgen_epoch` 再現）とする際、**①`worldgen_epoch` ピン強制・不一致時 fail-closed ②datapack/mod 変更時のハッシュ検証 ③ブロック/BE/構造物/tick/流体/葉distanceによる初回変更時の確実なデルタ化 ④DataFixer 版移行時の非破壊性 ⑤クラッシュ・再起動往復の一致** を状態機械テストとDSTで証明。 |
| **Gate P3** | **8B/quad エンコーディングの表現力検証** | 全 Vanilla 1.21.1 ブロック状態（1,060ブロック・全状態プロパティ）とモデル面に対し、提案する 64-bit (`uvec2`) レイアウトで **座標・面方向・Greedy幅高・4隅AO・Block/Sky光・Biome tint・マテリアルID・透過/カットアウト/発光/アニメUV** を欠落なく表現できること、および **Bucket A（8B軸整列クワッド）対 Bucket B（非軸整列・斜め・特殊Modモデル）** の分類境界と被覆率をプロトタイプで実測検証する。**`schema-gen` の実装はこの Gate P3 合格後に進める。** |
| **Gate P4** | **`MGP2` ネゴシエーション / フォールバック / 未信頼入力検証** | ①Pure Vanilla 767 クライアント/サーバーに対する完全透過・無影響 ②バージョン不一致・片側非対応・設定OFF時の確実な Pure Vanilla 767 への fail-closed フォールバック ③未信頼クライアント/サーバーからの悪意・破損・巨大サイズ・不正CRC・不正ハッシュ・レート超過フレームの即座拒否とメモリ/CPU予算上限遵守をファズ＆プロトコルテストで証明。 |

---

## 3. Universal Diff Architecture（全12層差分駆動の設計・仮説）

すべての層を **不変ベース＋世代番号＋ダーティビットマスク＋疎デルタ** で統一する（削減率はいずれも実測で検証する目標仮説）。

| 層 | 差分設計（ベースと Diff 対象） | 狙う効果（目標・仮説） |
|---|---|---|
| **1. 地形生成 Diff** | 2D気候列の厳密区間上下界（Gate P1）＋4×4マクロタイル共有ノイズ格子（`17×17` vs `16×25`）＋一様セクション0Bスタブ | 空/地下一様セル3D評価の大幅削減、チャンク境界ノイズ重複排除、一様セクション展開ゼロ化 |
| **2. 装飾・構造物 Diff** | 一様ベースを展開せず、触れた座標のみ疎パッチ適用（確定時のみ必要セクション展開） | 装飾が触れないセクションの 4,096 ブロック走査・コピー排除 |
| **3. 永続化 Diff (`MDW1`)** | 未変更チャンクは0B（Gate P2証明前提）、変更チャンクは `BlockDelta`＋Merkleハッシュ保存 | ディスクI/O・NBTシリアライズ・再圧縮の削減 |
| **4. 通信 Diff (`MGP2`)** | Megu同士は `CKH1`＋`MDW1` 差分同期（Gate P4証明前提）、Vanilla相手は事前圧縮キャッシュで767完全互換 | 移動・再接続・複数人配信の帯域と圧縮CPU削減 |
| **5. 採光 Diff** | セクション64-bit遮光マスク＋変更列ビットマスクのみ再伝播、一様Air素通り | 単一ブロック変更時の全チャンク再採光排除 |
| **6. メッシング Diff（4×4×4 Brick）** | セクションを64個の `4×4×4` ブリック（`u64` 1語）に分割し、変更1〜2ブリックのみ再メッシュ＆アリーナ部分上書き | 単一ブロック編集・レッドストーン更新時のメッシュCPU削減（仮説: 最大数十倍） |
| **7. GPU 常駐・SSBO Diff** | `rebuild_records` 全件再生成を廃止し、変更セクションの32B SSBOスロットのみリング転送 | チャンク出入り時のCPUスパイク排除 |
| **8. 影（Shadow Cascade）Diff** | 静的地形カスケードは「太陽角Δ > 閾値 OR カスケード内Dirty」時のみ更新、動的エンティティ/Contraptionを軽量合成 | 影ON時のGPU負荷大幅削減（低スペGPU対応） |
| **9. 可視判定 Diff（2-Pass Hi-Z）** | Frame `N-1` 深度ピラミッドを予測器とし、Pass 2 で新規出現した差分セクションのみ追加描画 | CPU GraphCuller 撤去・リードバックゼロ・ポップイン防止 |
| **10. 半透明ソート Diff** | カメラが量子化バケット境界を跨ぐか対象セクションがDirtyな時のみ再ソート | 毎フレーム半透明ソート負荷の大幅削減 |
| **11. UI Diff (`UiSceneIr`)** | IRノード構造ハッシュを前フレームと比較し、変化ノードのGPUインスタンスのみ部分更新 | 静止フレームのUI転送ゼロ化 |
| **12. Create Diff（工場・列車）** | トポロジ変更成分のみKinetic再計算、ベルトは入出イベントのみ、Contraptionは移動中のみ64B行列更新 | 大規模工場の定常CPU/通信負荷の大幅削減（仮説: 定常Zero-Tick級） |

---

## 4. 低スペ・GPU無しサーバー最優先のチャンク生成パイプライン

### 4.1 ハードウェア階層と実測目標（いずれも目標値・未証明）
- **Tier L（最優先基準・低スペ/GPUなし）**: 旧世代 2〜4コア x86_64/ARM64（SSE4.2 / AVX2 / NEON、RAM 2〜4GB、GPUなし）。目標: 20 TPS 維持、低RSS（<250 MiB目安）、Vanilla比で大幅なチャンク生成高速化。
- **Tier M（標準サーバー・GPUなし）**: 6〜8コア（AVX2 / NEON）。目標: C0〜C4 の高い並列スループットと安定20 TPS。
- **Tier H（ハイエンド / ローカル）**: 9800X3D（AVX-512 8-wide `f64`）＋任意GPU（RX 7800 XT等）。目標: C0〜C6 で 7,000 chunk/s 帯を条件明示の上で実測検証。

### 4.2 ゼロ浪費アルゴリズム群
1. **区間演算プルーン**（Gate P1で 0-diff 証明後に実装）。
2. **4×4 マクロタイル共有ノイズ格子**（隣接チャンク間の境界ノイズ重複削減＋SoA L1キャッシュ化）。
3. **AOT特化融合 DensityFunction カーネル**（CSE・2Dホイスト・定数畳み込み、FMA禁止・IEEE-754厳密丸め一致で Scalar / SSE4.2 / NEON / AVX2 / AVX-512 を単一意味定義から展開。カスタムデータパックは汎用インタプリタへフォールバック）。
4. **一様セクション0Bスタブ貫通 ＆ Palette直書きスパン充填**（98,304回の `set_block` 排除）。
5. **64-bit Bitmask バルク採光 ＋ 段階分離ロックフリー所有権パイプライン ＋ 適応スレッド予算**（コア数・RAMに応じた自動ワーカー数制御で低スペ機の過負荷を防止）。
6. **`libdeflate` 等の高速並列圧縮＋事前圧縮ワイヤーキャッシュ**。
7. **任意 GPU Compute 地形バッチ**（ローカル/pregen用オプトイン。GPUなしサーバーでは完全無効・ゼロコスト。M2 0-diff 検証必須）。

### 4.3 誠実な段階別ベンチマーク規格（C0〜C6）
すべてのチャンク性能報告は `tools/megu perf-lab --chunk-stages` により、**段階（C0〜C6）・ハードウェア階層（Tier L/M/H）・スレッド数・RSS・Caveat** をセットで記録・公開する：
- `C0`: Terrain Density + Aquifer + Surface
- `C1`: Full Worldgen（C0 + Biome + Carver + Structure + Feature、M2 0-diff）
- `C2`: C1 + Sky & Block Lighting
- `C3`: C2 + Block Entity + Persistence（Anvil `.mca` / `MDW1`）
- `C4`: C3 + Wire Encode + Compress + Network Delivery（Pure Vanilla 767 / `MGP2` 別記）
- `C5`: C4 + Client Decode + Meshing + GPU Upload
- `C6`: 実プレイ移動ビューア（Entity + 20 TPS Tick + LoD + 描画 + 保存込み）

---

## 5. GPU-Driven 描画 ＆ 統合 LoD（仮説・設計目標）

1. **1-Encoder / 1-Submit / 0-Wait / 0-CPU-Section-Loop**:
   - `device.poll(PollType::Wait)` をフレームパスから撤去し、3-frame-in-flight リングステージングへ統一。
   - Hi-Z構築・GPUカリング・不透明地形・LoD・Contraption・エンティティ・半透明・パーティクル・UI を1エンコーダ・1 `queue.submit` へ統合。
   - 2-Pass GPU Hi-Z Occlusion Culling により CPU `GraphCuller` と `rebuild_records` をフレームパスから撤去。目標（未証明）: 静的地形 CPU `< 0.20 ms/frame`（5,000fps級）。
2. **2バケット・8B/quad Face Pulling（Gate P3 プロトタイプ合格後に実装）**:
   - バケットA（軸整列クワッド）: 8B/quad (`uvec2`)、Index/Vertex Buffer 0B、Greedy Meshing 併用。
   - バケットB（非軸整列・斜め・特殊Modモデル）: コンパクト三角形プル。
   - WGSL文字列パッチ（`arena_upload.rs:831-961`）を撤去し、Gate P3 合格後に `schema-gen` による単一スキーマ生成へ移行。
3. **単一 GPU 空間クリップマップ LoD（仮説: 構造的な黒穴・重なりゼロを目標）**:
   - Full (`L0`) と LoD (`L1..L4`) を単一 GPU クリップマップ SSBO の `resident_mask: u32` で管理し、GPU Compute Culler が同一ディスパッチ内で `best_resident_level` を原子選択する設計。
   - 実際の黒穴 0 px・重なり 0・光段差 0 は `tools/megu render-parity --blackhole` / `--lod-trace` の実測で証明する。
4. **Frame Budget Governor ＆ 低遅延入力 ＆ wgpu 判断規律**:
   - p95/p99 閉ループ制御によるアップロード予算・メッシング優先度・段階品質制御（品質劣化は `specs/differences_registry.json` とHUDへ必ず明示）。
   - タイムスタンプ付きマウスリサンプリング、Present予測時刻同期の補間クロック、`Mailbox`/`Immediate` + `max_frame_latency = 1`。
   - Raw Vulkan 検討は 1-Submit / 0-Wait / GPU-Cull 完了後に `perf-lab --gpu-frame` で `wgpu` CPU オーバーヘッドが実測支配的（>0.10 ms/frame目安）と証明された場合のみ。

---

## 6. Megu↔Megu オプトイン超高速プロトコル拡張（`MGP2`、Gate P4 証明前提）

Pure Vanilla 767 を既定パスとして100%保持し、Configuration/Login の `minecraft:register` ネゴシエーションで双方対応・設定許可時のみオプトイン有効化（すべて `megu_core::WireEnvelope` でマジック・版・CRC・サイズ/レート予算を厳格検証、異常時は fail-closed で Vanilla 767 へ退避または切断）：
- `megu:chunk_diff_v2` (`CKH1` + `MDW1`): 未変更チャンクのハッシュ/トークン同期＋疎 `BlockDelta` 同期
- `megu:lod_delta_v2` (`LOD2`): `lod_epoch_hash` 基準の差分 LoD ストリーム＋統一 ACK/TTL/再送
- `megu:kinetic_v2` (`KNT2`): 回転網状態 `(net_id, omega, phase0, t0, stress)` とベルト入出イベント差分同期
- `megu:subworld_v2` (`SW6D`): Contraption 不変定義の初回送信＋移動中 64B Dual-Quaternion/速度デルタ同期
- `megu:pack_cas_v1`: コンテンツアドレス資産差分同期

---

## 7. Create 快適性設計（仮説: 解析的イベント駆動 ＆ GPUサブアリーナ）

既設の `create-adapter`・`mod-offload`・`DESIGN.md` の6大汎用カーネルを GPU-Driven / Diff 基盤へ統合する：
1. **`GraphNetworkKernel`（差分連結成分・目標: 定常 Zero-Tick 駆動）**: トポロジ変更時のみ差分更新。クライアント GPU シェーダが `θ(t) = phase0 + ω·(t - t0)` を解析計算し Instanced Indirect 描画。
2. **`DueProcessKernel` + `ConservationPort<K>`**: ベルト・パイプ・機械を到着時刻イベント駆動化し、移動中の毎tick処理と位置パケットを削減（保存則ポートで増殖・消失を型禁止）。GPU がスプライン上のアイテム位置を解析描画。
3. **`Subworld6DofKernel`（Contraption GPUサブアリーナ）**: 組立時に1度メッシュ化し、移動時は GPU SSBO の 64B 変換行列更新のみで同一 GPU Hi-Z・影・フォグに乗せる。
4. **Content-Addressed 遅延モデルベイク ＆ $O_h$ 24回転重複排除**: 起動時の全ブロック状態展開をやめ、チャンク初出時に構造ハッシュ単位で遅延ベイク・共有（目標: 低スペ機でも高速起動・Asset RAM 大幅削減）。
5. **Create UI の `UiSceneIr` 統合** ＆ **`perf-lab --create <S|M|L|XL>` 決定論ベンチ**（Server MSPT / Client p50,p95,p99 / 入力遅延 / Asset RAM / 起動時間）。

---

## 8. Proof-Carrying Engine（全8領域 × 深度T0〜T3 × 3値台帳）

- **単一 `UiSceneIr` の実GPU直結**: probe専用経路を廃し、当たり判定・フォーカス・ツールチップ・Tier 1 比較・実 `client-gpu` 描画コマンドを1つのIRから生成（Inventory slot hover 16×16内側半透明fill・CJKグリフ欠損ゼロを必須固定）。
- **統一台帳（`tools/megu ledger`）**: 全8領域（`gui`, `worldgen`, `light`, `gameplay`, `proto`, `render-lod`, `create`, `perf`）× 4深度（`T0_STATIC`, `T1_SEMANTIC`, `T2_PIXEL_BYTE`, `T3_LIVE_E2E`）× 3値（`MATCH / DIFF / UNKNOWN`）。T1一致は `T2/T3: UNKNOWN` を隠さない。
- **Intentional Differences Registry（`specs/differences_registry.json`）**: 意図的差分（Governor劣化・オプトインRich・`MGP2` 等）を理由・影響・無効化スイッチ・承認付きで登録。未登録差分は即 `DIFF`。

---

## 9. ゼロクォータ `tools/megu` v2 エンジニアリングOS（Phase 0 厳密実行順）

### 9.1 全コマンド共通の必須契約（違反不可）
1. **1論理単位・1ステップ**で実装し、都度 **`self-test` 合格**を確認する。
2. 標準出力は既定 `--compact` で **25行以内**（ANSI装飾なし）。生データ・詳細JSON・差分PNGは `.megu-index/runs/<run_id>/` へ隔離保存。
3. **前回比デルタ（`Δ`）** を必ず表示する。
4. 失敗・`DIFF`・回帰時は **上位原因（Top causes）と該当 `file:line`** を必ず1画面に含める。

### 9.2 Phase 0 実行順序（厳守）
1. **Step 0.1（最優先・ベースライン固定）: `tools/megu ledger` ＋ `specs/differences_registry.json`**
   - 全8領域 × T0〜T3 統一3値台帳と意図的差分レジストリを実装し、**現行の真のベースライン（`UNKNOWN` を隠さない初期スナップショット）を `.megu-index/baselines/ledger_baseline.json` に固定**。
2. **Step 0.2（最優先・ベースライン固定）: `tools/megu perf-lab`（`perf` 拡張＋`perf-lab` エイリアス）**
   - `--chunk-stages`（C0〜C6 / 段階分解）、`--gpu-frame`（実ソース静的監査＋ライブパス別µs/submit/`poll(Wait)`数）、`--create`（現状計測骨格）、`--ab`（4%ノイズ床統計判定）、`--save-baseline` / `--diff-prev` を実装し、**現行 Tier L（低スペ2コア）および現状ベースラインを `.megu-index/baselines/perf_baseline.json` に固定**。
3. **Step 0.3（クォータ削減コア）: `tools/megu task-pack` ＆ `tools/megu patch --loop`**
   - `task-pack <sym|bug|hotspot>`: 1呼び出しで対象スライス・前後1行sig・所有型/layer規則・Vanilla 1.21.1参照・最短テストをコンパクト出力（`--summary` は ≤25行、フルパックは予算厳守）。
   - `patch --loop [--auto-fix] [--test]`: 原子マルチファイル編集 → 最小クレート `dev-iter` check → 機械修復（`rust-fill` / `MachineApplicable` / missing import）→ `test-map` 最小テスト実行 → ≤25行（Δ＋失敗Top原因＋`file:line`）。
4. **Step 0.4（安全な棚卸しのみ）: `tools/megu hygiene`（台帳化＋読み取り専用調査）**
   - `tools/` 全スクリプトを分類した **`tools/tool_manifest.json`**（Core CLI / Extractors-Oracles / Legacy-Deprecated 候補）を生成。
   - `/data/tmp/megu-*` については **まず削除を行わず、更新日時（古さ）・サイズ・中身の種類を読み取り専用で集計・報告** し、安全確認後にのみ掃除を実行する。
5. **Step 0.5（Gate P3 待ち・保留）: `tools/megu schema-gen`**
   - **Gate P3（8B/quad エンコーディング表現力プロトタイプ検証）の合格後に着手**する。

---

## 10. Phase 1 → Phase 5 全体ロードマップ

- **Phase 0**: `ledger` / `perf-lab` ベースライン固定 → `task-pack` / `patch --loop` → `hygiene` 台帳化＆`/data/tmp`調査。
- **Phase 1（証明基盤＆Gate P1〜P4検証）**: `UiSceneIr` 実GPU単一化、`render-parity`（実GPU全画面ピクセル・黒穴・LoDトレース）、`replay --bisect`、および **Gate P1（区間プルーン0-diff）・Gate P2（MDW1 0B安全性）・Gate P3（8B/quad表現力プロトタイプ → 合格後 `schema-gen`）・Gate P4（MGP2交渉/フォールバック/入力検証）** の完了。
- **Phase 2（GPU-Driven ＆ 統合LoD）**: 1-Submit / 0-Wait / 2-Pass GPU Hi-Z / 2バケット 8B-Quad / 4×4×4 Sub-Brick Diff Meshing / 単一GPUクリップマップLoD / 影・UI・半透明ソートDiff / Governor＆低遅延入力。
- **Phase 3（低スペ最優先チャンク生成 ＆ MGP2 ＆ モノリス分割）**: 区間プルーン・4×4共有格子・AOT融合カーネル（SSE4.2/NEON/AVX2/AVX-512）・一様スタブ・Palette直書き・64-bit採光・`libdeflate`・`MGP2`・任意GPU Compute地形バッチ・`src/main.rs` 段階分離。
- **Phase 4（Create 本丸）**: `GraphNetworkKernel`・`DueProcessKernel` + `ConservationPort`・`Subworld6DofKernel` 8B/quadサブアリーナ・Content-Addressed遅延モデル重複排除・Create UI `UiSceneIr` 統合・`perf-lab --create XL` 実証。
- **Phase 5（総合実測証明 ＆ 公開）**: Tier L / M / H 全条件での C0〜C6・GPU・Create・入力遅延・Coverage Ledger 100% 証明と再現コマンド付き公開。
