# tools

診断・固定具の道具。どれも「推測せずに測る」ためのもので、対象を1つに絞るか、
比較を成立させる条件を明示する役割を持つ。

## 目的別の入口（まずここ）

道具は「何を知りたいか」で選ぶ。網羅的な一覧は下の表が持つ。ここは入口だけを示し、
同じことを2箇所に書かない。

| 知りたいこと | 走らせるもの |
|---|---|
| このチェックアウトで何が動くか（ビルドもDLもせず数秒） | `python3 tools/dev_check.py` — `OK`/`MISSING`/`NOT_CHECKED`/`ERROR` と、次に打つコマンドを出す。何を実行し何をしなかったかも各行に書く |
| Python だけで走る検査（jar/JDK/Cargo 不要。`layers_gate_test.py` だけ depsgx 必須） | 正規の一覧は `grep -E '^python3 tests/' tests/verify.sh`。段と前提クラスは [tests/README.md](../tests/README.md) |
| Rust を絞って回す／全体を回す | `cargo test --offline --locked -j 2 -- --test-threads=1`（絞るときは filter、並列は `--test-threads=8`）。ビルド成果物から実行ファイルを取るのは `cargo_executable.py`（CI と同じ経路）。CI 専用の native×Rust の対を**実行されたことまで**確かめるのは `native_cargo_gate.py`（filter が0件でも cargo は exit 0 を返すため）|
| 並列 cargo でメモリを食い潰さない | `bash tools/cargo_memsafe.sh <cargo-args>` — `flock` のスロット（既定1、`MEGU_CARGO_SLOTS`）で cargo を直列化し、`CARGO_BUILD_JOBS`（既定4）で rustc の並列度を制限する。複数 worktree を同時に回す機械向け |
| ビルド不要のゲートを一括で回す | `python3 tools/run_fast_gates.py` — 111 本を並列実行し、1本ごとに `PASS/FAIL` と経過ミリ秒、最後に `111/111 passed` を出す。1本でも落ちれば exit 1（2026-12-23 の `main` で 111/111 PASS）|
| 全範囲 worldgen の 0 差を測る | `python3 tools/m2_worldgen_parity_proof.py --compare <native-root> <megu-root> --jar <server.jar> --megu-binary <megu> --out <receipt.json>` と `--verify-receipt` — 期待集合（biome・structure・dimension・y 窓）は毎回導入済み datapack から導出する。2026-12-23 の receipt は **85,065,728 / 85,065,728 セル・970 chunk・ブロック差 0・ブロックエンティティ差 0**（採取側は Tick 0 の `#minecraft:load` での `tick freeze` ＋ `gamerule spawnChunkRadius 0`、順次 forceload、`DECO` populate order の記録）|
| 実体物理が bytecode に合っているか | `python3 tools/entity_physics_oracle.py --audit` — jar 不要の hermetic ゲートで、`31 pinned facts, 0 tracked gaps` を要求する（2026-12-23 の実測）。jar を読むのは `--extract --jar <server.jar> [--check-pinned]` だけで、pinned 値と食い違えば fail |
| 見た目の captured corpus を判定する | `python3 tools/visual_parity_ci_gate.py` — `client-gpu` が書いた 6 シーンの PNG と `.meta.json` を `pixel_parity.py` 経由で読み、provenance の無い画素・白飛び・夜昼同一・atlas 未参照の HUD フレームを赤にする。adapter 不在は `skip.json` の明示 opt-in のときだけ許す |
| ネイティブ installer の install／upgrade | `python3 tools/native_launcher_qa.py` — prebuilt installer と platform の prebuilt ペイロードだけで client／prism の新規 install・その場 upgrade・実行ビット／PE ヘッダを4段で回す（cargo・rustc・java・ネットワークは使わない）|
| 層・依存・負債のゲート | `python3 tests/layers_gate_test.py` と `bash tools/layers_check.sh`（**depsgx 必須**、CI が固定 revision を入れる）、`bash tools/debt_ratchet.sh` |
| スクラッチ先が tmpfs を埋めていないか | `bash tools/tmp_hygiene.sh --check` — `tools/` 配下の script が `TMPDIR` を無視した `/tmp/...` を直書きしていれば落ちる（`/data/tmp` があればそちらを優先する `TMP_ROOT` の形を要求）。`/tmp` の使用率が `--max-pct`（既定 75%）を超えた場合も落ちる。溜まった自分のスクラッチは `--clean [--dry-run] [--min-age-hours N]`（許可リストの prefix だけ、24時間より新しいものとは socket/fifo/symlink は触らない）|
| ゲートが本当に落ちられるか | `bash tools/mutation_check.sh` — 実装を壊して赤を要求し、ツリーを元に戻したことまで検査する |
| jar 側の oracle（参照実装を実行して照合） | `vanilla_java.py` を土台にした `*_oracle.py` 群。既定は**保存済み参照との照合**で、`--output` を明示したときだけ記録を書き換える。固定 jar と JDK が要る |
| 保存 world / chunk を段ごとに比べる | `chunk_triage.py`（保存 world を直接読む）、`port_triage.py`（port をビルドして dump し triage へ）、`carver_diff.py`（ブロック単位）|
| native capture を取り直す | `sculk_capture.sh`、`*_fixture.sh`、`native_chunk_capture.py`。jar・JDK・（`config_packets.bin` だけは）EULA 同意が要る |
| 構造物1つを capture から manifest 行まで通す | `structure_capture.py`（下の[構造物 capture のレシピ](#構造物-capture-のレシピ)）。候補chunkの確定 → 固定jarで `structures` stage capture → **capture自身の `structures.starts` で start を確認** → `port_triage` → manifest 行 |
| 出自と層の監査 | `provenance_scan.py`（コード共有の測定）、`pack_provenance.py`（同梱 pack と固定 jar の data の距離）、`asset_coverage.py` |
| サーバーディレクトリを準備・起動する | `megu_start.py --dir <dir> [--mc-version 1.21.1\|26.3] --accept-eula` — 既定 `1.21.1`。Python で EULA と `server.properties` を用意し、ビルド済み／PATH 上の `megu-init` があれば `--dir`/`--mc-version`/`--port` を渡して初期化を委譲する。`--dry-run` でも Python 側の初期ファイルは生成する。直接 `megu-init --dry-run` を呼ぶ場合は書き込まない |
| リリース bundle を組む・検査する | `release_bundle.py build --binary <bin> [--extra-binary <path>]... --out-dir <dir> --version <v> --target <triple>` — 標準5バイナリは `megu`（`--binary`）と `megu-client`、`megu-mod-check`、`megu-world-migrate`、`megu-init`（各 `--extra-binary`）。`megu-client-gpu`（Windows は `.exe`）も任意追加可能。公開 CLI `megu_start.py`、`megu_translate.py`、`megu_mods.py` を同梱。member 順・mtime・mode を正規化した tarball＋`release-manifest.json`＋`SHA256SUMS`。`verify --bundle … --manifest … --sums …` は実際の byte と manifest を照合し、Mojang 由来・repo 内部 member を拒否する。`self-test` も利用可能 |
| ビルド済み installer の install 結果を sandbox で検査する | `installer_e2e.py` — `MEGU_E2E_INSTALLER`（未設定なら SKIP を表示して exit 0、ビルドはしない）、`MEGU_E2E_RUNTIME_DIR`、`MEGU_E2E_CLIENT_BIN`/`MEGU_E2E_SERVER_BIN`/`MEGU_E2E_BOOTSTRAP_JAR` で prebuilt 成果物を渡し、fake `.minecraft`/server/portable/Prism ツリーへ install してから installer の Rust validator と同じ契約（runtime 必須 artifact・JSON provenance・datapack manifest 全 member・profile の binary 参照）で検査する。`--self-test` は合成 artifact のみの hermetic 検査、`--keep`/`--sandbox`/`--only` あり。使い方は [docs/installer-e2e.md](../docs/installer-e2e.md) |
| Modrinth から Mod を探して追加する | `python3 tools/megu_mods.py search <query>`、`add <slug> --mods-dir ./mods [--yes\|--dry-run]`、`resolve-deps --mods-dir ./mods [--yes\|--dry-run]`。ダウンロードは明示同意が必要で、サイズと SHA-512（提供時）、SHA-256（提供時）を検証し、HTTPS の `cdn.modrinth.com` のみ許可。標準で内蔵最適化と重複する性能 Mod をスキップ（`add --force` で上書き） |
| クライアントの診断・GPU 起動 | `megu-client-gpu --headless-probe`（GPU 列挙）、`--offline-demo`（内蔵シーン表示）、`--connect <host[:port]>`。`megu-client` のクラッシュ報告フラグは `--crash-report-mode <ask\|auto_crash_only\|off>`、`--report-endpoint <url>`、`--crash-reports-dir <dir>`、`--flush-crash-reports [--confirm-send]` |
| modpack が起動前に動くか判定 | `mod_launcher.py --modpack <pack.mrpack\|.zip\|manifest.json> --mc-version <1.21.1\|26.3>` — DL・起動前に MC 版の一致・自動 skip・native/bytecode 検査を分類する。`megu-mod-check` と同じ判定（exit 0/2/1）。コンテナでは `MEGU_MODPACK`/`MEGU_MC_VERSION` 経由で entrypoint がこれを呼ぶ |
| インストール済み Mod を自動適応・起動判定する | `mod_launcher.py --mods-dir <dir> --auto-adapt [--dry-run] [--json]` または `mod_launcher.py --adapt-mods-dir <dir> [--dry-run] [--json]`（`--auto-adapt` を含意）。`megu-mod-check` の走査と ShimCheck を使い、native bundle / Tier 2 shim / Tier 3 fallback と blocker を計画する。Mod ごとの実行互換性は判定結果で確認する |
| protocol 767 の live wire / 圧縮経路を検査する | `python3 tests/protocol767.py [binary]`（既定 `target/debug/megu`）。隔離した実サーバーで login/config/play を検査し、`0x03` 圧縮しきい値 `256`（圧縮済み・未圧縮）、`1048576`（非圧縮 wrapper）、`-1`（圧縮 packet なし）のフレーム・chunk payload を照合する。実行にはビルド済みサーバーが必要 |
| 版ごとの VersionPack を組む・検査・比較 | `vanilla_data/version_pack.py {build\|verify\|diff}` — vanilla DataGenerator の `--reports` 出力から pack を build（`--version-json` で jar の版情報を取る）、fail-closed `verify`、2 pack 間の packet/registry 差分を `diff` |
| 変更 path から回すべき harness を選ぶ | `parity_cache.py map --paths <files>`（`--git-diff REF`/`--changed-files` も可）。`run --name <oracle> --dep <files>` は oracle 実行を内容 hash で cache する |

## 前提データと生成段階（clone 直後）

**生成データは追跡していない。** `assets/**`・`datapacks/vanilla/`・`config_packets.bin` は
`.gitignore` の対象で、public な `main` の tracked-only checkout には存在しない。
追跡されているのは `datapacks/` の小さな testpack（`testpack`・`rectest`・`modtest` など）と
`tests/data/` の数ファイルだけで、いま何が追跡されているかは
`git ls-files assets tests/data datapacks config_packets.bin` が唯一の正で、
この README はその一覧を持たない。生成 artifact を読む検査は、artifact が無い機械で
「何が無効か」を `NOTICE` として出して緑になる（`vanilla_graphics_facts_gate.py`）か、
理由を印字して skip する（`tests/*_facts_test.py`）。測った範囲は
[tests/README.md](../tests/README.md)。

`vanilla_data/gen_vanilla_data.sh` は**自分の jar から作り直す**経路で、その出力
（`assets/block_states_1211.json` など）は追跡されない。

**2つの段を混ぜない。** 比較の相手は「保存済み参照」（tracked な fixture・保存 world）で、
これはリポジトリが持つ。それを作り直すのが「生成段」で、固定 jar（sha1）・JDK・
`config_packets.bin` のための EULA 同意が要る。jar は再配布しない。同意は自動で取らず、
`dev_check.py` も jar を落とさない・展開しない・実行しない。

## 固定具（参照 world と port の dump を作る）

| 道具 | 何をするか |
|---|---|
| `vanilla_src.sh <official class...>` | 固定1.21.1 jar を**ソースに逆コンパイル**して読む（`javap` はオフセット引用、こちらはアルゴリズムの移植）。公式mappingsで難読名に引き、入れ子jarから本体と入れ子クラスを出す。jar と mappings の SHA-1 を検査し、**repo 内への出力は拒否**する（Mojang のコードは読解用で、再配布しない）。既定の出力は `~/.cache/megu-work/mc121/src` |
| `structure-oracle/NativeHarness.java` + `FeatureOracle.java` + `feature_oracles.py [<type> --cases <json> [--write] [--cells <path>]]` | 固定 jar の**実 feature クラス**を scripted level で実行し、`scene/oy/seed/wrote/cells/digest/rngProbe` を記録する。cases はデータ（origin 相対の ply・seeds・box）、`class` は registry と一致を assert。port 側は同じ cases を `generic_feature_cases` が読む。失敗時は `GENERIC_CASE_DUMP=<path>` で port セルを出して cell 単位で diff する。契約と**測った限界**（署名済み jar で `ChunkGenerator` を継承できない／`getLevel()` は供給不能／build height 外の scene は不可）は [native oracle の記録](../evidence/gameplay/feature-parity/native-oracle.md) |
| `mineshaft_layout_oracle.py [--jar <server.jar>] [--check <fixture> \| --output <fixture>]` | 固定jarの実normal-mineshaft layoutと、同じnative呼出を境界ごとに分けた実行を照合する。既定はpiece列・非消費RNG状態の数値fixtureを検査し、書換えは明示時だけ。start採否・biome・Mesa・block配置は含まない。[検証境界](../evidence/gameplay/feature-parity/mineshaft-layout-20261113.md) |
| `mineshaft_pipeline_oracle.py [--jar <server.jar>] [--output <fixture>]` | 実native admission・自然Mesaのgeometry・createReferences/manager順・authored配置とRNGを照合。既定は検査だけ、書換えは明示時だけ。自然world全体のparityとは分ける。[検証範囲](../evidence/gameplay/feature-parity/mineshaft-entities-20261113.md) |
| `mineshaft_data_oracle.py [--jar <server.jar>] [--reference-dir <dir> \| --output-dir <dir>]` | native spawner NBT・ContainerEntityの遅延loot NBTとsetterのRNG非消費を検査。既定は比較のみ。完全なnative entity save、loot開封やspawner tickの証明ではない。[境界](../evidence/gameplay/feature-parity/mineshaft-entities-20261113.md) |
| `mineshaft_support_oracle.py [--jar <server.jar>] [--output <asset>]` | 実native FULL-face/CENTER-down/falling判定を既存のname/property translatorで変換・検査する。既定でassetを上書きしない。[入力の境界](../evidence/gameplay/feature-parity/mineshaft-production-20261113.md) |
| `bytecode_probe.sh <class> [pattern]` | 固定した1.21.1 jar から1クラスの `javap -p -c` を出す。公式mappingsで難読名に引き、入れ子jarから取り出す。証拠ページの javap 引用はこれで再現する |
| `feature_order_scan.py [--jar <server.jar>] [--mappings <server.txt>] [--verify-sha1] [--class-prefix P] [pattern]` | 固定jarの `levelgen.feature`/`levelgen.structure` 全クラスを1回の `javap` で走査し、**順序に敏感な反復**（`betweenClosed`/`randomBetweenClosed`/`Direction.values()`/`Plane.HORIZONTAL`/`Sets.newHashSet`/`Util.shuffledCopy` 等）を持つクラスだけを一覧する。「どこに順序の契約があるか」を記憶ではなく jar から列挙するための道具で、既定では何も書き換えない。[監査](../evidence/gameplay/feature-parity/collection-and-iteration-order-audit-20261116.md) |
| `feature_cases/gen.py <type> [--support <block>] [--force]` | 型の cases skeleton を pack と `tests/data/feature_classes_1211.tsv` から生成する（難読クラス名と config は機械的、scene は定型7種）。**型固有の判別 scene は手で足す**（そこが型の本体）。生成物は `tests/feature_cases/<type>.json` |
| `feature_type_coverage.py [--unimplemented] [--overworld]` | pack の configured-feature 型 × `p_cf` の腕 × placed feature の入れ子 × それを参照する biome を静的に数える。**到達されていない型を先に実装しない**ための計測 |
| `p0_2_audit.py [--json]` | P0-2 静的到達性監査。Overworld/Nether/End で実際に到達する `density_function`（ゼロ代替ノードと未対応型を分離）・`noise`・`surface_rule`/`condition`（`biome_is` と `u64` leaf 上限）・`placement_modifier`・`configured_feature`・biome `carvers`/`spawners`/`spawn_costs`・34構造物型を `src/` の parser 腕と突き合わせ、未知到達ノードで exit 1 |
| `kelp_fixture.sh <cx> <cz> [n] [seed]` | 海洋 biome を spawn から離れた場所で forceload し、**正の kelp セルをゲートで要求**してから port と block 単位で diff（0 なら失敗）。forceload は起動後に送る |
| `geode_fixture.sh [cx] [cz] [n] [seed]` | geode を含む vanilla 参照を作る（既定 seed 12 / chunk (0,0) は port の配置 trace で geode が発火することを実測済み）。参照に geode が無ければ失敗し、amethyst_block / budding_amethyst / calcite / smooth_basalt をセル単位で比較する |
| `biome_tree_from_jar.py --jar <server.jar> [--output <tree.json>]` | 固定1.21.1 jar の built-in preset を実クラスに構築させ、気候 RTree を抽出。JDK必須。別jar・不完全な木・jarに無いbiomeを拒否し、成功時だけ出力を置換する。jarとexporterのhashを記録 |
| `container_oracle.py [--jar <server.jar>] [--check <fixture> \| --output <fixture>]` | 固定1.21.1の `Slot.safeInsert` / `ChestMenu.quickMoveStack` を実行する小型oracle。既定は記録済みfixtureとの完全一致検査。別jar・空／途中の出力・参照の欠落は失敗する。検証範囲は[チェストの証拠](../evidence/gameplay/containers/README.md)を参照 |
| `inventory_oracle.py [--jar <server.jar>] [--check <fixture> \| --output <fixture>]` | 固定1.21.1の `Inventory.add` / merge・空き検索を実行する。入力／参照の完全性はcontainerと同じ検査を使う。Playerは生成を迂回した実ServerPlayerをabilities読み出しにだけ使い、entity/worldの実行とはしない。[範囲と再現](../evidence/gameplay/inventory-pickup/README.md)を参照 |
| `surface_scan_oracle.py` | 実1.21.1の`SurfaceSystem.buildSurface`を合成stone/water chunkで実行し、scanのgoldセルを照合する。world/server実行ではない。[範囲](../evidence/foundation/surface-context/README.md)を参照 |
| `surface_condition_oracle.py` | 実1.21.1の`SurfaceRules`条件をsynthetic contextで評価し、stone/water/hole/prelimの入力と結果を全件照合する。chunk/world実行ではない。[範囲](../evidence/foundation/surface-context/README.md)を参照 |
| `surface_extension_oracle.py` | 実1.21.1の`SurfaceSystem.erodedBadlandsExtension`/`frozenOceanExtension`を合成`BlockColumn`で実行し、配置writeを全件照合する。world/server実行ではない。[範囲](../evidence/foundation/surface-context/README.md)を参照 |
| `surface_oracle.py [--jar <server.jar>] [--check <fixture> \| --output <fixture>]` | 固定1.21.1の `SurfaceRules.RuleSource.CODEC` / `BlockState.CODEC` / `Biome` の温度計算を呼ぶ。既定は入力・結果・provenance全体の照合。world／surface contextの実行とは区別する。[範囲と再現](../evidence/foundation/surface-loader/README.md)を参照 |
| `packet_angles_oracle.py` | 固定1.21.1の実 spawn/teleport constructor と head量子化 helper を呼び、角度 byte の入力・結果・provenance を照合する。意図した記録のみ `--output`。[範囲と再現](../evidence/gameplay/entity-angles/README.md)を参照 |
| `primitives_oracle.py` | 実1.21.1のpalette書き出し・StringTag・有限AABB clipを検査。既定は全入力・結果・provenanceを照合し、意図した記録だけ `--output`。worldや任意NBT decoderの検証とは分ける。[範囲](../evidence/foundation/valence-primitives/README.md)を参照 |
| `biome_carver_oracle.py` | 固定1.21.1 jar の datapack から実 `Biome`／`BiomeGenerationSettings` の AIR carver 列を取得し、order込みで照合する。既定は全biomeの完全一致、意図した記録だけ `--output`。[範囲](../evidence/foundation/biome-carvers/README.md)を参照 |
| `aquifer_oracle.py` | 固定1.21.1 jar の datapack を `RegistryDataLoader` に読ませ、実 `NoiseChunk`／`Aquifer` の preliminary surface と chunk 内の流体状態を照合する。既定は入力・結果・出自の全件一致、意図した記録だけ `--output`。[範囲](../evidence/foundation/aquifer/README.md)を参照 |
| `biome_spawn_oracle.py` | 固定1.21.1の実 `Biome.getMobSettings()` からspawners全カテゴリ・weight・spawn_costs・creature probabilityを取得し、全biomeを照合する。意図した記録だけ `--output`。[範囲](../evidence/foundation/biome-spawners/README.md)を参照 |
| `biome_tie_oracle.py` | 固定1.21.1の実 `Climate` 木で、コミット済みのtie-heavy biome点を全件再検索する。thread-localのprevious結果を毎回消してtie順を固定。[範囲](../evidence/foundation/upstream-prs/README.md)を参照 |
| `nextint_oracle.py` | 固定1.21.1の実 `Xoroshiro128PlusPlusRandom`／`WorldgenRandom`／`LegacyRandomSource` で、コミット済み `nextInt(bound)` 列を全行再計算する。jar認証後に実行し、参照値は変更しない。[範囲](../evidence/foundation/upstream-prs/README.md)を参照 |
| `weird_sampler_oracle.py` | 固定1.21.1の実mapper・NormalNoise・WeirdScaledSamplerを呼び、入力／raw f64結果／出自を全件照合する。world全体の検証とは分ける。[範囲と再現](../evidence/foundation/weird-sampler/README.md)を参照 |
| `vanilla_pack_from_jar.sh [dir]` | 同じ固定jarの worldgen JSON・block tag・built-in biome tree をまとめて更新する（JDK必須） |
| `fixture_base.sh [dir]` | 固定具の基点（`CARVER_FIXTURE_BASE`、既定 `$TMP_ROOT/carverfresh`）を組む。`TMP_ROOT` は `TMPDIR` → `/data/tmp`（在れば）→ `/tmp` の順で決まる。jar を sha1 で固定し、worldgen に効く設定をここで明示する。基点が無いと固定具は空振りする |
| `carver_fixture.sh <tag> <cave> <extra> <canyon> [n]` | carver だけを残した world を作り、port と block 単位で diff。`ctl` pack で carver を差し替え |
| `vanilla_sculk_pack.py <jar> <world> --variant veins\|one-patch [--count N] [--height MIN:MAX]` | deep-dark の step 7 を片方だけに絞った datapack を書く（`sculk_vein` と `sculk_patch_deep_dark` は 同じ decorator stream を共有するので、全セル比較ではどちらが動いたか言えない）。port 側にも同じ ファイルを入れる必要がある（script は path を印字するだけで port の pack には触らない）。 fixture 側は `sculk_veins` / `sculk_one_patch` / `sculk_cave_patch` モード |
| `tools/carve-agent/`（`Agent.java` + `CarveLog.java` + `SculkLog.java`、`JAVA_AGENT=` で参照サーバーに載せる） | 固定 jar を ASM で instrument して**native の中間状態**を取る。sculk 用に `SCURSOR r=<round> i=<index> x y z charge decayDelay updateDelay facingMask`（`dmp$a` の `ChargeCursor.update` 入口）と `SCMARK`（呼び出し元）/`SSPREADALL types=<n>`（spread type 数）を出す。`-Dfeaturebox=minX,minY,minZ,maxX,maxY,maxZ` で feature 層の書き込みを `FCELL x y z state=<id> feature=<gi>,<step> chunk=<pop>` としても出る。port 側は対応する `SPC_CURSOR_TRACE` / `SPC_TRACE_ALL` / `FEATURE_WRITE_TRACE`（+`GENERIC_CASE_DUMP`）で同じ形を出せる。[計器と実測](../specs/worldgen-parity/sculk-patch.md) |
| `build_carve_agent.sh [out-dir]` | carve-agent の jar を組んで**検証する**（`Agent.class`/ASM/ロガーの中身、マーカー文字列、フックの配線まで確認してから返す）。手順を手で打つと `head` が javac の終了コードを飲んだり、半分適用された編集から jar を作ったりして「動いているように見える古い jar」ができる（実測で2回踏んだ）。`sculk_capture.sh` はこれを使う |
| `sculk_capture.sh <tag> [--chunk CX CZ] [--n N] [--mode M] [--jar PATH] [--settle S]` | **native capture を1コマンドに**する。agent を組む → fixture を回す（trace は `-Dsculktrace=` で自前ファイルへ）→ `PROVENANCE-<tag>.txt`（seed/chunk/agent sha/行数）を書く → `sculk_trace.py sanity` で**読めない trace を不合格**にする。既定の保存先 `~/.cache/megu-audit/sculk-traces/` |
| `sculk_port_run.sh <tag> [--n N --x CX --z CZ --arm cx,cz,gi,step --limit N]` | **port 側の run を1コマンドに**（`MEGU_WG_PROFILE=0` で warm-up を切る／`FEATURE_ATTEMPT_TRACE`・`SPC_CURSOR_TRACE`・`FSEED_ARM`＋`FEATURE_DRAW_LIMIT` を1箇所に／provenance／`sanity`）。env を1つ忘れると trace が答えられない問いが生まれる（例: `FEATURE_ATTEMPT_TRACE` 無しだと `SPASS` が無く pass 比較が無意味）ので、一緒に運ぶ env は1ファイルに置く |
| `sculk_capture.sh <tag> --jvm-opt=-Dfoo=bar` | JVM プロパティを capture に渡す（例: `-Dbiomefchunk=cx,cz` で native 側の biome フィルタ判定 `BIOMEF` を出し、port の `BIOMEF_TRACE=cx,cz` と突き合わせる。実測: sculk patch の候補 256/256、判定 256/256、採用 21/21 が一致）|
| `sculk_trace.py compare-draws <native> <port-draw.log>` | port の draw 列を native の流れから **`(bound, value)`** で探し、一致長と最初の食い違いを出す（native 側は `SculkLog.drawIBound` が bound を出す）。実測: `sculk_patch_deep_dark` chunk (-16,112) で **24本一致**、25本目で port `nextInt(16)=12` / native `nextInt(49)=6` |
| `sculk_trace.py summary\|sanity\|passes\|windows\|draws\|names\|compare-passes\|extract\|patches` | trace の読み取り・検査・比較を**1つの道具**にした。`sanity` は「窓に draw が入っていない」「`SPLACE` が feature 表に無いクラスを指す」「`run.log`（= log4j、行順がプログラム順でない）を位置で切ろうとしている」「port のログに `[wgprof]` と `[wgdump]` の2 phase が混ざっている（= 配置行と arm 済み draw 行が別 run のもの）」を**不合格にする**。実測: 健全な capture = SANE、`ebq`（=`ConfiguredFeature`）で arm した capture = UNUSABLE、draw フック無し = UNUSABLE。`compare-passes` は pass 単位で試行 origin 集合を突き合わせ、差の分布と最初の食い違いを出す |
| `sculk_trace.py extract <run.log> [--origin x,y,z] [--lines N]` | `SculkSpreader$ChargeCursor.update` の trace を抽出し **(round, index) で整列**して比較する（cell の集合ではなく trajectory を比べる）。共有キーが食い違えば exit 1。native 側の先頭スライスは `tests/data/sculk_cursor_1211.tsv`。capture はパッチの出現順と `r` の通し番号が実行ごとに変わるので、`--origin` でパッチを選び `r` をパッチ内 round に正規化する（実測: 同一パッチは 2 capture で 60/60 一致）|
| `sculk_gate.py <world> <dump.bin> <n> <x0> <z0> [--require-match]` | sculk ファミリ（`sculk`/`sculk_vein`/`sculk_catalyst`/`sculk_shrieker`）のセルだけを参照 region と port dump で照合する。feature 単体の oracle が使えない `sculk_patch` の合格条件。sculk の無い参照は exit 2（何も証明しない）。[経路と実測値](../specs/worldgen-parity/sculk-patch.md) |
| `structure_capture.py --structure <id> --seed <n> --dimension <d> --root <captures> [--chunk CX CZ] [--scan-radius N]` | **構造物1つのレシピ**。`(structure_id, seed, cx, cz, dimension)` から native capture・port dump・triage・`fixture_suite` manifest 行までを1コマンドで作り、`--manifest <既存manifest>` で昇格する。chunk を省略すると port の `--worldgen-structure-candidates`（候補/admit probe、spacing セルごとに1回）で候補を列挙し、biome hint で順序を決める。**候補は必要条件でしかない**（probe 自身が `biome_and_pieces_unchecked=true` と書く）ので、採否は capture した chunk の `structures.starts` で決め、start が無い capture は `refuted.txt` を残して次へ進む。既存 capture は上書きしない |
| `chunk_world_fixture.sh <tag> <cx> <cz> <n> <terrain\|carvers\|features\|structures>` | 固定jarの同一座標regionをforceloadし、meguの同じstage dumpと`carver_diff`で比較する。参照chunkの完成を先に検査する |
| `ore_fixture.sh <tag> <keep> [n]` | `ore_*`/`disk_*` のうち `<keep>` 以外の placement を `count: 0` にした world を作る（1 feature 隔離） |
| `vanilla_nofeat_pack.py <jar> <world> [--keep-carvers]` | biome の features と carvers を空にした pack を書く（地形だけの比較用） |
| `native_chunk_capture.py <world> <cx> <cz> [--preset ...] [--min-y Y --height H] --out <tsv[.gz]>` | 参照 world の 1 chunk を **正規化 state（名前＋全property）** の TSV にする。property を落とす name 比較では接続bit・向き・waterlogged が見えないため、`StructurePiece.placeBlock` の postprocess が決める `oak_fence` の接続bit のような差はこの形でしか固定できない。出力形式は port の `MEGU_WG_DUMP_CANON` と同じ（絶対座標、`minecraft:air` は落とす）で、`tests/data/` の chunk 固定具の生産者。`air` 以外の空気（`cave_air`/`void_air`）は両側とも残す。`--min-y/--height` は preset 既定窓（Nether だと noise 0..128）を dimension 窓（0..256）に替える |
| `fossil_chunk_gate.py [--binary PATH] [--repeat N] [--json-out PATH]` | **実チャンク Fossil 受入（P1-4）**。`tests/data/nether_fossil_4242_*`（pinned 1.21.1 server が `structures` stage で飾った Nether chunk (-22,20) の固定具＋記録済み population order）に対し、port の本番 `MEGU_WG_DUMP`/`MEGU_POP_ORDER` 経路で再生成して全 65,536 cell の正規化 state・256 列の `OCEAN_FLOOR`・9 chunk 分の pending fluid tick（79 本）を照合する。scripted oracle（`fossil_oracle.py`）とは別根拠。[状態と根拠](../evidence/m39-fossil-status.md)。exit 0 MATCH / 1 DIFF / 2 INVALID |
| `vanilla_region_blocks.py` | region の location entry と対象 payload だけを読む共通層。region 全体の保持・永続キャッシュはせず、割当sector／ファイル境界を検査する。[I/O量と互換検証](../evidence/foundation/region-reader/README.md) |
| `vanilla_data/gen_vanilla_data.sh --jar <1.21.1 server jar> [--mappings DIR \| --fetch-fabric-mappings] [--accept-eula]` / `--verify` | 1.21.1 jar から `assets/block_states_1211.json`・`datapacks/vanilla/**` (worldgen と tags/block)・`datapacks/vanilla/biome_climate_tree.json`・`tests/data/biome_probe_1211.tsv`・`biome_probe_ties_1211.tsv`・`random_next_int_1211.tsv`、`--accept-eula` 付きで `config_packets.bin` (`capture_config_packets.py` 経由) を生成する。`--verify` は追跡パック（2,350 ファイル）の決定論的ダイジェストを照合する（Java 不要）。どの出力が追跡されているかは `git ls-files` と `tools/provenance_check.py` で確認する |
| `block_behaviour_facts.py --write\|--verify [--jar <server jar>]` | 固定 1.21.1 **server** jar の live registry から、サーバー側が必要とする per-block/per-item の behaviour fact を `assets/block_behaviour_facts_1211.json` に生成する（`pushReaction`、`instrument`、`blockEntityType`、`containerSlots`、`nutrition`、`saturation`、`composterChance`、`burnTicks`）。oracle（`tools/block-behaviour-facts-oracle/`）は `BlockStateBase`/`BlockEntityType`/`Item` の実体を読み、列ごとの anchor で解決先を固定する。block 順は `assets/blocks_1211.json`、item 順は `proto/src/data_v767.rs` の `V767_ITEMS`（protocol item order）と照合し、食い違えば表を書かずに fail する。追跡するのは digest だけの `tools/block_behaviour_facts.pin.json`。`tools/prepare_vanilla_1211.py` では server jar tier の `behaviour_facts` として `--mappings` 無しで走る。artifact は **v8** で、production の唯一の reader は `src/block_registry.rs` |
| `block_sound_facts.py --write\|--verify [--jar <server jar>]` | 固定 1.21.1 **server** jar の live registry から、per-block の `SoundType`（break/place/step/hit/fall と volume/pitch を group 署名で重複排除）と、`note_block` の `INSTRUMENT` プロパティが指す **23** 個の `NoteBlockInstrument`（serialized 名と鳴る `SoundEvent`）を `assets/block_sound_facts_1211.json` に生成する。oracle（`tools/block-sound-facts-oracle/`）は group を全署名で束ね、instrument 数が 23 でなければ fail する。追跡するのは digest だけの `tools/block_sound_facts.pin.json`。`tools/prepare_vanilla_1211.py` では server jar tier の `block_sound_facts` として走る。artifact は **v2** で、production の reader は `src/datapack.rs` と `client-gpu/src/block_sound_facts.rs`（v1 は読めるが instrument 節は無い）|
| `block_entity_facts_from_jar.py --write [--jar <server jar>]`（引数無しは artifact と pin の照合） | 固定 1.21.1 **server** jar の live registry から、block entity を持つ各 protocol state について `BlockEntityType` registry 順、`getUpdateTag` の実 wire bytes（base64・重複排除）、`(type index, tag index)` 行を `assets/block_entity_facts_1211.json` に生成する。oracle（`tools/block-entity-facts-oracle/`）は全 `BlockEntityType` factory を実際に生成して `NbtIo.writeTag` を直列化するため、data component の merge・`saveAdditional` の出力・state ごとの差がそのまま入る。state id は `assets/blocks_1211.json` の采番と照合し、`EntityBlock` でない block（`moving_piston`）は `refused` に記録して行を持たない。追跡するのは digest だけの `tools/vanilla_block_entity_facts.pin.json`。`tools/prepare_vanilla_1211.py` では server jar tier の `block_entity_facts` として `--mappings` 無しで走り、installer が受け入れる artifact は同じ header（extractor・extractor_version・jar_sha1）と 44 type / 3455 state 行を要求する |
| `villager_type_facts.py --write\|--verify [--jar <server jar>]` | 固定 1.21.1 **server** jar の live object から、`VillagerData` が運ぶ2つの registry id と spawn 位置の biome から villager type を引く表を `assets/villager_type_facts_1211.json` に生成する（`villager_type_order` 7件、`villager_profession_order` 15件、`biome_to_villager_type` 29件、`default_villager_type`）。oracle（`tools/villager-type-facts-oracle/`）は `VillagerType` の static `BY_BIOME` map と `BuiltInRegistries.VILLAGER_TYPE`/`VILLAGER_PROFESSION` の登録順を読み、`lt.w`/`lt.x` が本当にその2つの registry であること・`cmp.c` が plains であること・biome ごとの spot check を anchor にする。biome 行は (villager type id, biome id) 順に並べるので artifact は jar だけで決まる。追跡するのは digest だけの `tools/villager_type_facts.pin.json`。`tools/prepare_vanilla_1211.py` では server jar tier の `villager_type_facts` として `--mappings` 無しで走り、installer が受け入れる artifact は同じ header（extractor・extractor_version・jar_sha1）と 7/15/29 行、biome 行の type が registry 内であることを要求する |
| `vanilla_graphics_facts.py --write\|--verify [--jar <client jar>] [--mappings <client.txt>]` | 固定 1.21.1 **client** jar から、描画側が必要とする visual fact を `assets/vanilla_graphics_facts_1211.json` に生成する（atlas source と sprite id、sprite animation、fluid sprite、mob effect icon/カテゴリ/順序、dye 順序、dyed entity texture、redstone wire power tint、`BlockColors` registration、block ごとの tintindex、item ごとの `getUseDuration`/`getUseAnimation`、crossbow の charge time を書き換える enchantment effect）。jar の JSON/PNG/mcmeta だけを読む `resource` 層と、jar の class を `javap` で読み固定 mappings で名前解決する `bytecode` 層に分かれ、節ごとの導出方法を `derivation` に書く。生成物は他の `*_1211` と同じく追跡せず、追跡するのは digest だけの `vanilla_graphics_facts.pin.json`。`--verify` は pin と 生成物の両方を照合し、mappings 無しでは bytecode 層を未検証として fail する |
| `provenance_check.py [--self-test] [--strict-public]` | 禁止パス（旧 Pumpkin 同値 `assets/pblocks.json` / `assets/properties.json`、出所不明の `resourcepack.zip` 等）の追跡再混入を fail-closed で拒否するゲート。`--strict-public` は Stage F1 D5 の公開前残件（5 項目）を検査する |
| `vanilla_graphics_facts_gate.py [--root DIR] [--fix]` | hardcode guard の `vanilla_identifier_table`（vanilla content id の手書き表を拒む規則）が、語彙を読む artifact 不在で**黙って無効**になるのを防ぐゲート。artifact があれば語彙・固定 jar・追跡 pin を照合し、固定 client jar があって artifact が無い機械は赤（`--fix` で生成）、jar が無い公開 clean-room は「何が無効か」を `NOTICE` で出して緑。guard より先に走る |
| `gpu_skip_audit.py [--root DIR]` | GPU 依存の見た目テストが adapter 不在で `SKIP` を出して **pass** する偽の緑を、単一の owner（`client-gpu/src/renderer.rs::skip_without_gpu`）に集約させる監査。生の SKIP メッセージと、owner を経由しない device gate を赤にする。`MEGU_REQUIRE_GPU=1` は同じ owner で skip を失敗に変える |
| `cargo_test_contract.py [--min-executed N] [--max-ignored N] [--expect-filter S] -- <cargo test ...>` | 絞った `cargo test` が **0件でも exit 0** になる穴を塞ぐ出力契約。実行件数（passed+failed）の下限、`#[ignore]` の上限、壊れた exit contract（`FAILED` 要約＋exit 0、libtest 出力なし、`--` の後に filter が無い）を赤にする。`native_cargo_gate.py` は単一 target 版 |

## 構造物 capture のレシピ

`structure_capture.py` は「構造物の capture が 6 段の手作業で作られ、その各段がずれる場所だった」
ことへの道具で、段はどれも既存の道具が持つ。新しい比較器も新しい採否規則も持たない。

```sh
# 候補だけ見る（capture しない）
python3 tools/structure_capture.py --structure minecraft:igloo --seed 4242 \
    --dimension overworld --root ~/megu-local/captures/matrix-v3 --dry-run
# capture → triage → 行
python3 tools/structure_capture.py --structure minecraft:igloo --seed 4242 \
    --dimension overworld --root ~/megu-local/captures/matrix-v3 --scan-radius 512
# 既存 capture を採り直して行を既存 manifest に昇格（経路は manifest の dir 相対）
python3 tools/structure_capture.py --structure minecraft:monument --seed 4242 \
    --root ~/megu-local/captures/matrix-v3 --chunk 202 -369 \
    --capture-dir ~/megu-local/captures/matrix-v3/nat-4242-monument \
    --manifest ~/megu-local/captures/matrix-v2/manifest-promotable.json
```

1. **admission** — `megu --worldgen-structure-candidates <seed> <cx> <cz>`（port 自身の候補
   probe）。chunk を spacing で割ったセルの候補を返すので、**セルの角を1回聞けばセルが1つ埋まる**。
   返るのは「そのセルの候補」であって「聞いた chunk」ではない。frequency reducer と exclusion
   zone の判定も同じ行に出る。ring 型（strongholds）は点列を返し、セル候補ではない。
2. **biome hint** — `MEGU_BIOME_AT` の quart biome を構造物の `biomes` タグ（`datapacks/`
   から解決）と突き合わせて試行順を決める。**hint であって判定ではない**。
3. **capture** — `tools/carve-agent/native_fixture.sh`（frozen / `MC_FIXTURE_STAGE=structures` /
   自前の `order.tsv` / `boundary.json`）。jar は sha1 で固定。
4. **start の確認** — capture した chunk の `structures.starts` に要求した構造物が居なければ
   その capture は **REFUTED**（`refuted.txt` を残して次候補へ）。候補が通ったことは start が
   あることの証明ではない。
5. **比較** — `port_triage.py --height-window`（build/env/dump/triage 一体）。`--use-pop-order`
   で capture の `order.tsv` を `MEGU_POP_ORDER` として渡せる。既定は渡さない
   （`matrix-v1|v2` の行は既定順序で 0 になっており、順序は行ごとの主張だから）。
6. **行** — `level.dat`・窓の region・`dump.bin`・`run.log`・`order.tsv` を sha256 で束縛し、
   `runtime_writes > 0` なら `inputs.expected_runtime_writes` を **`fixture_suite` と同じ読み取り
   コード**（`fixture_suite.runtime_write_record`）で書く。宣言と検証が同じ owner を持つ。

退避則: 既存 capture ディレクトリは上書きしない（capture は行が引用する証拠）。失敗した capture も
消さない。`--capture-dir` は「既にある capture を測り直す」経路で、`--chunk` が要る
（`boundary.json` は窓の大きさを持つが原点を持たない）。

再現性の確認は「既存行を作り直して native と port の両方が byte 一致すること」で行う
（実測は [証拠](../evidence/gameplay/feature-parity/structure-capture-recipe-20261119.md)）。

## 比較（両側を同じ土俵で読む）

| 道具 | 何をするか |
|---|---|
| `chunk_triage.py <world> <cx> <cz> (--port-tsv \| --port-bin) [--n N] [--world-b] [--port-hm]` | 1 chunk または `N×N` 領域の causal triage を 1 コマンドで実行。保存 world を直接読み `air`/`cave_air`/`void_air` を区別して比較、`--world-b` で native 実行間ゆらぎを分離、`structures.References`→start chunk `Children[].BB`（＋`--halo`）と高度帯で原因帰属を分類。A・port・指定時のBが完全一致する層は単セルループを省く（[測定と境界](../evidence/foundation/triage-layer-skip/README.md)）。欠損/`Status != full`/座標不一致は exit 2 |
| `port_triage.py <world> <cx> <cz> [--n N] [--mode full\|terrain\|carvers] [--preset overworld\|nether\|end] [--world-b] [--port-hm]` | `cargo build --message-format=json-render-diagnostics` で正確な binary を取得し、`level.dat` の seed・`nofeat` stage 一致・chunk 完成・比較窓（`--min-y`/`--height`、既定は preset の `noise_settings` の `min_y`/`height`）を先に検査してから clean env で `MEGU_WG_DUMP` を生成し、そのまま `chunk_triage`（1 chunk / `N×N`）を実行する。`--mode full` は 3 preset とも装飾まで走る（`the_nether`/`the_end` の dimension height は 256 だが生成は `noise_settings` の 0..128 なので、窓の外に native ブロックがあれば build 前に exit 2） |
| `carver_diff.py <dump> <world> [--n --x0 --z0 --cells --tick]` | port の dump と保存 world を block state 単位で diff。層別（carver/deep/surface）、tick 由来（葉の distance）を分離、`--cells` で座標と名前、**全 chunk skip なら exit 2** |
| `ore_diff.py <dump> <world> <block> [...]` | **ブロック1種**のセル集合を比較（ours-only/vanilla-only＋クラスタサイズ＝「同数で形違い」と「セルが少ない」を区別）。参照が full でない chunk は両側とも除外し、比較ゼロなら失敗 |
| `world_diff.py <worldA> <worldB> [...]` | 保存 world 同士を比較＝**参照自身の実行間ノイズ床**を測る |
| `heightmap_diff.py <world> <cx> <cz> <port_hm.bin> [--n] [--heightmap]` | 保存 chunk の heightmap と port の dump を列ごとに比較（内訳: 領域外縁/内部、chunk内 lz/lx 別）。保存値は床からの相対値なので変換して比べる。**保存 heightmap が最終ブロックと一致しない列があり、現状の数字は「port が違う」証拠にはならない**（carvers §62.2b） |

## port 側の計測（env で切る）

| 変数 | 何が出るか |
|---|---|
| `MEGU_WG_PROFILE=n` | `n×n` chunk を処理する**offline診断モード**。診断用envだけを付けて通常起動すると、サーバーがlistenし続けるので、先にこのモードを指定し、終了ログを確認する |
| `MEGU_WG_DUMP/_N/_X/_Z` | offline mode 内で block state dump（比較の入力）。**hot region の外では返らない**（実測: spawn から172 chunk で wall 240s / user 0.3s = 計算せず待っている、79 chunk なら5s）。遠い領域の固定具はこれを使えないので、先に `populate` の待ちを診断するか、領域を hot region 内に取る |
| `MEGU_WG_DUMP_HM=<path>` | 同じ領域の各列の OCEAN_FLOOR 高さ（絶対y、256×i32/chunk）を書く。`heightmap_diff.py` の参照と対にする |
| `MEGU_NOFEAT` / `_NOCARVE` / `_NOAQ` | 層を止めて帰属を分ける |
| `MEGU_FEAT_NBR=0` | 隣 chunk を decorate しない（順序の実験用） |
| `MEGU_POP_REGION=x0,z0,x1,z1` | その領域を辞書順で decorate（順序の実験用） |
| （既定） | 名前つきの順序 — level優先キュー（level 31 + Chebyshev距離、levelの低いbucketからpop）+ 宣言済みtie-break（箱のmin cornerからx-then-z、demandの窓もx-outer/z-inner、level内FIFO）。装飾集合は要求箱+3 ring。どのcaptureともbit一致しない（vanilla自身がlevel内順序を固定しない）。**capture と比較するときは `MEGU_POP_ORDER` で順序を入力する**（`specs/worldgen-parity/finite-acceptance-set.md` revision 1） |
| `FEAT_TRACE` / `CARVE_TRACE` / `AQ_TRACE` | 1 feature / 1 chunk / 1 column の生ログ |
| `FSEED_TRACE` / `INSQ_TRACE` / `BIOMEF_TRACE` | feature の添字集合・in_square の生座標・biome 判定 |
| `FSEED_ARM=cx,cz,i,step` | その placed feature の**型付きドロー**（`DRAW n f=i,step nextInt(16)=…`） |
| `KELP_TRACE` | kelp の候補ごとに 基準 y・高さ予算・停止位置・水判定を出す（列ごとの参照比較用） |
| `SIMPLE_TRACE` / `ORE_TRACE` / `TREE_TRACE` / `ORE_CELL_TRACE` | 個別 feature の試行・origin・書き込み数 |
| `PF_UNKNOWN` / `CF_MISSING` | **落ちた** placement modifier / configured feature の名前 |
| `MEGU_POP_REGION` / `MEGU_DFDUMP` / `MEGU_HM_DUMP` / `MEGU_BIOME_AT` / `MEGU_BIOME_DUMP` | 密度値・ハイトマップ・biome の2定義の実測 |

## sculk trace の読み方（この順で）

この節の教訓の一般形は skill `trace-oracle-reliability`（計器を作る側の失敗型: arm 点が1段深い／
行順がプログラム順でない／1ファイルに2 run／フック状態のスコープ／古い jar／ラベル≠実体／
落ちたことのある gate）に蒸留してある。

1. `tools/sculk_capture.sh <tag>` — 組んで・回して・`sanity` で弾く。trace の行順は
   **プログラム順**（`SculkLog` が自前の writer に書く）。`run.log` は log4j 経由で、同じ
   スレッドの行順すら保たない（実測: ある窓に draw が1本も無いのに、同じスレッドの stream には
   41208 本ある）ので、**位置で切る解析を `run.log` に対してやってはいけない**
   （`sculk_trace.py` はそれを拒否する）。
2. `tools/sculk_trace.py summary <trace>` — 種類ごとの件数、窓のうち draw を持つものの数、
   `SPLACE` に出てくるクラスと feature 型（`tests/data/feature_classes_1211.tsv` 経由）。
3. `tools/sculk_trace.py sanity <trace>` — 読めない trace を不合格にする。特に
   「draw はあるのに位置らしい draw（小さな `nextInt`）が窓に無い」は、**arm 点が1段深い**
   （`ebq`=`ConfiguredFeature.place` ではなく `eiv.b`=`PlacedFeature.placeWithBiomeCheck`）
   という形で、これを一度踏んでいる（下の spec ページ）。
4. `tools/sculk_trace.py compare-passes <native> <port>` — pass 単位の突き合わせ。
   `--arm leading|trailing` は agent の arm 位置で決まる（`sanity` がどちらかを報告する）。

## 参照側の計測（javaagent: `tools/carve-agent/`）

| プロパティ | 何が出るか |
|---|---|
| `-Ddim=<-64>` | overworld だけに絞る（nether/end は同じ chunk 座標・同じ seed で動くため必須） |
| `-Dfseedchunk=cx,cz` / `-Dfseedarm=i,step` | feature の添字ログ / 型付きドローのログ（`RDRAW`） |
| `-Dinsqchunk` / `-Dbiomefchunk` / `-Dorechunk` / `-Dtreechunk` | in_square・biome 判定・ore origin・tree origin |
| `-Dqbiome` / `-Dveindump` / `-Ddecoorder` | quart biome・OreVeinifier の3値・装飾順 |

計装の注意: `javap` の1行目で **class か interface か**を確かめる（`dyn` の default は
`INVOKEINTERFACE`、`ChunkAccess`(`duy`) は `INVOKEVIRTUAL`）。ローカル slot は
メソッドごとに確認（`eis.a_` は 4/5）。ログの上限を切ったら**上限を出力**する
（12 件だけ見て「全試行」と誤読した）。

## gate（テストが落ちられることを確かめる）

| 道具 | 何をするか |
|---|---|
| `mutation_check.sh [--offline]` | 実装を1箇所だけ壊し、対になるテストが赤くなることを要求する。登録数はこの README に書かない（entry を足すたびに古くなる）。登録の正本は script 自身の `check` 行で、`grep -c '^check "' tools/mutation_check.sh` が返す数が登録数、`MUTATION_FILTER` 無しの `--offline` 実行が証明数と `0 not a gate / 0 parked / 0 skipped` を報告する。1 entry は `check "<名前>" <file> '<from>' '<to>' <test filter または tests/*.py> ['<wire の完全一致行>']`。壊れたまま緑の entry は「テストが gate になっていない」として失敗する |
| `cargo_executable.py` | cargo の JSON manifest から、いまビルドされた binary を1つに定める |
| `clippy_ratchet.sh` | ルートと全トップレベルクレートを `--all-targets --locked` で lint し、`tools/clippy-warning-baseline.txt` の上限と比べる。現在は15行（ルート＋14クレート）すべて 0 警告で、クレートが増減して baseline が追随していなければ fail する（`2026-11-27` 以前はルートしか見ておらず、path 依存クレートの警告は誰も見ていなかった）|
| `docs_link_audit.py` / `docs_sync_audit.py --strict` | doc 側の gate。前者は `docs/**/*.md` と README の相対リンク・アンカー・`releases/latest` URL を、後者は「`strict_vanilla_parity_audit.py` の gate 名が checklist にあるか」「`L0`–`L5` の梯子が定義されているか」「root の `[features]` が doc にあるか」を見る。入力欠落はどちらも exit 2 で、空を緑にしない |

**隔離の契約.** キャンペーンは測定対象のツリーを書き換えない。`Cargo.toml`/`Cargo.lock`/
`rust-toolchain.toml`/`src`/`tests`/`tools`/`assets`/`datapacks`/`evidence`（build が
`include_bytes!` する fixture を含む）と、**server が cwd から読む** `config_packets.bin`/
`resourcepack.zip` を**1キャンペーンに1回だけ**
`${XDG_CACHE_HOME:-$HOME/.cache}/megu/mutation-runs/run.XXXXXXXX` へコピーし、
`CARGO_TARGET_DIR` もその中に置いて、そこで実行し、終了時に削除する。置き場所だけ
`MUTATION_SNAPSHOT_PARENT` で変えられる（`/tmp` が小さい tmpfs のホスト用。冷えた private
target が 853 MiB なので 1.5 GiB 未満では起動しない）。

`config_packets.bin` は build の入力ではないので 2026-11-16 まで入力集合から漏れていた。
wire helper の `local_server` はこれを server の cwd に symlink し、`src/main.rs::
load_config_packets` がそこから読む。無い copy では server の registry が空になり、wire gate は
このツリーとは**別の入力**を測る（実測: 旧 script の copy では `wire config: MISSING`）。

コピーと manifest は**同じ選択 owner**（`selection()`）を読む。`__pycache__`/`*.pyc`/
`*.mutation-backup`/`*/target/*`/`*/.git/*` の除外はコピーにも manifest にも同じ1回だけ適用され、
選択に含まれる symlink は**コピーせず exit 2**（link 越しに mutant を書けば、その先の実体は
こちらのものではない）。`MUTATION_SNAPSHOT_PARENT` と snapshot 自身は物理 path に解決してから
検査する（symlink alias で source の中に作らせない）。

コピーの前後で入力の sha256 manifest を取り、**列挙・hash・コピーのどれかが失敗したら**、また
**コピーが source と一致しない**とき／**コピー中に source が動いた**ときは、測らずに exit 2
（2つの revision を混ぜない。空や部分的な manifest を「一致」と読まない）。`cd` も
`CARGO_TARGET_DIR` もこの1プロセス内で snapshot に向ける。`MUTATION_SNAPSHOT_ROOT` は旧2プロセス
モードの内部マーカーであって入口ではない（継承されたら何も作らず exit 2）。
`MUTATION_RELEASE=1`/`CARGO_BUILD_JOBS`/`MUTATION_FILTER`（0件一致は失敗）/`MUTATION_LOG_DIR`
（mutant と restored の assertion を残す）は従来どおり。

以前は `src/*.rs` をその場で書き換えていた。実測で1 entry あたり 0.621 秒 mutant が作業ツリーに
存在し、SIGKILL で mutant と `.mutation-backup` が残った（`audit/test-causality-tc-20261116/
probe-window.json` と `evidence/review/test-causality-20261116.md`）。`flock` では直らない:
書き込みはビルドの前で、ロックを取らない cargo やエディタは live file をそのまま読む。
SIGKILL されたときだけ snapshot が残るが、それは**owned path**であって利用者のツリーではない。

**分類の契約.** 1回目の実行と `MUTATION_STABILITY=1` の再実行は同じ `classify()` を通る。
`proved` と言えるのは、選択されたテストが実際に失敗を報告したとき（`test result: FAILED` かつ
`failed` が1以上）か、wire gate が登録された**完全一致の1行**を出したときだけ。compile error /
crash / `running 0 tests` / `#[ignore]` / 無関係な赤は catch ではない。再実行が緑なら flake、
compile error や crash なら「1回目の赤は unproven」として落とす（`BAC6DC9` の実測では
再実行の compile error と SIGSEGV が proved として数えられていた）。`MUTATION_STABILITY` は
`0`/`1` 以外を exit 2 で拒否する。`tests/verify.sh` は `MUTATION_STABILITY=1` を既定にしている。
