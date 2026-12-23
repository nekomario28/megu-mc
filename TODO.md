# 作業キュー

現在の作業状態は[specs/README.md](specs/README.md)、次に進む順序と出口条件は[specs/ROADMAP.md](specs/ROADMAP.md)、目標と合格条件は[specs/PLAN.md](specs/PLAN.md)を参照してください。

このファイルに別のチェックリストや過去の測定値を複製しません。詳細な試行・失敗・数値は対応する `evidence/` に、設計判断は各specに記録します。最初の変更を始めるときは [CONTRIBUTING.md](CONTRIBUTING.md) と [開発ガイド](docs/development.md) を参照してください。過去のTODOログはGit履歴に残っていますが、現在状態の根拠には使いません。

以下は「次に何を着地させるか」のキューです。数値の正本は各監査ツールの出力と `evidence/` にあり、ここには転記しません。

## 出荷済み（`v0.1.0-beta.18` — Vanilla 1.21.1 完全パリティ仕上げ ＋ Megu 独自機能の本配線＆無駄計算撤去 ＋ 全 CI/5 OS リリース全緑化）

- **Beta 18 — 視覚・プレイ最終パリティ、Megu 拡張の本配線＆フレーム最適化、レガシー整理**:
  - **ライブ 3D インベントリ・ペーパードール**: `InventoryPaperDollPass`（Vanilla `Lighting.setupForEntityInInventory` 準拠、フレーム毎割り当てゼロの grow-only ring buffer）により、サバイバル (`E`) とクリエイティブ・サバイバルタブの両方でプレイヤー本人のスキン・マント・防具・防具トリム・手持ちアイテム・カーソル追従 3D モデルを描画。
  - **作業台 UI ＆ 象徴エンティティ 3D パリティ**: 金床・エンチャント台・ビーコンの座標・スプライト・費用表示・ルーン文字列を Vanilla 1.21.1 バイトコード準拠へ刷新。クリーパー・ウィザー・アイアンゴーレム・クモ／洞窟グモ・ガスト・ブリーズ・ウォーデン・ボート／チェスト付きボート・トロッコ／スポナートロッコの 10 象徴シルエットを `ModelPart.Cube` ピクセル寸法で造形。
  - **サーバー挙動・保護・マルチ次元配線**: 壁掛け旗・壁掛け看板・壁掛け吊り看板の `canSurvive` / `updateShape` 連鎖ドロップ、`dispatch_damage_pre` の多次元化、土地保護（Claims）の乗り物境界（`step_live_vehicle`）およびメイス／ウィンドバースト吹き飛ばし（`wind_burst_apply`）へのライブ結線。
  - **Megu 拡張の連動＆無駄計算・レガシー整理**: 手持ち地図／額縁地図の毎フレーム再ステージング、外部シェーダーパック失敗時のバニラ維持＋画面通知 (`take_notice`)、統合サーバー稼働中の `shadowlight` / `lazycatchup` 即時反映、HUD エフェクト文字列メモ化、ネームタグ投影前 top-32 絞り込み、空パス uniform 書き込みスキップ、旧デッドコード回避シム撤去・`specs/client-1211-parity-manifest.json` 266/266 `WIRED_LIVE` 同期。
  - **超画質・GPU パイプライン統合配線**: `VideoPreset`（Fast/Balanced/High/Ultra）の実パラメータ展開と `MeguNatural` 4 段階シャドウ／HDR 差別化、`Clouds: Off/Fast/Fancy` の `render_config.clouds` 接続、`MeguNatural` での動的 `FluidSurface::Stylised` 水シェーダー切替＋セクション再ステージング、`MeguNatural` シェーディング階層統一＋シャドウ OFF 時ボリュメトリック通知、`COMPOSITE_TERRAIN_WGSL` への `comfort_exposure`・`indirect_light_bounce`・雲影本配線＋`MEGU_ENHANCED_OPTICS_WGSL` 単一正本化、`GpuRenderer` 既定のバニラ統一。
  - **音響・10 バス・BGM・ジュークボックス・方向付き字幕**: `AudioMixCore` の毎ブロック 10 バス音量リアルタイム追従、`active_music_voices` による BGM 途中切断根絶、`stop_category`、重複ブロック音＆手書きテーブル撤去、音符ブロック楽器解決＋`jukebox_song` データ駆動 Records バス再生、`ui.button.click` の Master バス化、`level_event` `global` 非減衰、`MusicContext`（タイトル／クレジット／エンドラ／水中）接続、`directional_audio` ITD 配線、`sounds.json` `subtitle` キー翻訳＋バニラ `Off` プリセットでも方向矢印 `<`/`>` を計算する字幕、プレースホルダ音の初回診断ログ。
  - **Claims 双方向同期 & Seamless Portals & C2S `0x12` ネイティブ配線**: `megu_proto::claims_wire`（Tag 1 チャンク差分／Tag 2 クォータ＋ロスター＋6権限／Tag 3 C2S 操作 5 種）、`src/lod_protocol.rs` での既定ビルド対応 C2S `0x12` ネイティブ処理＆Configuration `minecraft:register` 相互通知、参加／次元切替スナップショット＆6権限永続化、クライアント `KeyM` (`key.megu.claims`) 開閉＆ライブ同期、Seamless Portals サーバー側 `PortalProximityTracker`（`RegisterGate`＋`PrefetchHint`/`PrefetchCancel`）。
  - **全 CI / 5 プラットフォーム・リリース緑化**: Windows `\\?\` パス正規化（[tools/native_launcher_qa.py](tools/native_launcher_qa.py)）、クリーンルーム `scoreboard_criteria` テスト（[src/world_mechanisms.rs](src/world_mechanisms.rs)）、クリーンルーム `vanilla_mechanics_coverage_audit.py` データ駆動エンチャント判定。
- **Beta 17 — CI/リリース基盤・バニラハードコード 0 表化・実プレイ 13 欠陥修正・大規模 Modpack 耐久**:
  - [tools/block_behaviour_facts.py](tools/block_behaviour_facts.py) v8 でバニラ由来ハードコードテーブルを 0 表化、`live_runtime_seam_audit` 全 5 ルール 0 件、石切台・機織り機・作業台・カメラ揺れ・Adventure・壁掛け旗／吊り看板・戦闘 ID 撤去、12 Mod 4 クライアント耐久 E2E（[tests/modpack_soak_e2e.py](tests/modpack_soak_e2e.py)）＆3 OS デスクトップ QA ランブック（[docs/DESKTOP_QA_CHECKLIST.md](docs/DESKTOP_QA_CHECKLIST.md)）。
- **Beta 16 — 100% Vanilla 1.21.1 Survival & Creative 到達（Wave 0〜Wave 5）**:
  - Creative 13 タブ・Pick Block・Create New World・シングルプレイ Esc 一時停止、進捗 JSON 述語評価＆122 進捗 JAR フォールバック、レシピブック自動解放＋UI/ゴースト、統計全 9 カテゴリ＆`custom_stat` 全 75 種、スカルク 55 振動・レベルイベント 82 種・`SoundSource` 分離、チャット `ClickEvent`/`HoverEvent`/`insertion`、Tab 8×8 顔アイコン、独立 Resource Packs 画面、スポナー＆ストラクチャーブロック BER、物理オラクル tracked gaps 8→0、ライブ E2E（[tests/survival_creative_100_e2e.py](tests/survival_creative_100_e2e.py) 57/57・[tests/zero_setup_singleplayer_test.py](tests/zero_setup_singleplayer_test.py) 20/20・[tests/mod_compat_live_e2e.py](tests/mod_compat_live_e2e.py) 27/27）。
- **基盤出荷済み（`v0.1.0-beta.15` 以前から継続）**: ランチャー導入＆原子的アップグレード＆クロス OS 自動 QA（[tools/native_launcher_qa.py](tools/native_launcher_qa.py)）、11 strict ゲート＆フック/パケット網羅 gap 0、実 GPU 6 シーン視覚パリティ自動ゲート（[tools/visual_parity_ci_gate.py](tools/visual_parity_ci_gate.py)）、防具トリム・非 BMP Unifont・ホットパス割り当て削減。

## 出荷済み（`v0.1.0-beta.19` — M2 全範囲 85M セル 0 差 PASS ＋ GPU 遠景 LOD ＋ バイオーム/洞窟/水中/雨オーディオ ＋ ネイティブ `VCR1` 近接ボイス）

- **M2 全範囲ワールド生成 0 差 PASS（2026-12-23）**: `python3 tools/m2_worldgen_parity_proof.py --compare` と `--verify-receipt` が PASS。**85,065,728 / 85,065,728 セル・970 チャンク・ブロック差 0・ブロックエンティティ差 0**（Overworld 656 チャンク / Nether 162 / End 152、6 つの全範囲符号付きシード `i64::MIN`・`-4291758`・`-1`・`0`・`4242`・`i64::MAX`、到達可能 63 バイオーム、34 構造物）。receipt は `/data/m2/unified-full-proof/receipt-unified-pass.json`。採取側の固定条件は Tick 0 の `#minecraft:load` での `tick freeze` ＋ `gamerule spawnChunkRadius 0`、順次 forceload、`DECO` populate order の記録です。**限界**: 一般シードの populate 順は記録／明示入力であり vanilla の非同期スレッドスケジューラの再現ではありません。同じ仕事での M3 live スループットと 50 ms tick 予算の証明は別建てで未了です。
- **Protocol 767・strict 監査 0 gap**: `strict_vanilla_parity_audit.py --strict` は **11/11 PASS**、`v767_total_parity_audit.py` は Play C2S **58/58**・S2C **124/124**、Configuration S2C 17/17 / C2S 8/8、Login S2C 6/6 / C2S 5/5、および registry（`minecraft:block` 1060・`item` 1333・`entity_type` 130・`menu` 25・`data_component_type` 57・`custom_stat` 75）が全 100%。`client-1211-parity-manifest.json` は **266/266 `WIRED_LIVE`**（`tools/client_parity_gate.py`）、`block_sound_facts` v2 は **23 楽器**、`block_behaviour_facts` v8 は vanilla ハードコード表 0、`entity_physics_oracle` は 31 固定事実 / tracked gaps 0。
- **GPU 遠景 LOD 描画**: `LodVertex` ＋ `build_lod_column_mesh`（[client-port/src/lod.rs](client-port/src/lod.rs)）、遅延構築の霧ブレンド `LodTerrainPass`（[client-gpu/src/renderer.rs](client-gpu/src/renderer.rs)）、状態ごとの Vanilla `BlockState.getMapColor` RGB、ライブ `LodManager` 同期（`LodMode::Off` では計算ゼロ）。
- **バイオーム／洞窟／水中／雨オーディオ ＋ NoteBlock v2**: データパック／JAR のバイオーム BGM と `#minecraft:plays_underwater_music`、洞窟 mood、水中ループ／追加音、雨の環境音、全 23 種 `NoteBlockInstrument`（モブヘッドの `imitate.*` を含む）を実 `SoundSource` バスで再生。
- **Graphics Fast / Fancy / Fabulous! ＋ 純 Vanilla オーディオ既定**: Video 行 (0, 0) のライブ切替、`options.txt` `graphicsMode:` 永続化、`Settings → Shaders` の整理（残る項目はすべてライブかつ既定 OFF）、初回音響既定は `master: 100` / `music: 100` / `Loud Sound Limiter` OFF（`100%`）。
- **`VCR1` 近接ボイス（オプトイン、既定 OFF）**: サーバー側は埋め込み UDP リレー（`src/voice_bridge.rs`）で、`MEGU_VOICE_PORT`（未設定または `0` で純バニラ・ソケットを開かない）、`MEGU_VOICE_BIND`（既定 `127.0.0.1`、公開バインドは `MEGU_ALLOW_PUBLIC_BIND`）、`MEGU_VOICE_MAX_DISTANCE`（既定 48、4〜256 に clamp）、`MEGU_VOICE_WHISPER_DISTANCE`（既定 16、2 以上かつ max 以下）を boot 時に解決し、参加時に `megu:voice_v1` の `VCFG`（UDP ポート＋CSPRNG のセッション 16 バイト秘密鍵＋距離）を送出します。不正な設定は voice を無効化して理由をログする fail-closed です。クライアント側は `client-app/src/voice_client.rs`（`Vcr1VoiceClient`、IMA-ADPCM 20 ms/48 kHz、`pw-cat`/`parec`/`arecord` 取り込み＋null フォールバック、`Voice` バス 9 への PCM 送出）、Settings → Audio の近接ボイス／送信方式／マイクミュート（既定 OFF、`KeyV`/`KeyN`）、および `client-gpu/src/live_session.rs`＋`window.rs` のライブ `VCFG` 受信・毎フレーム pump・3D 位置パンニングまで結線完了。
- **`megu-modules.toml` オプトイン・モジュール設定**: `server-files` の `ModulesConfig`（厳格 TOML サブセット・7 モジュール全 OFF 既定）をサーバー起動時に読み込み、再読込時も差し替えます。ファイル不在は既定 OFF、パース失敗は理由をログして全 OFF に倒す fail-closed。
- **`layers_check` 側の構造整理**: `BlockBehaviourFacts` の読み込み経路を `src/block_registry.rs` に一本化（事実の正本は `assets/block_behaviour_facts_1211.json` v8）。

## 次にやる（`0.1.0` stable に向けて）

1. **実機デスクトップ最終スモーク & コミュニティ QA** — [docs/DESKTOP_QA_CHECKLIST.md](docs/DESKTOP_QA_CHECKLIST.md) に沿った Windows 10/11（DX12/Vulkan）・macOS（Apple Silicon / Intel Metal）実機での GUI 起動・IME・オーディオ・ランチャー更新確認と、外部実 Modpack の長期ソーク。
2. **M3 equal-work live 証明 & `0.1.0` リリース候補サインオフ** — 同じ仕事量での live スループット比較と 50 ms tick 予算の証明、同一 SHA での全ゲート収集。
3. **Megu 独自拡張（`0.1.0` stable 以降）** — [specs/ROADMAP.md](specs/ROADMAP.md) のゲームプレイ拡張（任意 Opus プラグイン・アーケード・MCChat 分散ソーシャル）および Two-Target（26.x）追従。
