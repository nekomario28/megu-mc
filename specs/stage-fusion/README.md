# ステージ融合パイプライン設計（v2・決定ログ）

対象: worldgen / chunk pipeline の**実測されたボトルネックの除去**。

この文書は「提案」ではなく**決定ログ**である。何を測り、何を棄却し、何がまだ開いているかを
記録する。数値は §1 の条件での実測。目標値は §8 で「未証明 / 不可能」を明記する。

読み方: **§0 だけで現在地が分かる。** §1 以降は根拠。§2 は再探索防止の棄却一覧。

---

## 0. 現状サマリ（最初に読む）

更新: 2026-01-02。ここは結論だけ。根拠は各節。

### 0.1 律速は「製造経路の committer 1 本」

live server + live client の実測（§1.2b、384 chunk / 130 batch）:

| 指標 | 値 |
|---|---|
| 1 chunk あたり | **3.640 ms** |
| スループット | **275 chk/s** |
| `ensure_populated` の占有率 | **99.8%**（3.639 ms/chunk） |
| バッチサイズ | **平均 ~3 chunk** |
| `install` / `take` | 0.0044 / 0.0016 ms/chunk（無視できる） |

**worldgen の速度は committer 1 スレッドの populate が決めている。**

### 0.2 `wgdump` ハーネスの数値は製造の数値ではない

ハーネスは `prefetch → populate → take → materialize` をグループ毎に回す（§3.1）。
製造は `install → populate → take` を committer で回し、その後 section pool へ流す。
**ハーネスには製造に無い障壁が 3 本ある。**

したがってハーネスの 857ms→653ms を改善しても製造は速くならない。過去にこの取り違えで
3 つの最適化が空振りした（§2.1 / §2.3 / §5）。**製造で測れない改善は主張しない。**

### 0.3 棄却済み（再探索しないこと）

| 仮説 | 判定 | 節 |
|---|---|---|
| 区間演算でノイズを削る | 中止。既存 `cell_sign` は実値 8 コーナーで既にタイト | §5 |
| claim 順をタイル局所化 | 棄却。16T で悪化（230.0 vs 229.5ms）、8T で −1.4% | §2.1 |
| 「コア利用率 45%」 | 基準誤り。`jobs=1` 基準をやめると 81% | §2.2 |
| 優先度つき feature マージ | 棄却。書き込みの 24% が既存セルを踏む | §2.3 |
| 障壁除去で 653→430ms | 撤回。ハーネス固有の障壁を回収対象に含めていた | §3.3 |
| 並列化だけで 200ms | 不可能。全 CPU 5,304ms ÷ 16 = 下限 332ms | §2.4 |

### 0.4 開いている作業

1. **committer の populate を 3.64ms/chunk から下げる**（最優先）。バッチが ~3 chunk なので
   `PopulateMode::Parallel` が `precarve` バリアと pool 起動を毎回払う。バッチ拡大は
   1 tick の generator-lock 保持とトレードオフなので、単純な拡大では解けない。
2. **MDW1 の `base_state: 0` 固定**（§2.5）。`MEGU_SAVE_FORMAT=mdw1` でサーバーが panic する。
   掘削を表現できない**意味論**の問題で、要判断。場当たりな patch は入れない。
3. **D2（単一正準 Section）未着手**（§4）。全層の 5 重スキャンを 1 つに畳む案。

### 0.5 計測の手順

```
# 製造（committer の内訳）。実サーバー + 実クライアントで負荷をかける
MEGU_STREAM_PROFILE=1 target/profiling/megu --server --port <p> --world <dir>
target/profiling/megu-client-gpu --connect 127.0.0.1:<p> --username <n> --vsync off

# ハーネス（16 コア集約・製造とは別物）
MEGU_WG_DUMP_N=32 MEGU_M3_PROFILE=1 MEGU_GEN_JOBS=16 MEGU_WG_DUMP=/tmp/t.bin \
  target/profiling/megu

# 事前チェック
tools/megu preflight && tools/cargo_memsafe.sh build --profile profiling --bin megu
```

SHA 参照値（条件を揃えないと比較が壊れる。§9.1）:

| 条件 | `DUMP_N` | SHA-256（先頭 16 桁） |
|---|---|---|
| full WG | 16 | `9497a3d1b10829d6` |
| terrain-only（`NOFEAT`+`NOCARVE`） | 16 | `6def13f1d079880` |
| full WG + colored wave | 16 | `9c56075ba8aca067` |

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
  ただし **vanilla の population 順と異なる SHA** になる（`9497a3d1` vs `9c56075b`、§0.5）。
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

### 1.2b 製造経路の実測（初回・2026-01-02）

`MEGU_STREAM_PROFILE=1` を追加し、`src/stream_gen.rs` の committer が
`install_prefetched` / `ensure_populated_batch` / `take_columns_sections_batch` に
費やした時間を直接測った。実サーバー（`target/profiling/megu --server`）に
`megu-client-gpu` を Xvfb 経由で接続し、view distance 8 で 384 chunk 配信。

| 指標 | 製造（live, 384ch, 130 batch） |
|---|---|
| committer 合計 | 1,397.7 ms |
| 1 chunk あたり | **3.640 ms** |
| スループット | **275 chk/s** |
| `install` | 1.7 ms 合計（0.0044 ms/chunk） |
| `ensure_populated` | **1,395.4 ms 合計 = 99.8%**（3.639 ms/chunk） |
| `take` | 0.6 ms 合計（0.0016 ms/chunk） |
| バッチあたり | **約 3 chunk** |

**これが製造の律速である。** ハーネスの 0.84 ms/chunk（16 コア集約）に対し、
製造は committer 単一スレッドで 3.64 ms/chunk。`install` と `take` は無視できる。

注目すべきは **1 バッチ ≈ 3 chunk** という小ささ。`PopulateMode::Parallel` は
3 chunk のために毎回 `precarve` バリアと pool 起動を払う。バッチを大きくすると
1 ティックのロック保持が伸びるという設計上のトレードオフがあり（`stream_gen` の
モジュールコメント）、単純に増やせばよいわけではない。

`MEGU_STREAM_PROFILE=1` は既定 off（env が無ければ `sp_on()` が false で計測ゼロ）。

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
| **利用率がスレッド数に依らず ~45%** | §1.3。8T 3.6/8、16T 6.9/16。原因はメモリ帯域かコア間レイテンシと考えた（`cache-misses` +14% では 43% のサイクル増を説明できず、`--hotspot` に futex/malloc も無い） | **基準誤り**（§2.2 で訂正。実測 CPU 基準では 81%） |
| **D3 区間演算プルーニング** | §5.1。既存 `cell_sign` は実値 8 コーナーで既にタイト（決定率 48%、mixed 51%）。grid 構築は `cols` の 13.4% のみ | **中止**（下記 §5） |
| **D1b claim 順の局所化** | §2.1。tile-local 位相順（tile 8 / ジョブ連動 8–32）を実装し 5 回反復で比較。16T: prefetch 229.5→230.0ms、`cols` 1,575→1,589ms（悪化）。8T: 289.6→285.2ms、1,050→1,035ms（−1.4%）。jobs=1 と 16 は SHA `6def13f1` で一致、pristine とも一致 | **棄却**。grid copy の供給元局所性は律速ではない |
| **prefetch の利用率 ~45%（=バブル大）** | §2.2。`jobs=1` を直列基準にすると 8T 3.6×/16T 6.9× に見えるが、jobs=1 は CPU 以外の要因で遅い。**実測 CPU 基準**（`cols`+`fill` = 2,950ms ÷ 16 = 184ms）では実測 229ms = **80% 効率** | **基準誤り**。prefetch の余地は ~45ms のみ |
| **優先度つきマージ（順不同 + ordinal）** | §2.3。1,049,812 書き込み中、既存セルへの上書き **24.1%**、値を変える上書き **16.9%**。競合は希少ではない | **中止**。順序は読み可視性と書き込み競合の両方に効く |
| **並列化だけで 200ms / 50ms** | §2.4。全 CPU 5,304ms ÷ 16 = **下限 332ms**。200ms には CPU 仕事 -40% が必要 | **不可能**。計算を消す設計が必須 |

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

### 2.3 棄却: 優先度つきマージ（「競合は希少」という前提が偽）

仮説: vanilla の行優先 `max_lvl=146` は「競合セルをどの feature が勝つか」の順序保証の
ために深い。各書き込みに vanilla 順位（ordinal）を持たせ、順不同で実行して
**ordinal が小さい方が勝つ**とすれば、出力を bit 一致させたまま DAG を浅くできる。

これを判定するため `FeatBucket::merge_section_owned` と `insert` に一時カウンタを入れ、
1,024ch の全 feature 書き込みを測定（1,049,812 書き込み）。

| 指標 | default | colored |
|---|---|---|
| 書き込み総数 | 1,049,812 | 1,049,811 |
| 既存セルへの上書き | 253,485（**24.1%**） | 258,348（**24.6%**） |
| 値を変える上書き | 176,897（**16.9%**） | 181,777（**17.3%**） |

**競合は希少ではなく、4 回に 1 回。** 1,024ch あたり約 17.3 万セルが「順序で最終値が
変わる」セルであり、1 チャンクあたり約 173 セル。したがって:

- ordinal の保持は「例外処理」では済まず、**全書き込みの 1/4 に対する通常経路**になる。
  セルごとに順位を持つ設計は、`FeatBucket` の密配列に対して 2 バイト/書き込みセルの
  追加帯域を要求する（放置すると 1,024ch で数十 MB 級）。
- さらに順序依存は**書き込みだけではない**。feature は配置可否を近傍ブロックの
  *読み* で判定するため、順序を変えれば「まだ置かれていない隣の原木が見える」形で
  結果が変わる。書き込み競合を完全に解決しても、この読み可視性は残る。

判定: **中止**。「競合が希少だから安く解決できる」という費用対効果の前提が実測で否定された。
順序は読み可視性と書き込み競合の両方に効いており、`max_lvl` の深さは
**vanilla の意味論そのもの**である。順序を守らずに同じ出力を得る近道は無い。

（測定手順は再現可能な形で残す: `FeatBucket::merge_section_owned` の `dst[i] = st` 直前で
`dst[i] != FEAT_EMPTY` を数え、`MEGU_FEAT_CONFLICT` で有効化、ダンプ末尾で集計打印。
注意: `insert` だけを計測すると **0 件**に見える。feature 本体は `merge_section_owned` の
直接書き込みを通るため。初回計測はこの罠で誤って 0 を得た。）

### 2.4 理論下限 — 「200ms / 50ms」は並列化では届かない

colored アーム（1,024ch, 16T）の実測 CPU 合計は
`prefetch 2,575 + precarve 913 + pop_parallel 1,778 + mat 38 = 5,304 ms`。
16 コアで完全に割り切れた場合の下限は **332 ms**（+ dump I/O）。

| 目標 | 必要なこと | 判定 |
|---|---|---|
| 857 → 653ms | 達成済み（colored 既定化は不可、§9.1） | — |
| 653 → ~580ms | 障壁除去のみ（§3.3）。製造側に実在する障壁は 1 本だけ | 到達可能圏 |
| ~~653 → ~430ms~~ | **撤回**（§3.3）。ハーネス固有の障壁を含んでいた | — |
| **653 → 200ms** | 下限 332ms を下回るので **CPU 仕事を -40%** する必要がある | 並列化では不可能 |
| **653 → 50ms** | -90%。現行アルゴリズムでは非現実的 | 不可能 |

つまり **857→200ms は「速くする」問題ではなく「計算を消す」問題**であり、
削るべき対象は実測で確定している:

1. `fill` 1,373 CPU-ms（地形セクション充填）
2. 密度ノイズ `BlendedNoise`/`Perlin` = 全 CPU の 26.7%（§5.1 の D3 は棄却済みだが、
   削る対象としてのノイズ自体は依然最大）
3. `pop_parallel` 1,778 CPU-ms（feature 配置本体）

### 2.5 実測中に見つけた製造側の欠陥（未修正・要判断）

`MEGU_SAVE_FORMAT=mdw1` で実サーバーを起動したところ、クライアント未接続のまま
tick スレッドが panic した:

```
[FATAL] tick thread panicked: encode_chunk_delta contract violated:
        chunk-delta edit at 4302 is a no-op; exiting so the server restarts
```

機構は特定済み:

- [`state-store/src/delta_world.rs:499`] の `validate_chunk_delta` は
  `base_state == new_state` を `DeltaError::NoOpEdit` として拒否する。
- [`src/persistence/delta_save.rs:85`] は overlay の全エントリについて
  `base_state: 0` 固定で `BlockDeltaEdit` を作る。
- overlay に「空気（0）に置き換えた」エントリが入ると `base=0, new=0` になり
  必ず `NoOpEdit` になる。

**これは単なる番兵の不備ではなく、`base_state: 0` 固定という意味論の問題である。**
worldgen の石を掘って空気にしたセルは「base=石, new=空気」でなければ復元できないが、
現状の MDW1 書き出しは base を空気と仮定している。つまり
**「掘削」を表現できない可能性がある**。既定の保存形式では再現しない（既定形式で
実サーバー＋実クライアント接続は正常動作）。オプトイン経路の欠陥として記録し、
保存形式の意味論を決める前に場当たりな patch は入れない。

---

## 3. 設計 D1 — ステージ融合リングパイプライン

### 3.1 現状の構造

**計測ハーネス（`wgdump`）の構造:**

```
for group in groups:                # 64..512 ch/group
    prefetch(group + halo)          # barrier
    populate(group)                 # barrier（内部に precarve → pop_parallel の 2 段）
    take(group)                     # barrier
    materialize(group)              # barrier
```

**製造経路の構造（`src/stream_gen.rs` の `commit_batch`）:**

```
install_prefetched(batch)
ensure_populated_batch(batch, Parallel)   # 内部に precarve → pop_parallel の 2 段
take_columns_sections_batch(batch)
  -> section_pool.submit_with_sections()   # ここから先は非同期・連続
```

**製造経路には `mat` 段もグループ障壁も無い。** チャンクは section pool へ
submit され次第流れ、次のバッチの prefetch は別経路で走る。したがって
§3.1 の 4 段バリア図は**ハーネスの性質**であり、製造側の障壁は
`precarve → pop_parallel` の **1 本だけ**。

この区別は重要で、ハーネスの `mat` 38ms とグループ境界の待ちは製造には存在しない。
**ハーネスの bubble（~220ms）を根拠に障壁除去を設計してはいけない。**
製造側で実在するのは `precarve` の bubble（ハーネス実測で 72ms / 653ms）だけである。

`precarve` の利用率 44% は、遅い structure start 1 件がバッチ全体をゲートするため
（既存コメントも同値を記録している）。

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

### 3.3 期待効果（§3.1 の修正を反映・未証明）

**製造側で実在する障壁は `precarve → pop_parallel` の 1 本だけ**なので、
リング化で回収できる上限はハーネス実測の `precarve` bubble = **72ms**（colored）。
§3.1 旧記述の「~220ms」はハーネス固有（`mat` とグループ境界）を含んでおり**撤回**。

- 製造側の上限: populate 内の 2 段を 1 本化して `pop_parallel`(174ms) に
  `precarve`(129ms) を吸収 → **653ms → ~580ms** 程度。
- ハーネスでしか測れない部分を除くと、障壁除去の価値は**全体の ~11%**しかない。

したがって「並列化で 430ms」という目標も**撤回**する。§2.4 の下限 332ms は変わらないが、
障壁を全部消しても 580ms 止まりで、200ms には依然として CPU 仕事 -40% が必要。

### 3.4 出口条件

- ブロック SHA が現行と一致（terrain-only は `6def13f1`、full は `9497a3d1`）。
- **製造経路**で測ること: `wgdump` の改善を製造の改善と主張しない（§3.1）。
  指標は live server の MSPT と、`perf-lab --chunk-stages` の製造相当値。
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
| **~580ms**（1,024ch, 16T） | **達成可能** | §3.3。製造側に実在する障壁は `precarve → pop_parallel` の 1 本のみ（72ms） |
| ~430ms | **撤回** | 旧見積りはハーネス固有の `mat` とグループ障壁を回収対象に含めていた（§3.1） |
| ~250ms | **未達経路** | D3 は §5 で中止、優先度マージは §2.3 で中止。`fill` の per-block 作業は出力を変えずに削れないため、現時点で 250ms に至る設計は無い（未解決） |
| 200ms | **計算削減が必須** | 下限 332ms を下回る。CPU 仕事を -40% しない限り不可能（§2.4） |
| 50ms | **CPU では不可能** | C0 床の 1/10。GPU worldgen かアルゴリズム置換の領域 |

**重要な整理**: 「857→200ms」は並列化の課題ではなく **CPU 仕事量 5,304ms を削る**課題である
（§2.4）。並列化で回収できる余地は `precarve` の 72ms のみ。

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
| S3 | ~~prefetch の idle 除去（D1b）~~ **棄却**（§2.1）。prefetch の余地は ~45ms のみ（§2.2） | — | — | — |
| **P0** | **committer の populate を 3.64ms/chunk から下げる**（§1.2b） | `stream_gen.rs` / `feature.rs` | `MEGU_STREAM_PROFILE=1` で製造実測 | 製造 275 → 600 chk/s |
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

**SHA 参照値（取り違え防止）**。条件が違えば SHA も違うので、比較時は必ず条件を揃える:

| 条件 | `DUMP_N` | SHA-256（先頭 16 桁） |
|---|---|---|
| full WG（feature/carve あり） | 16 | `9497a3d1b10829d6` |
| terrain-only（`NOFEAT`+`NOCARVE`） | 16 | `6def13f1d079880` |
| full WG + colored wave | 16 | `9c56075ba8aca067` |

full WG の `9497a3d1` は `GEN_JOBS=1` と `16` で一致する（順序非依存の確認になる）。

**同じシードでも別の世界になる。** したがって「pregen だから速い方を既定に」はできな
い。ダンプはパリティ SHA を取る入力そのものなので、速度 run が vanilla 順序の取得と
誤認されると監査が壊れる。`cli_probes` は colored が有効なとき警告を出すようにした。

−204ms は**明示的に選んだときだけ**得られる。live streaming でも pregen でも既定は
厳密順のままにする。

### 9.2 残る作業の順序（2026-01-02 改訂）

**最優先は製造経路の committer**（§1.2b）。ハーネスの最適化は製造に効かない（§0.2）。

- **P0: committer の `ensure_populated` 3.64ms/chunk を下げる。**バッチが平均 ~3 chunk
  なので、`PopulateMode::Parallel` が `precarve` バリアと pool 起動を毎回払っている。
  選択肢は (a) pool をバッチ跨ぎで常駐させる、(b) 小バッチ用にバリア無しの直列経路を
  持つ、(c) 1 tick のロック保持上限を守ったままバッチを広げる。**必ず製造経路で測る**
  （`MEGU_STREAM_PROFILE=1`）。
- **P1: MDW1 の `base_state: 0` 固定を決着させる**（§2.5）。保存形式の意味論なので、
  実装より先に「掘削をどう表現するか」を決める。
- **P2: D2（単一正準 Section）**（§4）。全層の 5 重スキャンを畳む。効果は meshing と
  light と通信にまたがるので、製造側の populate とは独立に効く。
- ハーネス側（S3/S5）は P0 の結果を見てから。prefetch の余地は ~45ms（§2.2）しかない。
- S1 は −19ms に対し 1GiB なので保留のまま。
