# 開発ガイド

環境・データ・ビルド・テスト・ソースの歩き方をまとめます。現在の状態は
[specs/README.md](../specs/README.md)、次に進む順序は [specs/ROADMAP.md](../specs/ROADMAP.md)、
提出条件は [CONTRIBUTING.md](../CONTRIBUTING.md) が正本です。このページは「どう作業するか」だけを持ちます。

対象範囲は Megu `v0.1.0-beta.19`（2026-12-23）、Minecraft `1.21.1`（Protocol 767）です。
ページ内の件数・コマンドはそのツリーの `main` で測ったものです。

## 1. 環境

- コマンドはすべてリポジトリ直下から実行します。`cd` を前提にした絶対パスは書きません。
- Rust は [rust-toolchain.toml](../rust-toolchain.toml) の **1.98.0** に固定されています。`rustfmt` と `clippy` も必要です。
  このソースは新しい標準API（`slice::as_chunks` など）を使うため、古い `stable` や OS の古い `cargo` ではビルドできません。
- python3 は `tools/` と `tests/` のスクリプトに必要です。
- Java 21 は**データ生成とnative照合のときだけ**必要です。`cargo build` / `cargo test` 自体は Java を要求しません。
- 依存crateは `cargo fetch --locked` で取得できます。取得後は `--offline` を付けてネットワークなしでビルドできます（`cargo fetch --offline --locked` が成功することを確認済み）。
- 並列の `cargo` / `rustc` がメモリを食い潰す機械（複数 worktree・小さめの RAM）では `bash tools/cargo_memsafe.sh <cargo-args>` 経由で実行してください。`flock` のスロット（既定1、`MEGU_CARGO_SLOTS` で変更）で cargo を直列化し、`CARGO_BUILD_JOBS`（既定4）で rustc の並列度を制限します。

## 2. データと前提

### 2.1 3つの種類

| 種類 | 例 | 公開 `main` での状態 |
|---|---|---|
| 追跡している入力 | `datapacks/testpack/`、`tests/data/` の個別 fixture | クリーンルームの T0/静的検査と、データに依存しないクレートの unit テストはクローン直後から実行可能 |
| 手元の jar から生成する入力 | `datapacks/vanilla/`、`assets/block_states_1211.json`、`config_packets.bin`、生成器の `tests/data/*.tsv` | 追跡しない。T2/T3 の実サーバー接続・vanilla データ照合には §2.2 で用意する |
| 利用者が任意で置くもの（任意機能の入力） | `resourcepack.zip` | 無ければリソースパックを配信しない。`762f312` で追跡から削除し、`tools/provenance_check.py` で再混入を禁止している |

`datapacks/vanilla/` はworldgenのJSON、block tag、構造物templateなどを含むローカル生成物です。PrismarineJS/minecraft-data（MIT）由来の旧 `assets/blocks_1211.json` も同梱していません。帰属は [NOTICE](../NOTICE) にあります。

### 2.2 生成器

手元の公式 1.21.1 **bundler** server.jar（sha1 `59353fb40c36d304f2035d51e7d6e6baa98dc05c`）から生成します。jar は配布もダウンロードもしません。

```sh
# マッピングを取得して生成する（config_packets.bin 以外）
tools/vanilla_data/gen_vanilla_data.sh --jar /path/to/server.jar --fetch-fabric-mappings

# config_packets.bin も作る場合。実サーバーを一時ディレクトリで1回起動する
tools/vanilla_data/gen_vanilla_data.sh --jar /path/to/server.jar --fetch-fabric-mappings --accept-eula
```

- `--fetch-fabric-mappings` は Fabric の intermediary / Yarn（CC0、sha256固定）の2ファイルだけをダウンロードします。手元にある場合は `--mappings DIR` を使います。
- `--accept-eula` は **Minecraft EULA（https://aka.ms/MinecraftEULA）に同意したという意味**です。サーバーをオフライン・ループバックで一時起動するためで、付けなければ `config_packets.bin` 以外が生成されます。他人の代わりに同意したり、CIで自動的に付けたりしないでください。
- 生成器の出力先はリポジトリ内です。生成物は手元のテスト用です。**コミットしないでください**（2.4）。
- `config_packets.bin` が無い場合、サーバーは起動してもクライアントへregistryを送れません（`src/main.rs` の起動時メッセージ）。
- `datapacks/vanilla/`・`assets/block_states_1211.json`・`config_packets.bin` だけでは integrated singleplayer の完全な runtime ではありません。`blocks_1211.json`、7つの物理事実 `.bin` table、`feature_order_1211.json` も必要です。NOTICE に記録された pinned MIT minecraft-data `blocks.json` を用意し、次を実行します。

```sh
python3 tools/vanilla_data/export_block_registry_assets.py \
  --jar /path/to/server.jar \
  --blocks-json /path/to/blocks-1.21.1.json \
  --out-dir assets
```

`export_block_registry_assets.py` は pinned jar の sha1 と blocks json の sha256 を検証し、物理事実 table・per-block/item の behaviour fact（`assets/block_behaviour_facts_1211.json`）・per-state の block-entity wire fact（`assets/block_entity_facts_1211.json`）・villager の type/profession registry id と biome→type 表（`assets/villager_type_facts_1211.json`）を利用者の jar から生成します。installer は明示的な EULA/runtime-data 同意後にこの取得・生成経路を自動実行し、不完全な runtime を fail-closed で拒否します。

同じ behaviour fact は開発ツリーでは `tools/block_behaviour_facts.py`（**v8**、artifact の唯一の reader は `src/block_registry.rs`）が単体でも生成でき、`tools/prepare_vanilla_1211.py --write` が server jar tier（`behaviour_facts`）として digest pin と一緒に再生成・照合します。block-entity wire fact も同様に `tools/block_entity_facts_from_jar.py` が単体で生成し、prepare の server jar tier（`block_entity_facts`）が `tools/vanilla_block_entity_facts.pin.json` と照合します。block の sound group と 23 個の `NoteBlockInstrument` も `tools/block_sound_facts.py`（**v2**、reader は `src/datapack.rs` と `client-gpu/src/block_sound_facts.rs`）が単体で生成し、prepare の server jar tier（`block_sound_facts`）が `tools/block_sound_facts.pin.json` と照合します。villager fact も同様に `tools/villager_type_facts.py` が単体で生成し、prepare の server jar tier（`villager_type_facts`）が `tools/villager_type_facts.pin.json` と照合します。data component の wire bytes も同様に `tools/component_wire_oracle.py` が単体で生成し、prepare の server jar tier（`component_wire_vectors`）が `tools/component_wire_vectors.pin.json` と照合します。

```sh
python3 tools/block_behaviour_facts.py --write --jar /path/to/server.jar
python3 tools/block_sound_facts.py --write --jar /path/to/server.jar
python3 tools/block_entity_facts_from_jar.py --write --jar /path/to/server.jar
python3 tools/villager_type_facts.py --write --jar /path/to/server.jar
python3 tools/component_wire_oracle.py --write --jar /path/to/server.jar
python3 tools/prepare_vanilla_1211.py --status   # artifact と pin の一致
```

`assets/block_entity_facts_1211.json` は chunk packet の `BlockEntityInfo` 行、`0x07` の block-entity 更新、piston の `hasBlockEntity` 判定が共有する唯一の表です。パックに無い場合（古い install や生成前の checkout）サーバーは起動時にどのファイルと生成器が欠けているかを 1 行 log し、consumer は registry 既定値へ退避します。`assets/villager_type_facts_1211.json` も同じ扱いで、`VillagerData` の kind/profession は registry id なので登録順を Rust に書きません。無い場合は villager が spawn できなくなるのではなく、`src/entity_synched_data.rs` が 1 行 log（ファイル・生成器・何が plains 既定へ落ちるか）を出して plains で spawn します。

`assets/component_wire_vectors_1211.json` は protocol 767 の 57 `minecraft:data_component_type` すべてについて、pinned jar が実際に書く value bytes（`value_hex`）、1 件の `DataComponentPatch` framing（`patch_hex`）、jar の decoder が拒否する payload（`negative`）を記録します。component value には長さ接頭辞が無いため、形が vanilla と違えば「field が読めない」のではなく次の component のバイトを別の型に渡します。`proto/tests/all_tests/component_wire_oracle_tests.rs` と `src/menus_and_items.rs` の `component_wire_oracle_vector_tests` が全 57 行を decode → re-encode で byte 一致させ、`minecraft:intangible_projectile` が空 compound `0a 00` であること（`Unit.CODEC` の出力で、手書き値ではない）を pin します。`pinned_payloads` 節は `proto/src/codec.rs` の手書き表を jar に通した結果なので、3 つの owner が同じ vanilla facts を指していることを artifact 単体で確認できます。

### 2.2.1 描画側の visual fact

描画側が使う「見た目」の事実（atlas の sprite id、sprite animation、mob effect の icon とカテゴリと順序、dye の順序、dyed entity texture、redstone wire の power tint、`BlockColors` の登録、block ごとの tintindex、item ごとの `getUseDuration`/`getUseAnimation`、crossbow の charge time を書き換える enchantment effect）は、**固定 1.21.1 client jar** から `tools/vanilla_graphics_facts.py` が生成します。production Rust に vanilla の一覧表を書かないための経路です。

```sh
# 生成（artifact と digest pin の両方を書き換える）
python3 tools/vanilla_graphics_facts.py --write \
  --jar ~/.minecraft/versions/megu-1.21.1/megu-1.21.1.jar \
  --mappings /path/to/client-1.21.1.txt

# 生成器と artifact/pin がずれていないか（mappings 無しでは bytecode 層を未検証として fail）
python3 tools/vanilla_graphics_facts.py --verify --mappings /path/to/client-1.21.1.txt
```

- 導出は2層です。`resource` 層は jar の JSON/PNG/mcmeta だけを読み、`bytecode` 層は jar の class を `javap` で逆アセンブルし、Mojang の固定 mappings で名前解決します。mappings は再配布できないので利用者が用意し、artifact には sha256 だけを残します。層の区別は artifact の `derivation` に節ごとに書きます。
- `assets/vanilla_graphics_facts_1211.json` は他の `*_1211` と同じ **手元生成物**で、追跡しません（2.4）。追跡するのは digest だけの `tools/vanilla_graphics_facts.pin.json` です。`--verify` は pin と（あれば）artifact の両方を照合するので、生成器を変えたら `--write` して `extractor_version` を上げます。
- `assets/blocks_1211.json` などと同じく、production コードは `include_bytes!` で埋め込まず実行時に読みます（`tools/provenance_check.py` の Gate G2）。
- artifact が無いと、`tools/hardcode_guard_audit.py` の `vanilla_identifier_table`（vanilla content id の手書き表を拒否する規則）は語彙を読めずに**無効**になります。そのため `tools/vanilla_graphics_facts_gate.py` が guard より先に走ります。固定 client jar が**ある**機械で artifact が無い場合は赤で、`--fix`（または生成器の `--write`）を要求します。jar が無い公開 clean-room では「何が無効か」を `NOTICE` として出して緑です。同じ理由で、artifact が無い状態の `--update-baseline` は拒否します（`vanilla_tables` の全上限が0に下がり、規則が恒久的に切れたままになるため）。
- `item_use` 節は「食べ物の `eat_seconds`」と「item class 側の override」を分けて持ちます。food は `FoodProperties$Builder` が書く既定値（1.6 と `fast()` の 0.8）を `(int)(eat_seconds * 20)` した値、honey bottle の 40 や potion の 32 はその class の `getUseDuration` 本体から読みます。client 側は artifact の唯一の読み手である `client-app/src/visual_facts.rs` がこの節も同じ文書として検証し、`VisualFacts` に載せます（`OnceLock` で 1 プロセス 1 回だけ parse。`gpu` 側が別に開き直すことはありません）。`LiveSession` はその install 済みの値を参照で受け取り（`adopt_installed_item_use_facts`）、`FirstPersonViewmodel.use_duration_ticks` に「使用中の stack」の値だけを渡します。`FirstPersonViewmodel.using_kind`（chew するかどうか）も同じ行の `use_anim` から決めるので、名前の部分一致表は artifact が無いときの fallback だけです（dried kelp・beetroot soup・spider eye・ominous bottle は名前表に無く、逆に `melon`/`carrot_on_a_stick` は duration 0 なのに名前表が eat と誤判定していました）。artifact が無い場合は 0（= chew pose を描かない）で、定数を発明しません。`stack_dependent` は「stack の component を読むので tick 数を決められない」item の一覧（1.21.1 では goat horn の `minecraft:instrument`）で、値を捏造せず導出根拠だけを残します。crossbow の Quick Charge は enchantment JSON の effect（`minecraft:crossbow_charge_time`）まで artifact に載りますが、所持 stack の enchantment level は HUD の item 名 mirror に無いため per-level の値は未配線です。

生成器と抽出器（`tools/vanilla_data/Extract.java`、`build_vanilla_data.py`）はこのツリーにあります。ただし、
「生成器を手元で実行し、全テストが緑になること」は確認していません（NOT RUN。jar・Java 21・EULA同意が必要）。

### 2.3 テストが必要とする資産

| 確認 | 必要なもの |
|---|---|
| 通常のビルド・データ不要の unit テスト | 指定の Rust ツールチェーンと依存クレート。Mojang の生成データは不要 |
| vanilla データ照合 | §2.2 の生成データと各 oracle 専用の fixture。必要な入力は対象テストと生成器で確認する |
| `tests/verify.sh` 全体 | 上記に加え、サーバーバイナリ、loopbackのwire試験、`depsgx`（層ゲート）、時間 |
| `--features native-oracle` のテスト | 固定jarから作ったnative fixture。無いと**失敗する**（skipしない）。CIの `p1-native-oracle.yml` がjarを取得して実行する |
| ゲームlistenerの手動確認 | ローカル生成データとビルド済みバイナリ。外部公開はしない |

テストの段と前提クラスは [tests/README.md](../tests/README.md)、道具の入口は
[tools/README.md](../tools/README.md) にあります。どのコマンドを走らせるかは
[tests/verify.sh](../tests/verify.sh) が正本です。

### 2.4 ローカル生成物と公開ツリーを分ける

`main` 自体がクリーンルームの公開ツリーです。追跡の有無は `git ls-files`、生成済み datapack の検査は
`tools/vanilla_data/gen_vanilla_data.sh --verify` で確認できます（jar 不要）。

```sh
tools/export_public_branch.sh --out ../megu-public --verify
```

このコマンドは HEAD の追跡ファイルから、D5 対象の datapack・状態表・4 TSV・パケットを除いた
単一コミットの別リポジトリを作ります。出力先は開発ツリーの外の新規または空ディレクトリにしてください。
既定のブランチ名は `public-export`。`--from-worktree` はコミット前の検査専用で、索引にあるパスの作業コピーを読みます。
元の履歴は変更せず、push もしません。候補では `--strict-public` が通り、再生成前の `dev_check.py` は
生成入力の不足を報告することがあります。実サーバーや vanilla データ照合を動かすには §2.2 に従ってください。
この検査は他の fixture や画像等の出所を認定しません。[LICENSING.md](../LICENSING.md) §5 の確認が別途必要です。

貢献者へのルール:

- これらのパスを `git add -f` で追加しない。新しいMojang由来データ・jar・マッピングを持ち込まない。
- 既存の追跡データを「整理」のために削除しない。証跡であり、削除・公開の判断はオーナーの権限。
- 生成器を回して差分が出た場合はコミットせず、変更内容と生成条件をissueに書く。
- 食い違いを見つけたら、[CONTRIBUTING.md](../CONTRIBUTING.md) の「データと来歴」に従って報告する。ここでライセンスを決めない。

## 3. ビルドと起動

```sh
cargo build --locked
cargo test --locked -- --test-threads=1
MEGU_PORT=25699 cargo run --locked
```

- `--test-threads=1` はテストが共有する生成ディレクトリ・環境変数を壊さないためです。
- 起動すると `world_overlay.bin`（保存）をカレントディレクトリに書きます。
- listenerは既定で `127.0.0.1` にbindします。公開bindは明示的な環境変数と覚悟が要ります（[SECURITY_NOTES.md](../SECURITY_NOTES.md)）。外部ネットワークに出さないでください。
- 起動モードのまま診断用の環境変数だけ渡すと、出力を待ち続けることがあります。診断は各ツールの想定モードで実行してください。

## 4. テストの段階

成功の意味を段階ごとに分けます。**T0/T1が緑でも、T2/T3やvanilla一致の代用になりません。**

最初に `python3 tools/dev_check.py` を実行してください。ビルドもダウンロードもせず、このチェックアウトで
何が動き何が欠けているか、次に打つコマンドを数秒で出します。

### T0: Pythonだけで走る確認（jar・JDK・Cargo不要）

追跡済みのfixtureだけを読み、サーバーもCargoも起動しない確認です。一覧はスクリプトが正本なので
ここに写しません。

```sh
grep -E '^python3 tests/' tests/verify.sh
```

- 前提は python3 >= 3.9 だけです。`tests/layers_gate_test.py` だけは追加で `depsgx` を要求し、
  無いと skip せず fail します（T2の層ゲートと同じ検査器）。
- この一覧を tracked-only の export（`git archive HEAD`）で走らせると、`layers_gate_test.py` 以外は
  exit 0 でした。`java`/`javac`/`cargo`/`rustc` を 127 で落とした PATH でも同じ結果でした。
  測定した件数・所要時間・生ログは
  [contributor-readiness-2026-11-16](../evidence/review/contributor-readiness-2026-11-16.md)。
- 現行 CI のデータ生成不要の高速ゲートは `python3 tools/run_fast_gates.py` でまとめて実行できます（111 本。2026-12-23 の `main` で 111/111 PASS）。

### T1: Rustのunit／回帰

```sh
cargo test --locked -- --test-threads=1
cargo test --locked ingress_guard -- --test-threads=1   # 例: モジュール単位の絞り込み
```

絞った実行は「0件でも成功」します。filterが何にも当たらなくてもcargoは `running 0 tests` と
`test result: ok. 0 passed` を出して exit 0 を返すためです。名前で選ぶ段は、実行された件数まで
要求する契約を通してください（`tests/verify.sh` の graphics 段と同じ形）。

```sh
python3 tools/cargo_test_contract.py --min-executed 20 --expect-filter gpu_ -- \
  cargo test --manifest-path client-gpu/Cargo.toml --locked -- gpu_
```

- `--min-executed` は「実行された」件数（passed + failed）の下限で、1未満は受け付けません。
  0件の契約は、この道具がまさに拒否する偽の緑です。
- `--max-ignored 0` は `#[ignore]` で park された選択を赤にします。`--expect-filter` は
  filter を落として全体実行に広がった配線を赤にします。
- GPU依存の見た目テストは、adapterが無いと `SKIP` を出して **pass** します。描画したフレームの
  代わりにはならないので、画素が要る実行では `MEGU_REQUIRE_GPU=1` を付けてください。
  その場合 `client-gpu/src/renderer.rs::skip_without_gpu` が panic し、skip は失敗になります。
  通常のadapter無し環境（CIを含む）では未設定のままで、従来どおり skip します。

全体の `cargo test` は、このガイドの作業では未実行です（NOT RUN。ビルド予算）。
依存crateの取得（`cargo fetch --locked`）は成功しています。実行した範囲は
[検証記録](../evidence/review/contributor-readiness-2026-11-16.md) にあります（persistence の絞った filter のみ）。
実行する場合は、追跡データの有無と、失敗がデータ由来かコード由来かを切り分けてください。

### T2: ローカル全体ゲート

```sh
bash tests/verify.sh
```

pythonの契約テスト、層ゲート、debt ratchet、直列cargo test、8スレッド×3回、loopbackのwire smoke、
Java adapterの `cargo check`、mutation（ゲートが赤くなれることの確認）を順に実行します。
時間がかかり、`depsgx`（固定revision。`.github/workflows/ci.yml` の `GXKIT_REV`）が必要です。
`bash tests/verify.sh` 全体は、このガイドの作業では未実行です（NOT RUN）。**部分実行の緑を `verify.sh` の代用にしないでください。**

### T3: hosted CI と native 照合

- `.github/workflows/ci.yml` は `main` へのPRと一部pushで走ります。ローカルの代用にはなりません。
- `.github/workflows/audit.yml` は `cargo-deny`（advisory・license・bans・sources）、`gitleaks.yml` は秘密情報の検査です。
- `p1-native-oracle.yml` は固定jarとJava 21でnative照合を行います。対象ブランチは限られ、`workflow_dispatch` でも起動できます。手元で回す場合は `tools/native_cargo_gate.py` と各oracleの引数を読んでください。jarの取得・EULA同意を自動化しないでください。
- T2の層ゲートは `tools/check_layers.py` が検査器の同一性を確認します。`depsgx` が無い環境では実行できないため、`MEGU_DEPSGX` に固定ビルドを指定します。

## 5. ソースの歩き方

`src/` はフラットなファイル構成です。**層の名前を発明せず**、実在する境界とownerを示します。
依存の許される向きは [evidence/foundation/module-layers/policy.json](../evidence/foundation/module-layers/policy.json) が正本で、
`tools/layers_check.sh` が検査します。

| 責務 | 主なowner | 変更時の注意 |
|---|---|---|
| 起動・フレーム受信・tick・パケット分岐 | `src/main.rs`（大きい。`game_tick` / `main`）、`src/ingress_guard.rs`、`src/chunk_ack.rs`、`src/connection_limits.rs` | 影響範囲が広い。まず小さい関数とテストを足す |
| 地形worldgen（density function・noise・carver） | `src/worldgen.rs`、`src/generation_math.rs`、`src/generation_providers.rs`、`src/generation_leaf_queue.rs`、`src/world_rng.rs` | 生成stageと入力順が契約。数値が動かない変更を「棄却」と読まない（[DESIGN.md](../DESIGN.md#比較の約束)） |
| 生成コンテキストとfeature | `src/generation_context.rs`、`src/feature.rs`、`src/tree.rs`、`src/flowing_fluid.rs`、`src/generation_payload.rs`、`src/generated_content.rs` | `Gen` の可変borrowと上書きの境界。featureの順序・RNG消費を変えない |
| 構造物 | `src/structure_pipeline.rs`、`src/structure_placement.rs`、`src/structure_template.rs`、`src/structure_transform.rs`、`src/jigsaw_structures.rs`、`src/template_structures.rs`、`src/single_piece_structures.rs`、`src/stronghold_structures.rs`、`src/end_city_mansion.rs`、`src/fortress_monument.rs`、`src/mineshaft*.rs` | 一部は `include!` で別ファイルから合成されます（例: `structure_pipeline.rs` は `feature.rs` から）。構造物の変更はシンボルで検索してください。 |
| レジストリ・データ読み込み | `src/block_registry.rs`（`assets/block_behaviour_facts_1211.json` v8 の唯一の reader）、`src/datapack.rs`（`assets/block_sound_facts_1211.json` v2 の唯一の reader） | `assets/*.json` と `assets/*_1211.bin` の両方に依存。どちらの事実表も手で書かず、生成器と digest pin を更新する |
| 任意機能（音声・claims・modules） | `src/voice_bridge.rs`（`VCR1` リレーの起動時配線）、`server-files/src/claims.rs` と `server-files/src/claims_wire.rs`（claims engine と wire）、`server-files/src/modules_config.rs`（`megu-modules.toml`） | 既定OFFを壊さない。`MEGU_VOICE_PORT` 未設定ならソケットもtick仕事もゼロのまま |
| 実行時状態・永続化 | `src/tick_queue.rs`、`src/scheduled_ticks.rs`、`src/tick_persistence.rs`、`src/nbt.rs`、`src/chest_loot.rs`、`src/minecart.rs`、`src/spawner.rs`、`src/effects.rs` | 保存・再読込とtick順序を対で確認する |
| Java／Mod境界 | `src/java_compat.rs`、`src/landing.rs`、`compat/` | jarは取得のみ。同梱しない |

テストはownerの隣にあります（同じファイルの `#[cfg(test)] mod tests`、または `src/*_tests.rs`）。
提案段階の再設計（root reform の chunk ownership 案など）は [specs/README.md](../specs/README.md#このページの読み方)
を参照してください。現行の境界は上の表と `policy.json` です。

## 6. 一つの変更を追う（worked example）

例として「プレイヤー移動フレームの拒否条件を変える」を追います。実装済みの拒否（非有限値・world border外）を
別の条件に広げる／狭める、という小さな変更です。

1. **発見**: シンボルで探す。

   ```sh
   rg -n "valid_movement_frame|MAX_PLAY_FRAME" src
   ```

   `src/ingress_guard.rs` に定義があり、`src/main.rs` のフレーム読み取りと移動パケット分岐から呼ばれています。
2. **ownerを決める**: フレーム長と移動値の検証は `src/ingress_guard.rs`。ファイル末尾の `mod tests` に
   境界ケース（正常、非有限、world border外、短い/パディング、他パケット）があります。
3. **変更する**: 定数または検証条件を変え、**同じ場所に境界ケースを1つ足す**。`main.rs` の分岐は契約が変わらない限り触りません。
4. **速く確かめる**:

   ```sh
   cargo test --locked ingress_guard -- --test-threads=1
   ```

   サーバーも生成データも要らないunitテストです。このガイドの作業では未実行です（NOT RUN。ビルド予算）。
5. **経路を確かめる**: wireの振る舞いが変わるなら、ビルド後に
   `python3 tests/wire_smoke.py target/debug/megu`、または `bash tests/verify.sh`。
   `tests/protocol767_test.py` はCLIデコーダのknown-answer検査で、サーバーの受信経路を実行しないため**証明になりません**。
6. **提出する**: 実行したコマンドとexit、実行していない段階、変更したテスト名をPRに書く。
   「一部のテストが緑」を「全体合格」と書かない。

## 7. コミット前

```sh
git status                 # 生成データ・jar・秘密情報が混ざっていないか
git diff --check           # 空白エラー
git diff --stat
git add <path>...          # pathspecで明示。git add -A/-u は使わない
git commit -s -- <path>... # DCO。共有indexの他人の変更を巻き込まない
```

- 生成物、`*.jar`、`*.class`、マッピング、`world_overlay.bin`、`.env` をコミットしない。
- `bash tools/debt_ratchet.sh`（凍結した上限）と `bash tools/clippy_ratchet.sh`（ルート＋14クレート0警告）を回す。数が増えていたら自分の変更が原因かを先に確かめる。
- 変更した doc の相対リンクとアンカーは `python3 tools/docs_link_audit.py`（`docs/**/*.md` と README が対象）、doc と実装の食い違いは `python3 tools/docs_sync_audit.py --strict` で確認する。
- 検証していないことを「確認済み」と書かない。実行しなかったコマンドは、依存（jar、EULA、depsgx、時間）とともに残す。
