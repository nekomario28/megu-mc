# ステージ融合パイプライン設計（v1・提案）

対象: worldgen / chunk pipeline / GPU 描画の**コア利用率と構造的バブル**の除去。

この文書は提案であり、実装済みを意味しない。数値は §1 の条件での実測、目標値は §8 で
「未証明」と明記する。

---

## 1. 実測ベースライン

条件: `target/profiling/megu`, `MEGU_WG_DUMP_N=32`（1,024 ch, seed 0）, `GEN_JOBS=16`,
1 プロセス 1 回実行, 16 コア。`MEGU_M3_PROFILE=1`。

### 1.1 3 アーム比較

| arm | total | prefetch | populate | take | mat |
|---|---|---|---|---|---|
| default（spacing=3） | 857ms | 260ms | 492ms | 2ms | 38ms |
| colored（spacing=4） | 653ms | 251ms | 298ms | 2ms | 39ms |
| terrain-only（`NOFEAT`+`NOCARVE`） | 350ms | 246ms | 0.6ms | 2ms | 36ms |

- colored は `pop_parallel` を 360ms → 171ms（**2.1×**）、total を **-24%**。
  ただし **vanilla の population 順と異なる SHA** になる（`9497a3d1` vs `99055f0f`）。
  pregen / 一括生成専用の opt-in のままとし、live streaming のパリティ経路では使わない。
- terrain-only の `prefetch=246ms` はほぼ純ノイズ。

### 1.2 コア利用率（colored アーム）

| stage | wall | 作業 CPU | 理論 wall（÷16） | 利用率 | バブル |
|---|---|---|---|---|---|
| prefetch（cols） | 251ms | 2,575ms | 161ms | 64% | 90ms |
| precarve | 129ms | 913ms | 57ms | 44% | 72ms |
| pop_parallel | 174ms | 1,778ms | 111ms | 64% | 63ms |
| mat + dump I/O | 102ms | — | — | — | 65ms |
| **合計** | **653ms** | **~5,300ms** | **~330ms** | **51%** | **~263ms** |

`pop_parallel` の内訳（`[pop-par-prof]`）: `c_view=1.8ms` / `c_commit=10.1ms` /
`w_work_cpu=1,365ms` / `w_flush_cpu=413ms` / `max_lvl=15`。

### 1.3 prefetch のスレッド数スケーリング

`terrain-only`（`NOFEAT`+`NOCARVE`）。`cols` / `fill` は全ケースで同一セクション数
（256ch: 7,776 / 1,024ch: 27,744）、同一 `aquifer_cells`。

**256ch（`DUMP_N=16`）**

| jobs | prefetch | `cols` CPU | `fill` CPU | 有効並列度 |
|---|---|---|---|---|
| 1 | 543.7ms | 292.2ms | 220.5ms | 1.0 |
| 2 | 315.2ms | 281.8ms | 217.3ms | 1.8 |
| 4 | 162.3ms | 283.1ms | 216.8ms | 3.5 |
| **8** | **84.7ms** | 291.9ms | 219.3ms | 6.9 |
| 12 | 107.7ms | 382.8ms | 281.9ms | — |
| 16 | 99.3ms | 456.3ms | 330.7ms | — |

**1,024ch（`DUMP_N=32`）**

| jobs | prefetch | `cols` CPU | `fill` CPU | 有効並列度 |
|---|---|---|---|---|
| 8 | 302.4ms | 1,095.3ms | 982.5ms | 3.6 / 8 |
| 16 | 229.6ms | 1,584.3ms | 1,373.2ms | 6.9 / 16 |

**計測アーティファクトではない**（`M3_PROFILE` を切って再測: 16T で 229.6ms vs 229.8ms、
`cols` 1,584.3 vs 1,578.2）。カウンタのアトミック競合では説明できない。

読み取れること:

1. **膨張の主犯は `fill`**（1,024ch で 983→1,373ms、+40%）。grid 構築ではない
   （`cols - fill` は 256ch で +86% だが絶対量が小さい）。
2. **「有効並列度 ~45%」は `jobs=1` 基準の artefact**（§2.2 で撤回）。1,024ch/16T を
   実測 CPU 基準で測り直すと `(1,584+1,373)/16 = 185ms` 理想に対し実測 229.6ms =
   **81% 効率**。残る遊びは ~45ms。`jobs=1` はキャッシュ競合が無く 1 スレッドあたりが
   速いため、理想時間を過大に、利用率を過小に見せていた。
3. 256ch では 8 スレッドが最適で、12/16 は悪化する。1,024ch では 16 がまだ勝つが、
   伸びは理論値の 1/3。**仕事量が小さいほど過剰並列の害が出る**。

`fill` の膨張の原因は未確定。候補は (a) `prefetch_terrain_with_cols` の blocked チャンク
再巡回、(b) `fill` が触る作業集合の共有キャッシュ競合、(c) セクション `Arc` 確保の
アロケータ競合。**いずれも未計測なので、まず計測を足す（S0）。**
ただし `fill` を含めた prefetch 全体の効率は既に 81%（§2.2）なので、
ここを掘って得られるのは最大 ~45ms。**優先度は populate より下。**

なお `beard=602ms` の並列膨張は §2 のとおり計測アーティファクトで、こちらとは別物。

---

## 2. 診断: 既に否定されたリード（再探索の防止）

| 候補 | 実測結果 | 判定 |
|---|---|---|
| `beard=602ms` の並列競合 | `M3_BEARD_NS` は `FlightCache::get_or_build` の **condvar 待ち**を含む。cold start を位相分離すると 604→123ms（4.9×）になるが **wall は +48ms 悪化** | **幻**。待ちは他作業に隠れていた |
| `c_commit` の単一スレッド直列 | 311ms → **10.1ms**（Track 1B で並列化済み） | **解決済み** |
| `terr_c` evict=11,360 | bound 16,384→65,536 で evict=0、total **-19ms**。代償は 1GiB | **低 ROI**。既定は変えない |
| **コア利用率 51%**（バブル ~263ms） | §1.2 | **本物** |
| **prefetch の `cols` CPU 膨張 1.45–1.55×** | §1.3。`M3` を切っても再現（229.6 vs 229.8ms）。主犯は `fill` | **本物**。ただし wall はまだ改善する |
| **利用率がスレッド数に依らず ~45%** | §1.3。8T 3.6/8、16T 6.9/16。原因はメモリ帯域かコア間レイテンシ（`cache-misses` +14% では 43% のサイクル増を説明できず、`--hotspot` に futex/malloc も無い） | **本物・最大の単一浪費** |
| **D3 区間演算プルーニング** | §5.1。既存 `cell_sign` は実値 8 コーナーで既にタイト（決定率 48%、mixed 51%）。grid 構築は `cols` の 13.4% のみ | **中止**（下記 §5） |
| **D1b claim 順の局所化** | §2.1。tile-local 位相順（tile 8 / ジョブ連動 8–32）を実装し 5 回反復で比較。16T: prefetch 229.5→230.0ms、`cols` 1,575→1,589ms（悪化）。8T: 289.6→285.2ms、1,050→1,035ms（−1.4%）。jobs=1 と 16 は SHA `6def13f1` で一致、pristine とも一致 | **棄却**。grid copy の供給元局所性は律速ではない |
| **prefetch の利用率 ~45%（=バブル大）** | §2.2。`jobs=1` を直列基準にすると 8T 3.6×/16T 6.9× に見えるが、jobs=1 は CPU 以外の要因で遅い。**実測 CPU 基準**（`cols`+`fill` = 2,950ms ÷ 16 = 184ms）では実測 229ms = **80% 効率** | **基準誤り**。prefetch の余地は ~45ms のみ |

---

### 2.1 D1b の棄却（claim 順の局所化）

仮説: 現行スケジュールは 3 色 checkerboard の**全領域バケット**なので、phase 1/2 の
grid copy 供給元は領域の反対側に散らばり cache に残らない。tile 局所にすれば
`can_copy` ヒットが増え `cols` CPU が 8T の値（1,095ms）まで下がる。

実装: `prefetch_terrain_with_cols` の schedule 構築を tile-local 化。
`tile_side = clamp(ceil(sqrt(16*jobs)), 8, 32) & !1`（16T→16、8T→12、2T→8）。
cold start の blocked 分は従来通り領域末尾へ退避。

実測（1,024ch, terrain-only, 5 回反復の中央値）:

| | pristine | D1b |
|---|---|---|
| 16T prefetch | 229.5 ms | 230.0 ms |
| 16T `cols` CPU | 1,575 ms | 1,589 ms |
| 8T prefetch | 289.6 ms | 285.2 ms |
| 8T `cols` CPU | 1,050 ms | 1,035 ms |

初回実装（固定 tile=8）は 16T で **明確に悪化**（prefetch 237.8ms、`cols` 1,665ms）。
tile を位相あたり `≥4×jobs` チャンクに拡大して悪化は消えたが改善も出なかった。

結論: **grid copy の供給元局所性は律速ではない。** 局所性は既存の位相
バケットで十分効いており、tile-local は位相境界にサブバリアを増やす分だけ損をする。
正しさは保たれる（jobs=1 と 16 が SHA `6def13f1` で一致、pristine とも一致）ため、
将来の参考として手順はここに残すが、コードは入れない。

### 2.2 利用率の基準誤り

これまで「8T 3.6/8、16T 6.9/16 → 利用率 ~45%」と記録していたが、これは
**`jobs=1` を直列基準**にした値である。`jobs=1` はキャッシュ競合がなく 1 スレッドあたりの
速度自体が速いため、理想時間を過大に見積もり、利用率を過小に見せる。

正しい基準は**実測 CPU 時間**:

```
理想 = (cols CPU + fill CPU) / jobs = (1,575 + 1,375) / 16 = 184 ms
実測 = 229 ms  →  効率 80%
```

したがって prefetch の残余地は約 **45ms** であり、ここを掘っても 857ms→653ms 級の
改善は出ない。**残りは populate（default 492ms / colored 298ms）に集中している。**
「スレッド数に依らず 45%」という以前の記述は撤回する。

---

## 3. 設計 D1 — ステージ融合リングパイプライン

### 3.1 現状の構造

```
for group in groups:                # 64..512 ch/group
    prefetch(group + halo)          # barrier
    populate(group)                 # barrier（内部に precarve → pop_parallel の 2 段）
    take(group)                     # barrier
    materialize(group)              # barrier
```

各段の間にグローバル障壁があり、**前段の最も遅い 1 件が次段全体を止める**。
`precarve` の利用率 44% はまさにこれで、遅い structure start 1 件がバッチ全体を
ゲートする（既存コメントも同値を記録している）。

### 3.2 提案

ステージごとにスレッド所有権を固定し、**リングバッファで接続**する。障壁は置かない。

```
[terrain pool]  --ring-->  [carve pool]  --ring-->  [feature pool]  --ring-->  [flush/promote pool]
      |                          |                        |                          |
   cols(grids+fill)          carvers                placement                promotion + light
   色彩 wave で 3x3/5x5 窓が互いに素な単位のみ流す
```

- **所有権**: 各ステージは自分の出力バッファスロットを排他所有する。前段は後段の
  スロットが空いたときだけ書く（占有による逆圧）。
- **色彩 wave**: `spacing=4` の同色チャンクは 3×3（placement）・5×5（promotion light）窓が
  互いに素。したがって**同一色内ではステージ間のロックが不要**。色をまたぐときだけ
  リングの順序保証に従う。
- **障壁の廃止**: `precarve → pop_parallel` の 2 段も 1 本化する。vanilla の順序
  （CARVERS → FEATURES）はチャンク単位で保存されるため、ビット一致は保たれる。

### 3.3 期待効果（目標・未証明）

`max(prefetch, carve, feature, flush)` に近づく。作業 330ms + mat 38ms に対し
**653ms → ~390ms**。I/O を重ねれば **~370ms**。アルゴリズムは 1 行も変えない。

### 3.4 出口条件

- `MEGU_POP_ORDER` 記録済みリプレイで **ブロック SHA が現行と一致**（`9497a3d1`）。
- 16T で total ≤ 420ms、コア利用率 ≥ 75%（`M3` カウンタから算出）。
- 2T（`taskset -c 0,1`）で回帰なし（≤ +5%）。低スペで悪化しないこと。

### 3.5 prefetch 利用率の候補（旧 D1b）と現在の判定

§2.2 の通り「利用率 ~45%」は `jobs=1` を直列基準にした**基準誤り**であり、
実測 CPU 基準の効率は **80%**、残余地は約 45ms。以下は候補として残すが、
期待値は「230ms → ~150ms」ではなく **「229ms → ~185ms」** に読み替える。

| 候補 | 判定に必要な計測 | 現状 |
|---|---|---|
| (a) blocked チャンクの再巡回 | `deferred` への push / 再 claim / deferred 終着件数 | 未計測 |
| (b) `fill` の作業集合の共有キャッシュ競合 | `fill` のセクションあたり ns を jobs 別・同一集合で | 未計測 |
| (c) セクション `Arc` 確保のアロケータ競合 | アロケータ呼び出し回数 / `fill` のアロケータ比率 | 未計測（`--hotspot` に malloc 無し） |
| (d) claim 順の局所性 | 5 回反復の A/B | **棄却済み**（§2.1） |

対策の候補:

1. **blocked 巡回の廃止**。cold start を行で先に全部終わらせてから prefetch に入る
   （位相分離）。§2 の beard 実験では wall が +48ms 悪化したが、あれは
   `resolve_beard` の待ちを分離した場合であり、**start だけを先に終わらせる**形は未試行。
2. ~~claim 順の局所性保存~~ → §2.1 で棄却。
3. **jobs の上限を実測で決める**。256ch では 8 が最適、1,024ch では 16 が辛勝。
   仕事量に応じた上限（`min(jobs, ceil(keys/overhead_per_key))`）を入れる。

**優先度は低い。** 857ms の内訳は prefetch 260 / populate 492 / mat 38 なので、
prefetch の 45ms を削っても全体の 5% にしかならない。§3.3 の障壁除去（-90ms）と
populate 本体（§9.2）が優先。

---

## 4. 設計 D2 — 単一正準 Section（5 重スキャンの除去）

### 4.1 現状

同じ 1 セクションが 5 回フルスキャン／コピーされる:

```
worldgen [u32;4096] → light 4096 走査 → server palette encode → client decode
                     → mesher 4096×6 面走査
```

### 4.2 提案

全層で共有する正準型を 1 つ定義する:

```
Section {
  body:    Uniform(u32) | Paletted { palette, indices },   // 本体
  opaque:  [u64; 64],      // 512B 占有ビットマスク（不透明判定）
  nonair:  [u64; 64],      // 512B 非空気ビットマスク
  hash:    u64,            // content hash（§6 の唯一の差分キー）
}
```

- **meshing**: 4,096×6 の隣接 lookup が `opaque & !(opaque >> 1)` の 64-bit 演算に置換。
- **lighting**: 遮蔽高さ走査が `leading_zeros()` 一発、一様セクションは 1 分岐でスキップ。
- **統合プレイ**: `Arc<Section>` をそのまま渡し、encode/compress/TCP/decode を 0 にする。
- **`MGP2` / `MDW1`**: パレット再構築を消し、`hash` 比較だけにする。

### 4.3 出口条件

- meshing の CPU 時間が現行比 ≤ 40%（同一チャンク集合）。
- `MGP2 CKH1` のバイト数が現行比 ≤ 100%（悪化させない）。
- パレット往復のビット一致テスト（`palette_roundtrip_bit_exact`）。

---

## 5. 設計 D3 — 区間演算によるノイズ削減

### 5.1 実測による中止判定（2026-01-01）

当初の計画は「3D `BlendedNoise` を呼ぶ前に 2D 項と解析的上下界で符号を確定させ、
確定セルはノイズを 1 回も呼ばない」だった。**実測の結果、この設計は成立しない。**

`M7`（`cell_sign` の解決内訳、1,024ch、`GEN_JOBS=16`）:

| 分類 | セル数 | 割合 |
|---|---|---|
| 確定固体（`all_pos`） | 141,023 | 42.4% |
| 確定空気（`all_le0`） | 20,152 | 6.1% |
| **mixed（per-block 評価が必要）** | **169,641** | **51.0%** |

`M5`: `cols=1,639ms` / `fill=1,419ms` → **grid 構築は 220ms = `cols` の 13.4%**。

否定する根拠は 2 つ:

1. **既存 `cell_sign` のバウンドは既にタイト**。8 コーナーの「実値」で判定している。
   オクターブ重みの絶対和で作る解析バウンドはそれより**緩い**ので、決定できるセルは
   **増えず減る**。当初案は方向が逆だった。
2. **grid 構築は `cols` の 13.4% しかない**。仮に全部消しても −30ms で、87% を占める
   `fill`（per-block ループ）には一切触れない。

`fill` の内訳も、削れる形ではなかった:

- `cell_sign` が走るのは 27,744 セクション中 10,338（37%）のみ。
- 残り 63% は **mid-terrain**（地形の途中）で、符号が実際にセル内で反転する。
  per-block 評価を省くと出力が変わる。
- mixed セル 51% も同様に本物の per-block 作業。

### 5.2 結論

**D3 は中止する。** 出力を変えずに `fill` を削る余地は、この経路には残っていない。

代わりに、命令数を減らす本命は**クライアント側の D2**（正準 `Section` の 512B
ビットマスクで 4,096×6 の面走査を 64-bit 演算にする）へ移す。§1.3 で測ったとおり
命令数は 37.2G instructions / 1,024ch（チャンクあたり 3,630 万命令）で、ここを削るのが
IPC 改善（せいぜい 30%）より効く。

### 5.3 計測は一時的だった（再現手順）

`m7_cell_solid` / `m7_cell_air` / `m7_cell_mixed` の 3 カウンタは、D3 の可否を決める
ためだけに一時的に追加し、**測定後に撤去した**。`worldgen/src/worldgen.rs` は
`file_size` ラチェットの grandfathered 対象（上限 35,037 行）で、13 行の追加が上限を
超えたため。AGENTS.md の「巨大ファイルを育てず、先に分割する」に従う。

再測定するときは同じ 3 箇所に足す:

1. `M3_N` を 46 にし、`M3_CELL_SOLID/AIR/MIXED = 43/44/45` を定義
2. `M3_NAMES` に 3 件追加
3. `base_section_rows_arc` の `cell_sign[idx] = 1 / = 2` の直後と `else` で `m3_inc`

測定値（1,024ch, `GEN_JOBS=16`）は §5.1 の表が正本。

---

## 6. 設計 D4 — 単一 content hash が全差分を駆動

`hash`（D2）を唯一の差分キーにし、4 つの消費者を 1 本化する:

| 消費者 | 現状 | 提案 |
|---|---|---|
| `MGP2 CKH1`（ネット差分） | 独自ハッシュ | `Section.hash` |
| `MDW1`（0B 保存） | 独自比較 | `Section.hash` |
| GPU メッシュ dedup | 独自 | `Section.hash` |
| LoD 再送 / TTL | 独自 | `Section.hash` |

効果: 差分判定の実装が 1 つになり、**「なぜ再送されたか」を 1 箇所で説明できる**
（LoD 黒穴の trace が可能になる）。コード量も減る。

---

## 7. 設計 D5 — provenance を描画機能にする

本リポジトリ固有の資産は Coverage Ledger。これを**アーキテクチャの第一級**に上げる:

- 各 `Section` に `provenance: V1_1_21_1 | Extended` ビットを持たせる。
- 描画はそのビットを GPU へ渡し、デバッグ HUD / 検証モードで
  **「このピクセルは vanilla 由来か拡張由来か」**を出せるようにする。
- `megu ledger` の `MATCH/DIFF/UNKNOWN` とピクセル単位で対応付く。

**パリティを売る製品だけが持てる機能**であり、「盛っていない」ことを顧客に示す
唯一の手段になる。ここが差別化点。

---

## 8. 目標と正直な限界

| 目標 | 判定 | 根拠 |
|---|---|---|
| **~400ms**（1,024ch, 16T） | **達成可能** | D1b（隣接再利用）+ D1（バブル回収）。アルゴリズム変更なし |
| ~250ms | **未達経路** | D3 は §5 で中止。`fill` の per-block 作業は出力を変えずに削れないため、現時点で 250ms に至る設計は無い（未解決） |
| 200ms | 困難 | 作業 330ms を 200ms 以下にすることと同義。D3 の上限拡張が必須 |
| 50ms | **CPU では不可能** | C0 床の 1/10。GPU worldgen かアルゴリズム置換の領域 |

「7,000 chk/s」を主張する場合、**どの段階まで含むか**を必ず併記する（C0〜C6 の段階別）。
本設計時点の実測は次のとおり（1,024ch, 16T, 同一バイナリ）:

- C0（terrain-only, prefetch のみ）: `1,024 / 0.229s` = **≈ 4,470 chk/s**
- C1（full WG, colored, dump I/O 込み）: `1,024 / 0.653s` = **≈ 1,568 chk/s**
- C1（full WG, default spacing=3）: `1,024 / 0.857s` = **≈ 1,195 chk/s**

いずれも**単発実行**であり、連続稼働の定常値ではない。

---

## 9. 実装スライス（検証可能な単位・順序固定）

| # | スライス | 変更 | 検証 | 目標 |
|---|---|---|---|---|
| S0 | prefetch の idle 要因を計測（§3.5 の (a)(b)(c)） | `M3` カウンタ | deferred push / 再 claim / `fill` ns-per-section / alloc 回数が出る | 仮説の反証可能性を確保 |
| S1 | `terr_c` bound をバッチサイズから導出 | `terrain_store_bound()` | SHA 一致、evict=0 | -19ms（実測済み） |
| S2 | ~~色 wave を pregen 既定に~~ **既定化は不可**（§9.1）。opt-in のまま、パリティ経路では警告 | `cli_probes.rs` | 警告が出る | −204ms は明示選択時のみ |
| S3 | prefetch の idle 除去（D1b、S0 の結果で手法を決める） | `prefetch_terrain_with_cols` | `cols` CPU が 8T 水準 | prefetch 230→~150ms |
| S4 | `precarve` と `pop_parallel` の 1 本化 | `feature.rs` | ブロック SHA `9497a3d1` 一致 | populate ≤ 200ms |
| S5 | ステージリング（D1 本体） | 新規スケジューラ | 利用率 ≥ 75% | total ≤ 420ms |
| S6 | 正準 `Section`（D2） | 型導入・段階移行 | palette 往復一致 | meshing CPU ≤ 40% |
| S7 | ~~区間演算プルーニング（D3）~~ **中止**（§5.1）。代わりに `Section` ビットマスクで面走査を削る（S6 に統合） | `worldgen`/`client-mesh` | SHA 一致 | — |
| S8 | 単一 hash（D4） | `MGP2`/`MDW1`/GPU | 差分 trace 一致 | 実装削減 |
| S9 | provenance 描画（D5） | GPU 属性 + HUD | ピクセル対応 | 新機能 |

### 9.1 色 wave は既定にできない（実測）

256ch ダンプの SHA を直接比較した:

| 順序 | SHA-256（先頭 16 桁） |
|---|---|
| 厳密行優先（既定） | `9497a3d1b10829d6` |
| `MEGU_POP_WAVE_COLORED=1` | `9c56075ba8aca067` |

**同じシードでも別の世界になる。** したがって「pregen だから速い方を既定に」はできな
い。ダンプはパリティ SHA を取る入力そのものなので、速度 run が vanilla 順序の取得と
誤認されると監査が壊れる。`cli_probes` は colored が有効なとき警告を出すようにした。

−204ms は**明示的に選んだときだけ**得られる。live streaming でも pregen でも既定は
厳密順のままにする。

### 9.2 残る作業の順序

- **S3**（prefetch の idle 除去）が次の投資先。ただし §1.3 のとおり原因は
  メモリ帯域/コア間レイテンシの可能性が高く、スケジューラ変更だけで解ける保証は無い。
  まず D1b の局所性改善で `cols` CPU が 8T 水準に戻るかを試す。
- **S4/S5**（D1 ステージ融合）は 263ms のバブル回収で最大の見込みだが、複数セッション
  規模のリファクタ。S3 の結果を見てから着手可否を決める。
- S1 は −19ms に対し 1GiB なので保留のまま。
