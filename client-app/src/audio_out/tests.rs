// SPDX-License-Identifier: LGPL-3.0-or-later
    use super::*;

    #[test]
    fn wav_sink_writes_patchable_header_and_samples() {
        let path = std::env::temp_dir().join(format!("mc-wav-{}.wav", std::process::id()));
        {
            let mut sink = WavSink::create(&path).unwrap();
            sink.push(&[0, 1000, -1000, 32767, -32768, 0]).unwrap();
        }
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(&bytes[0..4], b"RIFF");
        assert_eq!(
            u32::from_le_bytes(bytes[4..8].try_into().unwrap()) as usize,
            bytes.len() - 8
        );
        assert_eq!(u32::from_le_bytes(bytes[40..44].try_into().unwrap()), 12);
        assert_eq!(&bytes[8..12], b"WAVE");
        assert_eq!(u16::from_le_bytes(bytes[22..24].try_into().unwrap()), 2);
        assert_eq!(
            u32::from_le_bytes(bytes[24..28].try_into().unwrap()),
            MIX_SAMPLE_RATE
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn pcm_queue_drops_oldest_when_full_and_stops_after_close() {
        let q = PcmQueue::new(8);
        q.push(vec![1, 2, 3, 4]);
        q.push(vec![5, 6, 7, 8]);
        // Over capacity: oldest chunk dropped, newer stays queued.
        q.push(vec![9, 9]);
        assert!(q.dropped_chunks() >= 1);
        assert_eq!(q.pop(Duration::from_millis(0)), Some(vec![5, 6, 7, 8]));
        assert_eq!(q.pop(Duration::from_millis(0)), Some(vec![9, 9]));
        // Oversized chunks are rejected wholesale.
        q.push(vec![0; 9]);
        let g = unpoison(q.inner.lock());
        assert!(g.chunks.is_empty());
        drop(g);
        q.close();
        assert_eq!(q.pop(Duration::from_millis(5)), None);
    }

    #[test]
    fn pcm_queue_pop_blocking_survives_idle_silence_until_closed() {
        let q = Arc::new(PcmQueue::new(64));
        let q_rx = q.clone();
        let reader = std::thread::spawn(move || {
            let first = q_rx.pop_blocking();
            let second = q_rx.pop_blocking();
            (first, second)
        });
        // Sleep past the old 100 ms timeout before pushing: the writer must
        // stay open instead of treating silence as EOF.
        std::thread::sleep(Duration::from_millis(130));
        q.push(vec![42, 43]);
        q.close();
        let (first, second) = reader.join().unwrap();
        assert_eq!(first, Some(vec![42, 43]));
        assert_eq!(second, None);
    }

    #[test]
    fn open_sink_off_and_null_are_silent_success() {
        let (sink, warn) = open_sink(&AudioSinkKind::Off);
        assert!(warn.is_none());
        assert_eq!(sink.label(), "null");
        let (sink, warn) = open_sink(&AudioSinkKind::Null);
        assert!(warn.is_none());
        assert_eq!(sink.label(), "null");
    }

    // ------------------------------------------------------------------
    // Async decode queue (ledger L26)
    // ------------------------------------------------------------------

    /// Minimal [`DecodeJob`] for queue/pipeline tests — the library is an
    /// empty `SoundLibrary` since injected decoders never touch it.
    fn test_decode_job(order: u64, key: &str, size_hint: usize) -> DecodeJob {
        DecodeJob {
            order,
            source_key: PathBuf::from(key),
            size_hint,
            library: Arc::new(RwLock::new(SoundLibrary::empty())),
            source: SoundSourceData::File(PathBuf::from(format!("/{key}.ogg"))),
            name: key.to_string(),
            label: key.to_string(),
            category: 0,
            position: None,
            entity_id: None,
            volume: 1.0,
            pitch: 1.0,
            seed: 0,
            max_range_m: f32::INFINITY,
        }
    }

    fn decoded_outcome() -> DecodeOutcome {
        DecodeOutcome::Decoded {
            mono: Arc::new(vec![0.0; 8]),
            stereo: None,
        }
    }

    #[test]
    fn decode_queue_is_fifo_and_close_discards_backlog() {
        let q = DecodeQueue::new(8, 1 << 20);
        for i in 0..3 {
            let r = q.push(test_decode_job(i, &format!("s{i}"), 10));
            assert!(r.accepted);
        }
        assert_eq!(q.pop_blocking().unwrap().order, 0);
        q.close();
        // The remaining backlog is discarded, not drained.
        assert!(q.pop_blocking().is_none());
        assert!(!q.push(test_decode_job(9, "late", 10)).accepted);
        let g = unpoison(q.inner.lock());
        assert_eq!(g.dropped, 1, "only the post-close push counts as dropped");
    }

    #[test]
    fn decode_queue_cap_evicts_same_source_then_declines() {
        // Byte cap 100: a(30)+b(30)+a(30)+b(30) = 120 overflows, so the
        // fourth push evicts the oldest same-source job ("b" order 2).
        let q = DecodeQueue::new(8, 100);
        for (order, key) in [(1, "a"), (2, "b"), (3, "a"), (4, "b")] {
            assert!(q.push(test_decode_job(order, key, 30)).accepted);
        }
        let mut orders = Vec::new();
        for _ in 0..3 {
            orders.push(q.pop_blocking().unwrap().order);
        }
        assert_eq!(orders, vec![1, 3, 4], "oldest same-source job evicted");
        q.close();

        // Refill to 90/100 bytes across three sources, then a fourth
        // unrelated source cannot fit — decline without evicting.
        let q = DecodeQueue::new(8, 100);
        for (order, key) in [(10, "a"), (11, "b"), (12, "c")] {
            assert!(q.push(test_decode_job(order, key, 30)).accepted);
        }
        let r = q.push(test_decode_job(13, "d", 30));
        assert!(!r.accepted, "unrelated-source job must be declined");
        assert_eq!(r.evicted, 0, "decline must not evict other sources");
        let g = unpoison(q.inner.lock());
        assert_eq!(g.jobs.len(), 3);
        drop(g);
        q.close();
    }

    #[test]
    fn decode_queue_job_cap_evicts_only_same_source() {
        let q = DecodeQueue::new(2, 1 << 20);
        assert!(q.push(test_decode_job(1, "a", 1)).accepted);
        assert!(q.push(test_decode_job(2, "b", 1)).accepted);
        // "c" fits nowhere: evicting same-source (none) can't help.
        assert!(!q.push(test_decode_job(3, "c", 1)).accepted);
        // "a" again: evicts oldest "a" (order 1), keeps "b".
        let r = q.push(test_decode_job(4, "a", 1));
        assert!(r.accepted);
        assert_eq!(r.evicted, 1);
        assert_eq!(q.pop_blocking().unwrap().order, 2);
        assert_eq!(q.pop_blocking().unwrap().order, 4);
        q.close();
    }

    #[test]
    fn decode_pipeline_returns_results_in_submission_order() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let seen_rx = seen.clone();
        let mut pipe = DecodePipeline::spawn_with(move |job| {
            seen_rx
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(job.order);
            decoded_outcome()
        })
        .unwrap();
        for i in 0..5u64 {
            assert!(
                pipe.queue
                    .push(test_decode_job(i, &format!("s{i}"), 1))
                    .accepted
            );
        }
        let mut got = Vec::new();
        for _ in 0..5 {
            let (job, _outcome) = pipe
                .results
                .recv_timeout(Duration::from_secs(5))
                .expect("worker must answer every job");
            got.push(job.order);
        }
        pipe.shutdown();
        assert_eq!(got, vec![0, 1, 2, 3, 4], "results must stay in order");
        assert_eq!(
            *seen.lock().unwrap_or_else(|e| e.into_inner()),
            vec![0, 1, 2, 3, 4]
        );
    }

    #[test]
    fn decode_pipeline_shutdown_discards_backlog_promptly() {
        let decodes = Arc::new(AtomicUsize::new(0));
        let d = decodes.clone();
        let mut pipe = DecodePipeline::spawn_with(move |_job| {
            d.fetch_add(1, Ordering::Relaxed);
            std::thread::sleep(Duration::from_millis(150));
            decoded_outcome()
        })
        .unwrap();
        for i in 0..8u64 {
            assert!(
                pipe.queue
                    .push(test_decode_job(i, &format!("s{i}"), 1))
                    .accepted
            );
        }
        // Let the worker pick up the first job, then close: the backlog
        // must be discarded — shutdown waits on at most the in-flight
        // decode, never the whole queue.
        std::thread::sleep(Duration::from_millis(50));
        let t = Instant::now();
        pipe.shutdown();
        assert!(
            t.elapsed() < Duration::from_secs(2),
            "shutdown blocked on backlog: {:?}",
            t.elapsed()
        );
        assert!(
            decodes.load(Ordering::Relaxed) <= 2,
            "backlog decoded anyway: {}",
            decodes.load(Ordering::Relaxed)
        );
    }

    /// Minimal asset fixture: one `test.ping` event resolving to a plain
    /// file source (contents are never decoded — tests inject the
    /// decoder).
    fn decode_test_assets() -> PathBuf {
        // Parallel tests share the process — the fixture dir must be
        // unique per call or one test's `remove_dir_all` races another's
        // library load.
        static FIXTURE_SEQ: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "mc-decode-fix-{}-{}",
            std::process::id(),
            FIXTURE_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("indexes")).unwrap();
        let h1 = "aa".repeat(20);
        let h3 = "cc".repeat(20);
        for h in [&h1, &h3] {
            std::fs::create_dir_all(dir.join(format!("objects/{}", &h[..2]))).unwrap();
        }
        std::fs::write(
            dir.join(format!("objects/{}/{}", &h1[..2], h1)),
            b"ogg-bytes",
        )
        .unwrap();
        std::fs::write(
            dir.join(format!("objects/{}/{}", &h3[..2], h3)),
            br#"{"test.ping": {"sounds": [{"name": "test/ping1"}]}}"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("indexes/fix.json"),
            format!(
                r#"{{"objects": {{
                    "minecraft/sounds/test/ping1.ogg": {{"hash": "{h1}", "size": 9}},
                    "minecraft/sounds.json": {{"hash": "{h3}", "size": 300}}
                }}}}"#
            ),
        )
        .unwrap();
        dir
    }

    fn decode_test_runtime() -> AudioRuntime {
        let dir = decode_test_assets();
        let cfg = AudioSessionConfig {
            sink: AudioSinkKind::Null,
            assets_dir: Some(dir),
            asset_index: Some("fix".to_string()),
            game_dir: None,
            max_volume_cap: 1.0,
            max_concurrent_same_sound: 4,
            subtitle_path: None,
            subtitles_to_stderr: false,
        };
        AudioRuntime::new(&cfg)
    }

    fn ping_event() -> WireSoundEvent {
        WireSoundEvent {
            name: Some("test.ping".to_string()),
            registry_id: None,
            category: 0,
            position: Some([1.0, 64.0, 1.0]),
            entity_id: None,
            volume: 1.0,
            pitch: 1.0,
            seed: 0,
            fixed_range: None,
        }
    }

    /// A decoder parked on a channel gate: each call waits for one token,
    /// so a test controls exactly when each decode finishes.
    fn gated_pipeline() -> (DecodePipeline, mpsc::Sender<()>, Arc<AtomicUsize>) {
        let (tx, rx) = mpsc::channel::<()>();
        let calls = Arc::new(AtomicUsize::new(0));
        let c = calls.clone();
        let pipe = DecodePipeline::spawn_with(move |_job| {
            c.fetch_add(1, Ordering::Relaxed);
            let _ = rx.recv();
            decoded_outcome()
        })
        .unwrap();
        (pipe, tx, calls)
    }

    #[test]
    fn ingest_returns_before_decode_finishes_then_submits_in_order() {
        let mut rt = decode_test_runtime();
        let (pipe, gate, calls) = gated_pipeline();
        rt.decode = Some(pipe);

        let t = Instant::now();
        rt.ingest(&ping_event());
        rt.ingest(&ping_event());
        let elapsed = t.elapsed();
        assert!(
            elapsed < Duration::from_millis(500),
            "ingest blocked on decode: {elapsed:?}"
        );
        assert_eq!(rt.decode_outstanding, 2, "both jobs queued, none drained");
        assert_eq!(rt.mixer.voice_count(), 0, "nothing may submit early");

        // Release the first decode only: its result must reach the mixer
        // while the second job is still parked.
        gate.send(()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            rt.pump_frames(64);
            if rt.stats().events_submitted >= 1 {
                break;
            }
            assert!(Instant::now() < deadline, "first decode never landed");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(rt.stats().events_submitted, 1);
        assert_eq!(rt.decode_outstanding, 1);

        gate.send(()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            rt.pump_frames(64);
            if rt.stats().events_submitted >= 2 {
                break;
            }
            assert!(Instant::now() < deadline, "second decode never landed");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(calls.load(Ordering::Relaxed), 2);
        rt.finish();
    }

    // ------------------------------------------------------------------
    // Armor foley
    // ------------------------------------------------------------------

    #[test]
    fn classify_armor_foley_picks_highest_tier_present() {
        assert_eq!(classify_armor_foley(&[]), ArmorFoleyMaterial::None);
        assert_eq!(
            classify_armor_foley(&["minecraft:leather_boots", "leather_cap"]),
            ArmorFoleyMaterial::Leather
        );
        assert_eq!(
            classify_armor_foley(&["chainmail_chestplate"]),
            ArmorFoleyMaterial::Chainmail
        );
        assert_eq!(
            classify_armor_foley(&["golden_leggings"]),
            ArmorFoleyMaterial::Gold
        );
        // Mixed loadouts resolve to the highest vanilla armor tier.
        assert_eq!(
            classify_armor_foley(&[
                "leather_helmet",
                "minecraft:iron_chestplate",
                "leather_boots"
            ]),
            ArmorFoleyMaterial::Iron
        );
        assert_eq!(
            classify_armor_foley(&["netherite_boots", "diamond_chestplate"]),
            ArmorFoleyMaterial::Netherite
        );
        assert_eq!(
            classify_armor_foley(&["iron_helmet", "chainmail_leggings"]),
            ArmorFoleyMaterial::Iron
        );
        // Mod namespaces and compound names still resolve by token.
        assert_eq!(
            classify_armor_foley(&["somemod:steel_chainmail_coif"]),
            ArmorFoleyMaterial::Chainmail
        );
        // Non-armor / unknown materials stay silent.
        assert_eq!(
            classify_armor_foley(&["turtle_helmet", "elytra", "carved_pumpkin"]),
            ArmorFoleyMaterial::None
        );
        // Token matching: "iron" inside unrelated names does not count.
        assert_eq!(
            classify_armor_foley(&["iron_golem_spawn_egg"]),
            ArmorFoleyMaterial::None
        );
    }

    #[test]
    fn armor_foley_cue_is_quiet_and_in_spec_duration() {
        for m in [
            ArmorFoleyMaterial::Leather,
            ArmorFoleyMaterial::Chainmail,
            ArmorFoleyMaterial::Iron,
            ArmorFoleyMaterial::Gold,
            ArmorFoleyMaterial::Diamond,
            ArmorFoleyMaterial::Netherite,
        ] {
            let cue = m.cue();
            assert!(cue.gain_db <= -20.0, "foley must stay subtle: {cue:?}");
            assert!(
                (35..=60).contains(&cue.duration_ms),
                "duration out of spec: {cue:?}"
            );
            assert!(cue.center_hz > 0.0);
        }
        let none = ArmorFoleyMaterial::None.cue();
        assert_eq!(none.duration_ms, 0);
    }

    #[test]
    fn synthesize_armor_foley_pcm_is_silent_for_none_and_zero_intensity() {
        assert!(synthesize_armor_foley_pcm(ArmorFoleyMaterial::None, 1.0, 48_000, 7).is_empty());
        for m in [
            ArmorFoleyMaterial::Iron,
            ArmorFoleyMaterial::Leather,
            ArmorFoleyMaterial::Netherite,
        ] {
            assert!(synthesize_armor_foley_pcm(m, 0.0, 48_000, 7).is_empty());
            assert!(synthesize_armor_foley_pcm(m, f32::NAN, 48_000, 7).is_empty());
            assert!(synthesize_armor_foley_pcm(m, -1.0, 48_000, 7).is_empty());
            assert!(synthesize_armor_foley_pcm(m, 1.0, 0, 7).is_empty());
        }
    }

    #[test]
    fn synthesize_armor_foley_pcm_is_bounded_finite_and_non_clipping() {
        for m in [
            ArmorFoleyMaterial::Iron,
            ArmorFoleyMaterial::Chainmail,
            ArmorFoleyMaterial::Leather,
            ArmorFoleyMaterial::Gold,
            ArmorFoleyMaterial::Diamond,
            ArmorFoleyMaterial::Netherite,
        ] {
            let pcm = synthesize_armor_foley_pcm(m, 1.0, 48_000, 42);
            let expected = usize::from(m.cue().duration_ms) * 48;
            assert_eq!(pcm.len(), expected, "{m:?} length");
            let peak = pcm.iter().map(|s| s.unsigned_abs()).max().unwrap_or(0);
            assert!(peak > 0, "{m:?} must not be silent");
            // ~0.9 full-scale ceiling: no clipping ever.
            assert!(peak <= 30_000, "{m:?} peak {peak} too hot");
        }
    }

    #[test]
    fn synthesize_armor_foley_pcm_is_deterministic_for_fixed_seed() {
        let a = synthesize_armor_foley_pcm(ArmorFoleyMaterial::Iron, 0.8, 48_000, 99);
        let b = synthesize_armor_foley_pcm(ArmorFoleyMaterial::Iron, 0.8, 48_000, 99);
        assert_eq!(a, b, "same seed must reproduce identical PCM");
        let c = synthesize_armor_foley_pcm(ArmorFoleyMaterial::Iron, 0.8, 48_000, 100);
        assert_ne!(a, c, "different seeds should differ");
        // Intensity scales loudness: half intensity <= full-intensity peak.
        let loud = synthesize_armor_foley_pcm(ArmorFoleyMaterial::Iron, 1.0, 48_000, 7);
        let quiet = synthesize_armor_foley_pcm(ArmorFoleyMaterial::Iron, 0.5, 48_000, 7);
        let peak = |p: &[i16]| p.iter().map(|s| s.unsigned_abs()).max().unwrap_or(0);
        assert!(peak(&quiet) < peak(&loud));
    }

    fn foley_runtime(max_volume_cap: f32) -> AudioRuntime {
        AudioRuntime::new(&AudioSessionConfig {
            sink: AudioSinkKind::Null,
            assets_dir: None,
            asset_index: None,
            game_dir: None,
            max_volume_cap,
            max_concurrent_same_sound: 4,
            subtitle_path: None,
            subtitles_to_stderr: false,
        })
    }

    #[test]
    fn trigger_armor_foley_submits_players_channel_voice() {
        let mut rt = foley_runtime(1.0);
        assert!(!rt.trigger_armor_foley(ArmorFoleyMaterial::None, 1.0));
        assert!(!rt.trigger_armor_foley(ArmorFoleyMaterial::Iron, 0.0));
        assert_eq!(rt.stats().events_submitted, 0);

        assert!(rt.trigger_armor_foley(ArmorFoleyMaterial::Iron, 1.0));
        rt.pump_frames(64);
        assert_eq!(rt.stats().events_submitted, 1);
        assert_eq!(rt.mixer.voice_count(), 1, "the foley voice must be live");
        let labels = rt.mixer.voice_labels();
        assert_eq!(labels, ["megu.armor_foley"]);
        // No position + no entity => 2D bypass voice (centered, no reverb).
        let debug = rt.mixer.voice_debug();
        assert_eq!(debug.len(), 1);
        assert!(!debug[0].4, "foley must not spatialize");
        rt.finish();
    }

    #[test]
    fn trigger_armor_foley_respects_zero_volume_cap() {
        let mut rt = foley_runtime(0.0);
        assert!(!rt.trigger_armor_foley(ArmorFoleyMaterial::Netherite, 1.0));
        rt.pump_frames(64);
        assert_eq!(rt.stats().events_submitted, 0);
        rt.finish();
    }

    #[test]
    fn set_environment_hint_reaches_the_mixer() {
        let mut rt = foley_runtime(1.0);
        assert_eq!(rt.mixer.environment_hint(), EnvironmentAudioHint::default());
        rt.set_environment_hint(EnvironmentAudioHint {
            underwater_lowpass: 0.0,
            cave_reverb_mix: 0.6,
            rain_eaves_occlusion: 0.4,
        });
        let hint = rt.mixer.environment_hint();
        assert_eq!(hint.cave_reverb_mix, 0.6);
        assert_eq!(hint.rain_eaves_occlusion, 0.4);
        rt.finish();
    }

    #[test]
    fn stop_sound_cancels_in_flight_decode_but_not_later_ones() {
        let mut rt = decode_test_runtime();
        let (pipe, gate, _calls) = gated_pipeline();
        rt.decode = Some(pipe);

        rt.ingest(&ping_event());
        // Stop arrives while the decode is parked: it must cancel the
        // in-flight job exactly like a queued mixer event.
        rt.ingest_stop(&WireStopSound {
            category: None,
            name: Some("test.ping".to_string()),
        });
        gate.send(()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while rt.decode_outstanding > 0 {
            rt.pump_frames(64);
            assert!(Instant::now() < deadline, "decode never drained");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(
            rt.stats().events_submitted,
            0,
            "stopped decode must never reach the mixer"
        );
        assert_eq!(rt.mixer.voice_count(), 0);

        // A sound ingested *after* the stop is unaffected.
        rt.ingest(&ping_event());
        gate.send(()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            rt.pump_frames(64);
            if rt.stats().events_submitted >= 1 {
                break;
            }
            assert!(Instant::now() < deadline, "post-stop decode never landed");
            std::thread::sleep(Duration::from_millis(5));
        }
        rt.finish();
    }

    // ------------------------------------------------------------------
    // DSP root-cause: listener-angle ingestion, vanilla bypass, voice steal
    // ------------------------------------------------------------------

    /// Sink that retains every pushed s16 block for offline assertions.
    struct CaptureSink {
        blocks: Arc<Mutex<Vec<i16>>>,
    }

    impl AudioSink for CaptureSink {
        fn push(&mut self, pcm: &[i16]) -> Result<(), String> {
            self.blocks
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .extend_from_slice(pcm);
            Ok(())
        }
        fn label(&self) -> &'static str {
            "capture"
        }
        fn requires_realtime_cadence(&self) -> bool {
            false
        }
    }

    fn rms_channel(pcm: &[i16], ch: usize) -> f64 {
        let mut sum = 0.0_f64;
        let mut n = 0usize;
        for frame in pcm.as_chunks::<2>().0 {
            let s = f64::from(frame[ch]);
            sum += s * s;
            n += 1;
        }
        (sum / n.max(1) as f64).sqrt()
    }

    fn mono_tone(frames: usize) -> Arc<DecodedPcm> {
        Arc::new(DecodedPcm::Mono(Arc::new(
            (0..frames).map(|i| (i as f32 * 0.05).sin() * 0.5).collect(),
        )))
    }

    fn play_cmd(voice_id: u64, pcm: &Arc<DecodedPcm>, pos: [f32; 3], category: i32) -> AudioCmd {
        AudioCmd::PlayDecoded {
            voice_id,
            pcm: Arc::clone(pcm),
            pos,
            entity_id: None,
            volume: 1.0,
            pitch: 1.0,
            attenuation_distance: 16.0,
            is_2d: false,
            category,
            label: "test.tone".to_string(),
        }
    }

    /// Looping twin of [`play_cmd`] on the 2D bypass (`is_2d: true`): the
    /// capture then carries the clip frames unscaled (admission gain is
    /// exactly 1.0 and the limiter is a no-op below the 0.8 knee), so the
    /// loop seam can be asserted sample-accurately.
    fn play_looping_cmd(voice_id: u64, pcm: &Arc<DecodedPcm>, category: i32) -> AudioCmd {
        AudioCmd::PlayDecodedLooping {
            voice_id,
            pcm: Arc::clone(pcm),
            pos: [0.0, 64.0, 0.0],
            entity_id: None,
            volume: 1.0,
            pitch: 1.0,
            attenuation_distance: 16.0,
            is_2d: true,
            category,
            label: "test.tone".to_string(),
        }
    }

    /// Core over a capturing sink at the mix rate, plus its command ring, its
    /// telemetry and the captured interleaved i16 stream.
    fn capturing_core() -> (
        AudioMixCore,
        Arc<Mutex<Vec<i16>>>,
        AudioCmdRing,
        AudioMixTelemetry,
    ) {
        let captured = Arc::new(Mutex::new(Vec::new()));
        let core = AudioMixCore::new(
            Box::new(CaptureSink {
                blocks: Arc::clone(&captured),
            }),
            &AudioMixThreadOptions::default(),
        );
        (
            core,
            captured,
            AudioCmdRing::new(AUDIO_CMD_RING_CAPACITY),
            AudioMixTelemetry::default(),
        )
    }

    /// Snapshot of the interleaved i16 samples written to the sink so far.
    fn captured_pcm(captured: &Arc<Mutex<Vec<i16>>>) -> Vec<i16> {
        captured.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// A vanilla looping `SoundInstance` must stay sounding across blocks and
    /// wrap sample-accurately: 64 frames rendered over three 128-frame blocks
    /// is 384 output frames, i.e. six loop periods, and every output frame
    /// must be the clip frame at `n % 64`. Pre-fix the voice retired after its
    /// first 64 frames and everything after that was silence.
    #[test]
    fn looping_voice_wraps_sample_accurately_across_blocks() {
        let (mut core, captured, ring, telemetry) = capturing_core();
        core.set_listener_pose([0.0, 64.0, 0.0], [0.0; 3], 0.0, 0.0, false);
        // Strictly increasing ramp, all below the limiter knee: a wrap shows
        // up as a jump back to the first value.
        let clip: Vec<f32> = (0..64).map(|i| 0.1 + i as f32 * 0.005).collect();
        let pcm = Arc::new(DecodedPcm::Mono(Arc::new(clip.clone())));
        assert!(ring.try_push(play_looping_cmd(11, &pcm, SOUND_CATEGORY_WEATHER)));
        for _ in 0..3 {
            core.step_one_block(&ring, &telemetry);
        }
        assert!(
            core.slots
                .iter()
                .any(|s| s.active && s.voice_id == 11 && s.looping),
            "a looping voice must stay active past its sample end"
        );
        assert_eq!(telemetry.active_voices.load(Ordering::Relaxed), 1);
        let out = captured_pcm(&captured);
        assert_eq!(out.len(), 3 * AUDIO_MIX_BLOCK_SAMPLES);
        for n in 0..out.len() / 2 {
            let want = f32_to_s16(clip[n % 64]);
            assert_eq!(
                out[2 * n],
                want,
                "L frame {n} (loop frame {}) did not wrap sample-accurately",
                n % 64
            );
            assert_eq!(out[2 * n + 1], want, "R frame {n} (loop frame {})", n % 64);
        }
        // Six full periods plus the seam frames really did render audio.
        assert!(out.iter().any(|&s| s != 0), "loop rendered silence");
    }

    /// The unchanged one-shot path: `PlayDecoded` still retires at sample end
    /// and leaves digital silence behind — the looping flag must not leak into
    /// existing callers.
    #[test]
    fn one_shot_voice_still_retires_at_sample_end() {
        let (mut core, captured, ring, telemetry) = capturing_core();
        let pcm = Arc::new(DecodedPcm::Mono(Arc::new(vec![0.25; 64])));
        assert!(ring.try_push(AudioCmd::PlayDecoded {
            voice_id: 61,
            pcm: Arc::clone(&pcm),
            pos: [0.0, 64.0, 0.0],
            entity_id: None,
            volume: 1.0,
            pitch: 1.0,
            attenuation_distance: 16.0,
            is_2d: true,
            category: SOUND_CATEGORY_BLOCK,
            label: "test.tone".to_string(),
        }));
        for _ in 0..2 {
            core.step_one_block(&ring, &telemetry);
        }
        assert!(
            !core.slots.iter().any(|s| s.active),
            "a one-shot must retire at sample end"
        );
        let out = captured_pcm(&captured);
        assert_eq!(out[0], f32_to_s16(0.25), "the clip must have sounded");
        assert!(
            out[AUDIO_MIX_BLOCK_SAMPLES..].iter().all(|&s| s == 0),
            "a finished one-shot must leave digital silence"
        );
    }

    /// An empty payload can never be wrapped: a looping voice over zero frames
    /// retires on its first block instead of spinning on `cursor % 0`.
    #[test]
    fn empty_pcm_looping_voice_retires_without_hanging() {
        let (mut core, captured, ring, telemetry) = capturing_core();
        let pcm = Arc::new(DecodedPcm::Mono(Arc::new(Vec::new())));
        assert!(ring.try_push(play_looping_cmd(51, &pcm, SOUND_CATEGORY_WEATHER)));
        core.step_one_block(&ring, &telemetry);
        assert_eq!(telemetry.blocks_mixed.load(Ordering::Relaxed), 1);
        assert!(
            !core.slots.iter().any(|s| s.active),
            "an empty looping clip must retire immediately"
        );
        assert!(captured_pcm(&captured).iter().all(|&s| s == 0));
        // The mix thread keeps its cadence: later blocks still run.
        for _ in 0..3 {
            core.step_one_block(&ring, &telemetry);
        }
        assert_eq!(telemetry.blocks_mixed.load(Ordering::Relaxed), 4);
    }

    /// `StopVoice` de-clicks: the voice keeps sounding at the moment of the
    /// stop, ramps linearly to silence over ~5 ms (240 frames) and then frees
    /// its slot — no step from full level to zero.
    #[test]
    fn stop_voice_ramps_a_looping_voice_out_and_frees_the_slot() {
        let (mut core, captured, ring, telemetry) = capturing_core();
        let pcm = Arc::new(DecodedPcm::Mono(Arc::new(vec![0.4; 4096])));
        assert!(ring.try_push(play_looping_cmd(31, &pcm, SOUND_CATEGORY_WEATHER)));
        core.step_one_block(&ring, &telemetry);
        let level = f32_to_s16(0.4);
        assert_eq!(captured_pcm(&captured)[0], level);
        assert!(ring.try_push(AudioCmd::StopVoice { voice_id: 31 }));
        // Block 2 = ramp frames 0..128, block 3 = ramp frames 128..240 (the
        // release retires the voice at ramp frame 239).
        for _ in 0..2 {
            core.step_one_block(&ring, &telemetry);
        }
        let out = captured_pcm(&captured);
        let at = |frame: usize| out[2 * frame];
        assert_eq!(at(128), level, "the ramp must start at the current level");
        let half = at(248);
        assert!(
            (6000..7000).contains(&half),
            "ramp should be at ~half level 120 frames in: {half}"
        );
        assert!(
            out[2 * 368..].iter().all(|&s| s == 0),
            "the voice must be silent once the 5 ms ramp has finished"
        );
        // De-click: no sample-to-sample step anywhere near the stop. A hard
        // cut would jump the full level (≈13107) in one frame.
        let mut worst = 0i32;
        for frame in 120..380 {
            worst = worst.max((i32::from(at(frame)) - i32::from(at(frame + 1))).abs());
        }
        assert!(worst <= 100, "stopping clicked: {worst} counts per frame");
        assert!(
            !core.slots.iter().any(|s| s.active),
            "the faded voice must free its slot"
        );
    }

    /// `StopCategory` follows vanilla "stop sound by source": the looping
    /// voices in that category end, every other category keeps sounding.
    #[test]
    fn stop_category_stops_only_that_categories_voices() {
        let (mut core, captured, ring, telemetry) = capturing_core();
        let rain = Arc::new(DecodedPcm::Mono(Arc::new(vec![0.2; 512])));
        let ambience = Arc::new(DecodedPcm::Mono(Arc::new(vec![0.2; 512])));
        assert!(ring.try_push(play_looping_cmd(41, &rain, SOUND_CATEGORY_WEATHER)));
        assert!(ring.try_push(play_looping_cmd(42, &ambience, SOUND_CATEGORY_AMBIENT)));
        core.step_one_block(&ring, &telemetry);
        assert_eq!(telemetry.active_voices.load(Ordering::Relaxed), 2);
        captured.lock().unwrap_or_else(|e| e.into_inner()).clear();
        assert!(ring.try_push(AudioCmd::StopCategory {
            category: SOUND_CATEGORY_WEATHER
        }));
        for _ in 0..6 {
            core.step_one_block(&ring, &telemetry);
        }
        assert!(
            !core.slots.iter().any(|s| s.active && s.voice_id == 41),
            "the stopped category's loop must be gone"
        );
        assert!(
            core.slots
                .iter()
                .any(|s| s.active && s.voice_id == 42 && s.looping),
            "a different category's loop must keep sounding"
        );
        // Only the ambient loop is left: ~0.2, never silence.
        let out = captured_pcm(&captured);
        let last_block = &out[out.len() - AUDIO_MIX_BLOCK_SAMPLES..];
        assert!(
            last_block.iter().all(|&s| s == f32_to_s16(0.2)),
            "ambient loop must still be at full level after the weather stop"
        );
    }

    /// `PlayDecoded` + `SetVoiceLooping` is the same voice as
    /// `PlayDecodedLooping`, and clearing the flag mid-flight lets the current
    /// pass finish at sample end.
    #[test]
    fn set_voice_looping_retunes_a_running_voice() {
        let (mut core, _captured, ring, telemetry) = capturing_core();
        let pcm = mono_tone(64);
        assert!(ring.try_push(play_cmd(21, &pcm, [0.0, 64.0, 0.0], 3)));
        assert!(ring.try_push(AudioCmd::SetVoiceLooping {
            voice_id: 21,
            looping: true
        }));
        for _ in 0..3 {
            core.step_one_block(&ring, &telemetry);
        }
        assert!(
            core.slots
                .iter()
                .any(|s| s.active && s.voice_id == 21 && s.looping),
            "the queued voice must pick up the loop flag before admission"
        );
        assert!(ring.try_push(AudioCmd::SetVoiceLooping {
            voice_id: 21,
            looping: false
        }));
        for _ in 0..2 {
            core.step_one_block(&ring, &telemetry);
        }
        assert!(
            !core.slots.iter().any(|s| s.active && s.voice_id == 21),
            "clearing the flag must let the current pass finish"
        );
    }

    /// Vanilla wire yaw/pitch must be negated into the engine's look
    /// convention at BOTH ingestion seams — without this every nonzero
    /// look angle mirrors left/right (and up/down) in the spatializer.
    #[test]
    fn listener_ingestion_negates_vanilla_angles() {
        let mut core = AudioMixCore::new(
            Box::new(NullSink::default()),
            &AudioMixThreadOptions::default(),
        );
        core.set_listener_pose([0.0, 64.0, 0.0], [0.0; 3], 37.0, -12.0, false);
        assert_eq!(core.listener.yaw_deg, -37.0, "vanilla yaw must negate");
        assert_eq!(core.listener.pitch_deg, 12.0, "vanilla pitch must negate");

        // The synchronous runtime path applies the same conversion.
        let mut rt = foley_runtime(1.0);
        rt.mixer = SoundMixer::new(MIX_SAMPLE_RATE, SpatialAudioPreset::Realistic);
        rt.update_listener([0.0, 64.0, 0.0], Some(90.0), Some(45.0));
        // Drive one subtitle/spatial evaluation through the mixer to prove
        // the stored pose reached the engine convention: a source dead
        // ahead of vanilla yaw 90 (facing -X) must cue Center, not Behind.
        rt.mixer.submit(PlaySoundEvent {
            label: "test.probe".to_string(),
            pcm: Arc::new(vec![0.1; 480]),
            stereo_pcm: None,
            is_placeholder: false,
            category: 3,
            position: Some([-5.0, 64.0, 0.0]),
            entity_id: None,
            volume: 1.0,
            pitch: 1.0,
            seed: 0,
            max_range_m: f32::INFINITY,
        });
        rt.pump_frames(64);
        let cues = rt.mixer.drain_spatial_subtitle_cues();
        assert!(
            !cues.is_empty(),
            "a positioned voice must emit a spatial subtitle cue"
        );
        assert!(
            cues.iter().all(|c| {
                matches!(
                    c.direction,
                    crate::spatial_audio::SubtitleDirection::Center
                        | crate::spatial_audio::SubtitleDirection::Right
                )
            }),
            "vanilla yaw 90 facing -X: source at -X is dead ahead — got {cues:?}"
        );
        rt.finish();
    }

    /// With the spatial preset disabled, a 3D voice must still get vanilla
    /// OpenAL behavior: linear `1 - dist/max_range` attenuation and stereo
    /// panning — and absolutely no reverb tail.
    #[test]
    fn vanilla_mode_applies_rolloff_pan_and_zero_reverb_tail() {
        let captured = Arc::new(Mutex::new(Vec::new()));
        let mut core = AudioMixCore::new(
            Box::new(CaptureSink {
                blocks: Arc::clone(&captured),
            }),
            &AudioMixThreadOptions {
                preset: SpatialAudioPreset::Off,
                ..AudioMixThreadOptions::default()
            },
        );
        let ring = AudioCmdRing::new(AUDIO_CMD_RING_CAPACITY);
        let telemetry = AudioMixTelemetry::default();
        // Vanilla yaw 0 faces +Z; the right ear is -X.
        assert!(ring.try_push(AudioCmd::UpdateListener {
            pos: [0.0, 64.0, 0.0],
            vel: [0.0; 3],
            yaw_deg: 0.0,
            pitch_deg: 0.0,
            submerged: false,
        }));
        // Short tone so the voice ends inside the capture window.
        let pcm = Arc::new(DecodedPcm::Mono(Arc::new(vec![0.5; 480])));
        // Right-side source at -X, 4 m out (well inside 16 m range).
        assert!(ring.try_push(play_cmd(1, &pcm, [-4.0, 64.0, 0.0], 3)));
        for _ in 0..12 {
            core.step_one_block(&ring, &telemetry);
        }
        let pcm_i16 = captured.lock().unwrap_or_else(|e| e.into_inner()).clone();
        assert!(pcm_i16.len() > 2048, "capture too short: {}", pcm_i16.len());
        let l = rms_channel(&pcm_i16, 0);
        let r = rms_channel(&pcm_i16, 1);
        assert!(
            r > l * 1.5,
            "vanilla mode must pan right-side source to R: L={l} R={r}"
        );
        // The voice (480 frames ≈ 10 ms) ended inside block 1 — every sample
        // after it must be digital silence: no reverb tail, no ringing.
        let tail_start = 8 * AUDIO_MIX_BLOCK_SAMPLES; // ~21 ms in
        let tail = &pcm_i16[tail_start..];
        assert!(
            tail.iter().all(|&s| s == 0),
            "vanilla mode emitted a tail: {} nonzero samples",
            tail.iter().filter(|&&s| s != 0).count()
        );
        assert!(
            core.reverb_bus_dormant(),
            "vanilla voices must never seed the reverb bus"
        );

        // Distance law: a second voice at 15.9 m (fade ≈ 0.006) is ~silent
        // while a 1 m voice is full level — measure via fresh captures.
        captured.lock().unwrap_or_else(|e| e.into_inner()).clear();
        assert!(ring.try_push(play_cmd(2, &mono_tone(4096), [0.0, 64.0, 15.9], 3)));
        for _ in 0..4 {
            core.step_one_block(&ring, &telemetry);
        }
        let far = rms_channel(&captured.lock().unwrap_or_else(|e| e.into_inner()), 0);
        captured.lock().unwrap_or_else(|e| e.into_inner()).clear();
        assert!(ring.try_push(play_cmd(3, &mono_tone(4096), [0.0, 64.0, 1.0], 3)));
        for _ in 0..4 {
            core.step_one_block(&ring, &telemetry);
        }
        let near = rms_channel(&captured.lock().unwrap_or_else(|e| e.into_inner()), 0);
        assert!(
            far < near * 0.2,
            "vanilla linear fade wrong: near={near} far={far}"
        );
    }

    /// Voice stealing must cut distant ambient spam before it can ever
    /// touch a protected voice (players category = hurt/footsteps).
    #[test]
    fn voice_steal_spares_protected_categories() {
        let mut core = AudioMixCore::new(
            Box::new(NullSink::default()),
            &AudioMixThreadOptions::default(),
        );
        let ring = AudioCmdRing::new(AUDIO_CMD_RING_CAPACITY);
        let telemetry = AudioMixTelemetry::default();
        assert!(ring.try_push(AudioCmd::UpdateListener {
            pos: [0.0, 64.0, 0.0],
            vel: [0.0; 3],
            yaw_deg: 0.0,
            pitch_deg: 0.0,
            submerged: false,
        }));
        // Fill every slot with distant ambient (weather category, ~140 m
        // out — far outside its 16 m range, i.e. perceived loudness 0).
        let tone = mono_tone(48_000);
        for id in 1..=AUDIO_MIX_VOICE_SLOTS as u64 {
            assert!(ring.try_push(play_cmd(id, &tone, [100.0, 64.0, 100.0], 3)));
        }
        // One protected voice: players category, 2 m away.
        assert!(ring.try_push(play_cmd(
            1000,
            &tone,
            [2.0, 64.0, 0.0],
            SOUND_CATEGORY_PLAYERS
        )));
        // Admission is metered at 16/block — 65 voices need 5 blocks.
        for _ in 0..8 {
            core.step_one_block(&ring, &telemetry);
        }
        assert_eq!(
            core.slots.iter().filter(|s| s.active).count(),
            AUDIO_MIX_VOICE_SLOTS,
            "all slots should be sounding after the steal"
        );
        assert!(
            core.slots.iter().any(|s| s.active && s.voice_id == 1000),
            "protected players-category voice must survive admission"
        );
        // Now flood with more ambient: the protected voice must STILL be
        // there — steals keep eating rank-0 slots.
        for id in 2000..2016u64 {
            assert!(ring.try_push(play_cmd(id, &tone, [100.0, 64.0, 100.0], 3)));
        }
        for _ in 0..4 {
            core.step_one_block(&ring, &telemetry);
        }
        assert!(
            core.slots.iter().any(|s| s.active && s.voice_id == 1000),
            "protected voice was stolen by ambient spam"
        );
        // And a 2D bypass voice (music/UI) is the last thing to go.
        assert!(ring.try_push(AudioCmd::PlayDecoded {
            voice_id: 3000,
            pcm: Arc::clone(&tone),
            pos: [0.0; 3],
            entity_id: None,
            volume: 1.0,
            pitch: 1.0,
            attenuation_distance: 0.0,
            is_2d: true,
            category: SOUND_CATEGORY_MUSIC,
            label: "music.test".to_string(),
        }));
        for _ in 0..4 {
            core.step_one_block(&ring, &telemetry);
        }
        assert!(
            core.slots.iter().any(|s| s.active && s.voice_id == 3000),
            "2D bypass voice must outrank every 3D voice in stealing"
        );
    }

    /// Next-gen acoustics reach the dedicated mix core: `SetEnvironment`
    /// retunes live engines, and a `volume > 1` voice is admitted with the
    /// generic `LongRange` attenuation class.
    #[test]
    fn next_gen_environment_and_long_range_class_reach_engines() {
        let env = AcousticEnvironment {
            humidity: 0.25,
            snow_acoustic_absorption: 0.1,
            terrain_probes: Vec::new(),
        };
        let mut core = AudioMixCore::new(
            Box::new(NullSink::default()),
            &AudioMixThreadOptions {
                preset: SpatialAudioPreset::Realistic,
                environment: env,
                ..AudioMixThreadOptions::default()
            },
        );
        let ring = AudioCmdRing::new(AUDIO_CMD_RING_CAPACITY);
        let telemetry = AudioMixTelemetry::default();
        assert!(ring.try_push(AudioCmd::UpdateListener {
            pos: [0.0, 64.0, 0.0],
            vel: [0.0; 3],
            yaw_deg: 0.0,
            pitch_deg: 0.0,
            submerged: false,
        }));
        let tone = mono_tone(4096);
        assert!(ring.try_push(play_cmd(7, &tone, [0.0, 64.0, 10.0], 3)));
        core.step_one_block(&ring, &telemetry);
        let slot = core
            .slots
            .iter()
            .find(|s| s.active && s.voice_id == 7)
            .expect("voice 7 admitted");
        let engine = slot.engine.as_ref().expect("3D voice has an engine");
        assert_eq!(engine.environment().humidity, 0.25);
        assert_eq!(engine.acoustic_class(), SoundAcousticClass::Standard);

        // Live environment retune reaches the already-sounding engine.
        assert!(ring.try_push(AudioCmd::SetEnvironment {
            environment: AcousticEnvironment {
                humidity: 0.9,
                snow_acoustic_absorption: 0.7,
                terrain_probes: vec![crate::spatial_audio::TerrainEchoProbe {
                    distance_blocks: 200.0,
                    azimuth_deg: 30.0,
                }],
            },
        }));
        core.step_one_block(&ring, &telemetry);
        let engine = core
            .slots
            .iter()
            .find(|s| s.active && s.voice_id == 7)
            .and_then(|s| s.engine.as_ref())
            .expect("voice 7 still sounding");
        assert_eq!(engine.environment().humidity, 0.9);
        assert_eq!(engine.environment().snow_acoustic_absorption, 0.7);
        assert_eq!(engine.environment().terrain_probes.len(), 1);

        // A high-energy (`volume > 1`) emitter is admitted LongRange.
        assert!(ring.try_push(AudioCmd::PlayDecoded {
            voice_id: 8,
            pcm: Arc::clone(&tone),
            pos: [0.0, 64.0, 10.0],
            entity_id: None,
            volume: 2.0,
            pitch: 1.0,
            attenuation_distance: 16.0,
            is_2d: false,
            category: 3,
            label: "test.thunder".to_string(),
        }));
        core.step_one_block(&ring, &telemetry);
        let engine = core
            .slots
            .iter()
            .find(|s| s.active && s.voice_id == 8)
            .and_then(|s| s.engine.as_ref())
            .expect("voice 8 admitted");
        assert!(
            matches!(
                engine.acoustic_class(),
                SoundAcousticClass::LongRange { .. }
            ),
            "volume > 1 must admit the long-range class: {:?}",
            engine.acoustic_class()
        );
    }

    // ------------------------------------------------------------------
    // Dedicated-mix-thread bridge (AUDIO-PIPELINE-GUARD)
    // ------------------------------------------------------------------

    /// `stop_sound` on the ring must apply the packet's flag semantics:
    /// `None` fields match everything, names normalize through
    /// `normalize_sound_name`, and only matching voices stop.
    #[test]
    fn ring_stop_sound_matches_name_and_category_filters() {
        let (mut core, _captured, ring, telemetry) = capturing_core();
        let tone = mono_tone(8192);
        assert!(ring.try_push(AudioCmd::UpdateListener {
            pos: [0.0, 64.0, 0.0],
            vel: [0.0; 3],
            yaw_deg: 0.0,
            pitch_deg: 0.0,
            submerged: false,
        }));
        assert!(ring.try_push(play_cmd(31, &tone, [0.0, 64.0, 8.0], 4)));
        // Same label as 31 but a different category — a name-only stop
        // must reach both; a category-scoped stop must reach only one.
        assert!(ring.try_push(AudioCmd::PlayDecoded {
            voice_id: 32,
            pcm: Arc::clone(&tone),
            pos: [0.0, 64.0, 8.0],
            entity_id: None,
            volume: 1.0,
            pitch: 1.0,
            attenuation_distance: 16.0,
            is_2d: false,
            category: 9,
            label: "test.tone".to_string(),
        }));
        assert!(ring.try_push(AudioCmd::PlayDecoded {
            voice_id: 33,
            pcm: Arc::clone(&tone),
            pos: [0.0, 64.0, 8.0],
            entity_id: None,
            volume: 1.0,
            pitch: 1.0,
            attenuation_distance: 16.0,
            is_2d: false,
            category: 4,
            label: "other.boom".to_string(),
        }));
        core.step_one_block(&ring, &telemetry);
        assert_eq!(telemetry.voices_started.load(Ordering::Relaxed), 3);

        // Name filter with a `minecraft:`-namespaced wire name: the
        // packet's identifier form must still match the bare label.
        assert!(ring.try_push(AudioCmd::StopSound {
            category: None,
            name: Some("minecraft:test.tone".to_string()),
        }));
        core.step_one_block(&ring, &telemetry);
        assert_eq!(telemetry.voices_stopped.load(Ordering::Relaxed), 2);
        assert!(
            core.slots.iter().any(|s| s.active && s.voice_id == 33),
            "the non-matching label must keep sounding"
        );

        // Category-only filter stops the survivor.
        assert!(ring.try_push(AudioCmd::StopSound {
            category: Some(4),
            name: None,
        }));
        core.step_one_block(&ring, &telemetry);
        assert_eq!(telemetry.voices_stopped.load(Ordering::Relaxed), 3);
    }

    /// An entity-bound `PlayDecoded` must voice at the tracked entity pose
    /// — not the caller's placeholder position — and follow
    /// `UpdateEntityPos` while it sounds.
    #[test]
    fn entity_bound_voice_admits_at_tracked_pose_and_follows_updates() {
        let (mut core, _captured, ring, telemetry) = capturing_core();
        assert!(ring.try_push(AudioCmd::SetPreset {
            preset: SpatialAudioPreset::Realistic,
        }));
        assert!(ring.try_push(AudioCmd::UpdateListener {
            pos: [0.0, 64.0, 0.0],
            vel: [0.0; 3],
            yaw_deg: 0.0,
            pitch_deg: 0.0,
            submerged: false,
        }));
        assert!(ring.try_push(AudioCmd::UpdateEntityPos {
            entity_id: 7,
            pos: [3.0, 64.0, 3.0],
            vel: [0.0; 3],
        }));
        core.step_one_block(&ring, &telemetry);

        // `pos` is the caller's best guess (the listener) — admission must
        // prefer the tracked entity pose, like `SoundMixer::admit`.
        assert!(ring.try_push(AudioCmd::PlayDecoded {
            voice_id: 41,
            pcm: mono_tone(8192),
            pos: [0.0, 64.0, 0.0],
            entity_id: Some(7),
            volume: 1.0,
            pitch: 1.0,
            attenuation_distance: 16.0,
            is_2d: false,
            category: 4,
            label: "entity.test.mob".to_string(),
        }));
        core.step_one_block(&ring, &telemetry);
        let slot = core
            .slots
            .iter()
            .find(|s| s.active && s.voice_id == 41)
            .expect("entity voice admitted");
        assert_eq!(slot.position, [3.0, 64.0, 3.0]);
        assert!(slot.engine.is_some(), "entity sound must spatialize");

        assert!(ring.try_push(AudioCmd::UpdateEntityPos {
            entity_id: 7,
            pos: [5.0, 64.0, 3.0],
            vel: [2.0, 0.0, 0.0],
        }));
        core.step_one_block(&ring, &telemetry);
        let slot = core
            .slots
            .iter()
            .find(|s| s.active && s.voice_id == 41)
            .expect("entity voice still sounding");
        assert_eq!(slot.position, [5.0, 64.0, 3.0]);
        assert_eq!(slot.velocity, [2.0, 0.0, 0.0]);
    }

    /// Admission must stage the subtitle cue on the mix telemetry with the
    /// event label and the block-rendered sample stamp, and retire a
    /// finished voice through `voices_finished`.
    #[test]
    fn admission_stages_subtitle_cue_and_counts_voice_lifecycle() {
        let (mut core, _captured, ring, telemetry) = capturing_core();
        assert!(ring.try_push(AudioCmd::UpdateListener {
            pos: [0.0, 64.0, 0.0],
            vel: [0.0; 3],
            yaw_deg: 0.0,
            pitch_deg: 0.0,
            submerged: false,
        }));
        let tone = mono_tone(4096);
        assert!(ring.try_push(play_cmd(51, &tone, [0.0, 64.0, 6.0], 4)));
        core.step_one_block(&ring, &telemetry);
        assert_eq!(telemetry.events_submitted.load(Ordering::Relaxed), 1);
        assert_eq!(telemetry.voices_started.load(Ordering::Relaxed), 1);
        assert_eq!(telemetry.subtitle_cues.load(Ordering::Relaxed), 1);
        {
            let subs = telemetry
                .subtitles
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            assert_eq!(subs.len(), 1);
            let rec = subs.front().expect("one staged cue");
            assert_eq!(rec.name, "test.tone");
            assert_eq!(rec.at_sample, 0, "first block stamps sample 0");
        }

        // 4096 frames at 128/block retires after 32 blocks.
        for _ in 0..40 {
            core.step_one_block(&ring, &telemetry);
        }
        assert_eq!(telemetry.voices_finished.load(Ordering::Relaxed), 1);
        assert_eq!(telemetry.active_voices.load(Ordering::Relaxed), 0);
    }

    /// End-to-end on the production seam: `AudioRuntime` with a null sink
    /// and the dedicated mix thread must voice ingested wire sounds
    /// (placeholder path — no asset library), follow entity poses fed via
    /// `update_entity_position`, honor `stop_sound`, and fold subtitle
    /// cues + counters back for `report_line`.
    #[test]
    fn dedicated_mix_thread_voices_wire_events_stops_and_subtitles() {
        let mut rt = foley_runtime(1.0);
        rt.enable_dedicated_mix_thread();

        fn counts(rt: &AudioRuntime) -> (u64, u64, u64) {
            rt.mix_thread()
                .map(AudioMixThread::telemetry)
                .map(|t| {
                    (
                        t.voices_started.load(Ordering::Relaxed),
                        t.voices_stopped.load(Ordering::Relaxed),
                        t.events_submitted.load(Ordering::Relaxed),
                    )
                })
                .unwrap_or_default()
        }
        let wait_for = |f: &dyn Fn(&AudioRuntime) -> bool, rt: &AudioRuntime| -> bool {
            let deadline = Instant::now() + Duration::from_secs(3);
            while Instant::now() < deadline {
                if f(rt) {
                    return true;
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            f(rt)
        };

        // Positional `sound_effect`-shaped event → placeholder tone on the ring.
        rt.ingest(&WireSoundEvent {
            name: Some("test.ping".to_string()),
            registry_id: None,
            category: 4,
            position: Some([1.0, 64.0, 1.0]),
            entity_id: None,
            volume: 1.0,
            pitch: 1.0,
            seed: 0,
            fixed_range: None,
        });
        // Entity-bound event for an untracked entity → unresolved counter,
        // then the pose feed must reach the mix thread's entity map.
        rt.ingest(&WireSoundEvent {
            name: Some("test.boop".to_string()),
            registry_id: None,
            category: 4,
            position: None,
            entity_id: Some(42),
            volume: 1.0,
            pitch: 1.0,
            seed: 0,
            fixed_range: None,
        });
        assert_eq!(rt.stats().entity_pos_unresolved, 1);
        rt.update_entity_position(42, [5.0, 64.0, 5.0]);

        assert!(
            wait_for(&|rt| counts(rt).0 >= 2, &rt),
            "both wire events must voice on the dedicated mix thread"
        );
        assert_eq!(
            counts(&rt).2,
            2,
            "two PlayDecoded commands crossed the ring"
        );

        // stop_sound by name kills only the matching label.
        rt.ingest_stop(&WireStopSound {
            category: None,
            name: Some("minecraft:test.ping".to_string()),
        });
        assert!(
            wait_for(&|rt| counts(rt).1 >= 1, &rt),
            "stop_sound must reach the mix thread"
        );

        // Subtitle cues staged at admission fold back into the sync mixer's
        // feeds — the same queues the sidecar/stderr/UI path drains.
        rt.service_mix_subtitles();
        let cues = rt.mixer.drain_spatial_subtitle_cues();
        let names: Vec<&str> = cues.iter().map(|c| c.label.as_str()).collect();
        assert!(names.contains(&"test.ping"), "cues: {names:?}");
        assert!(names.contains(&"test.boop"), "cues: {names:?}");

        let line = rt.report_line();
        assert!(line.contains("events=2"), "{line}");
        assert!(line.contains("voices=2"), "{line}");
        assert!(line.contains("placeholder=2"), "{line}");
        assert!(line.contains("subtitles=2"), "{line}");
        rt.finish();
    }

    // ------------------------------------------------------------------
    // Retroactive 10-bus volume, music liveness, bus stops (Audit G3 P2)
    // ------------------------------------------------------------------

    /// Looping 2D music/records voice — the BGM and jukebox shape: stereo
    /// bypass, no position, `music`/`record` category.
    fn music_cmd(voice_id: u64, pcm: &Arc<DecodedPcm>, category: i32, label: &str) -> AudioCmd {
        AudioCmd::PlayDecodedLooping {
            voice_id,
            pcm: Arc::clone(pcm),
            pos: [0.0; 3],
            entity_id: None,
            volume: 1.0,
            pitch: 1.0,
            attenuation_distance: 0.0,
            is_2d: true,
            category,
            label: label.to_string(),
        }
    }

    /// Left-channel RMS of the next `blocks` blocks, with the capture cleared
    /// first so each call measures one steady-state window.
    fn window_rms(
        core: &mut AudioMixCore,
        ring: &AudioCmdRing,
        telemetry: &AudioMixTelemetry,
        captured: &Arc<Mutex<Vec<i16>>>,
        blocks: usize,
    ) -> f64 {
        captured.lock().unwrap_or_else(|e| e.into_inner()).clear();
        for _ in 0..blocks {
            core.step_one_block(ring, telemetry);
        }
        rms_channel(&captured_pcm(captured), 0)
    }

    /// The ten sliders must be retroactive. The voice gain used to be baked at
    /// admission, so dragging Master or Music had no effect on BGM or a jukebox
    /// record until the sound restarted — the very defect class the vanilla
    /// sound options screen exposes (an OpenAL source's gain follows the
    /// category volume live).
    #[test]
    fn volume_slider_change_updates_already_playing_music_immediately() {
        let (mut core, captured, ring, telemetry) = capturing_core();
        let tone = mono_tone(4800);
        assert!(ring.try_push(music_cmd(61, &tone, SOUND_CATEGORY_MUSIC, "music.game")));
        for _ in 0..2 {
            core.step_one_block(&ring, &telemetry);
        }
        let full = window_rms(&mut core, &ring, &telemetry, &captured, 16);
        assert!(full > 1000.0, "the track must be audible to measure: {full}");

        // Master to 50 % while the track keeps playing.
        let mut categories = [1.0f32; 10];
        assert!(ring.try_push(AudioCmd::SetVolumes {
            master: 0.5,
            categories,
            max_volume_cap: 1.0,
        }));
        let half = window_rms(&mut core, &ring, &telemetry, &captured, 16);
        assert!(
            (half / full - 0.5).abs() < 0.03,
            "master must scale already-playing music: full={full} half={half}"
        );

        // Music bus to 25 % (master back to unity) — same voice, one block on.
        categories[SOUND_CATEGORY_MUSIC as usize] = 0.25;
        assert!(ring.try_push(AudioCmd::SetVolumes {
            master: 1.0,
            categories,
            max_volume_cap: 1.0,
        }));
        let quarter = window_rms(&mut core, &ring, &telemetry, &captured, 16);
        assert!(
            (quarter / full - 0.25).abs() < 0.03,
            "the music bus must scale already-playing music: full={full} quarter={quarter}"
        );

        // Zero silences the bus outright instead of leaving a floor.
        categories[SOUND_CATEGORY_MUSIC as usize] = 0.0;
        assert!(ring.try_push(AudioCmd::SetVolumes {
            master: 1.0,
            categories,
            max_volume_cap: 1.0,
        }));
        let muted = window_rms(&mut core, &ring, &telemetry, &captured, 16);
        assert_eq!(muted, 0.0, "a zeroed slider must mute the bus");

        // And back up: the voice never stopped, so the audio returns.
        categories[SOUND_CATEGORY_MUSIC as usize] = 1.0;
        assert!(ring.try_push(AudioCmd::SetVolumes {
            master: 1.0,
            categories,
            max_volume_cap: 1.0,
        }));
        let restored = window_rms(&mut core, &ring, &telemetry, &captured, 16);
        assert!(
            (restored / full - 1.0).abs() < 0.03,
            "restoring the slider must restore the level: full={full} restored={restored}"
        );
    }

    /// Music-channel liveness has to cross the mix-thread boundary. Probing the
    /// parked synchronous `SoundMixer` returned no labels at all once the sink
    /// moved to the real-time thread, so a `MusicManager` saw every track end on
    /// its first tick and cut the music off.
    #[test]
    fn music_liveness_tracks_active_music_voices_across_mix_thread_boundary() {
        let mut rt = foley_runtime(1.0);
        let music_voices = Arc::clone(&rt.active_music_voices);
        rt.mix_thread = Some(AudioMixThread::manual(
            Box::new(NullSink::default()),
            &AudioMixThreadOptions {
                active_music_voices: Arc::clone(&music_voices),
                ..AudioMixThreadOptions::default()
            },
        ));
        let step = |rt: &mut AudioRuntime, blocks: usize| {
            let thread = rt.mix_thread.as_mut().expect("manual mix thread");
            for _ in 0..blocks {
                thread.step_one_block();
            }
        };

        assert!(!rt.is_music_active(), "no music yet");
        rt.ingest(&WireSoundEvent {
            name: Some("music.game".to_string()),
            registry_id: None,
            category: SOUND_CATEGORY_MUSIC,
            position: None,
            entity_id: None,
            volume: 1.0,
            pitch: 1.0,
            seed: 0,
            fixed_range: None,
        });
        // The defect surface: the synchronous mixer owns no voices on this
        // path, so label probing can never answer the question.
        assert!(
            rt.mixer.voice_labels().is_empty(),
            "the parked mixer must hold no voices on the dedicated path"
        );
        assert!(!rt.is_music_active(), "not admitted yet");

        step(&mut rt, 1);
        assert_eq!(music_voices.load(Ordering::Relaxed), 1);
        assert!(rt.is_music_active(), "a playing track is live");
        step(&mut rt, 6);
        assert!(
            rt.is_music_active(),
            "a track that is still sounding must never read as finished"
        );
        assert!(rt.mixer.voice_labels().is_empty());

        // A non-music voice must not report music liveness.
        rt.ingest(&WireSoundEvent {
            name: Some("block.stone.break".to_string()),
            registry_id: None,
            category: SOUND_CATEGORY_BLOCK,
            position: Some([0.0, 64.0, 3.0]),
            entity_id: None,
            volume: 1.0,
            pitch: 1.0,
            seed: 0,
            fixed_range: None,
        });
        step(&mut rt, 1);
        assert_eq!(music_voices.load(Ordering::Relaxed), 1);
        assert!(rt.is_music_active());

        // Replacing the track stops the music bus first.
        rt.stop_category(SOUND_CATEGORY_MUSIC as u8);
        step(&mut rt, 6);
        assert_eq!(
            music_voices.load(Ordering::Relaxed),
            0,
            "stopping the music bus must zero the liveness count"
        );
        assert!(!rt.is_music_active(), "stopped music reads inactive");
        rt.finish();
    }

    /// `stop_category` must silence one bus only: stopping the jukebox
    /// (records) leaves block sounds (and their 3D voices) untouched, and the
    /// runtime-level entry point reaches both the ring and the synchronous
    /// mixer.
    #[test]
    fn stop_category_silences_records_bus_without_touching_blocks() {
        let (mut core, _captured, ring, telemetry) = capturing_core();
        let tone = mono_tone(4800);
        assert!(ring.try_push(music_cmd(
            71,
            &tone,
            SOUND_CATEGORY_RECORD,
            "records.cat",
        )));
        assert!(ring.try_push(play_cmd(
            72,
            &tone,
            [0.0, 64.0, 2.0],
            SOUND_CATEGORY_BLOCK
        )));
        core.step_one_block(&ring, &telemetry);
        assert!(core.slots.iter().any(|s| s.active && s.voice_id == 71));
        assert!(core.slots.iter().any(|s| s.active && s.voice_id == 72));

        assert!(ring.try_push(AudioCmd::StopCategory {
            category: SOUND_CATEGORY_RECORD,
        }));
        for _ in 0..8 {
            core.step_one_block(&ring, &telemetry);
        }
        assert!(
            !core.slots.iter().any(|s| s.active && s.voice_id == 71),
            "the records bus must stop"
        );
        assert!(
            core.slots.iter().any(|s| s.active && s.voice_id == 72),
            "the blocks bus must keep sounding"
        );
        assert_eq!(telemetry.voices_stopped.load(Ordering::Relaxed), 1);

        // Runtime entry point, synchronous mixer surface.
        let mut rt = foley_runtime(1.0);
        let ev = |label: &str, category: i32, position: Option<[f32; 3]>| PlaySoundEvent {
            label: label.to_string(),
            pcm: Arc::new(vec![0.4; 4800]),
            stereo_pcm: None,
            is_placeholder: false,
            category,
            position,
            entity_id: None,
            volume: 1.0,
            pitch: 1.0,
            seed: 0,
            max_range_m: 16.0,
        };
        rt.mixer
            .submit(ev("records.cat", SOUND_CATEGORY_RECORD, None));
        rt.mixer.submit(ev(
            "block.stone.break",
            SOUND_CATEGORY_BLOCK,
            Some([0.0, 64.0, 2.0]),
        ));
        rt.pump_frames(64);
        assert_eq!(rt.mixer.voice_count(), 2);
        rt.stop_category(SOUND_CATEGORY_RECORD as u8);
        rt.pump_frames(64);
        assert_eq!(
            rt.mixer.voice_labels(),
            ["block.stone.break".to_string()],
            "only the records bus may stop"
        );
        rt.finish();
    }

    /// Under the vanilla default (`SpatialAudioPreset::Off`) a positional sound
    /// must still report a listener-relative `<` / `>` direction. Vanilla-mode
    /// voices own no `SpatialAudioEngine`, so the cue has to come from the same
    /// (listener, source) pair the pan uses — otherwise every subtitle read
    /// `Center` and the arrows never appeared.
    #[test]
    fn subtitle_direction_computes_left_and_right_even_under_vanilla_off_preset() {
        let (mut core, _captured, ring, telemetry) = capturing_core();
        assert_eq!(core.preset, SpatialAudioPreset::Off);
        assert!(ring.try_push(AudioCmd::UpdateListener {
            pos: [0.0, 64.0, 0.0],
            vel: [0.0; 3],
            yaw_deg: 0.0,
            pitch_deg: 0.0,
            submerged: false,
        }));
        let tone = mono_tone(4800);
        // Vanilla yaw 0 faces +Z, so the listener's right ear is -X.
        assert!(ring.try_push(play_cmd(
            81,
            &tone,
            [-4.0, 64.0, 0.0],
            SOUND_CATEGORY_BLOCK
        )));
        assert!(ring.try_push(play_cmd(
            82,
            &tone,
            [4.0, 64.0, 0.0],
            SOUND_CATEGORY_BLOCK
        )));
        assert!(ring.try_push(play_cmd(
            83,
            &tone,
            [0.0, 64.0, 4.0],
            SOUND_CATEGORY_BLOCK
        )));
        core.step_one_block(&ring, &telemetry);
        let cues = {
            let subs = telemetry
                .subtitles
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            subs.iter().cloned().collect::<Vec<_>>()
        };
        assert_eq!(cues.len(), 3, "every positional sound cues once");
        let dirs: Vec<crate::spatial_audio::SubtitleDirection> =
            cues.iter().map(|c| c.cue.direction).collect();
        assert_eq!(
            dirs,
            [
                crate::spatial_audio::SubtitleDirection::Right,
                crate::spatial_audio::SubtitleDirection::Left,
                crate::spatial_audio::SubtitleDirection::Center,
            ],
            "vanilla-mode cues must carry the real side: {cues:?}"
        );
        // The cue also carries the vanilla linear-range loudness: 4 m inside a
        // 16 m range is 75 % of the voice's own level.
        for cue in &cues {
            assert!(
                (cue.cue.loudness - 0.75).abs() < 0.02,
                "vanilla-mode cue loudness must follow the linear range law: {:?}",
                cue.cue
            );
            assert!((cue.cue.distance_m - 4.0).abs() < 0.01);
        }
    }

    /// One decoded proximity-voice frame for `sender_hash`.
    fn voice_pcm_cmd(
        sender_hash: u64,
        amplitude: f32,
        pos: Option<[f32; 3]>,
        distance_sq: f32,
        max_distance: f32,
        whispering: bool,
        gain: f32,
    ) -> AudioCmd {
        AudioCmd::PushVoicePcm {
            sender_hash,
            samples: Arc::from(vec![amplitude; crate::voice_client::VOICE_FRAME_SAMPLES]),
            pos,
            distance_sq,
            max_distance,
            whispering,
            gain,
        }
    }

    /// Render exactly one block of `cmd` on a fresh mix core and return the
    /// per-ear RMS of the captured stereo block — one independent measurement per
    /// voice scenario, with no leftover buffered samples from the previous one.
    fn voice_block_rms(cmd: AudioCmd) -> (f64, f64) {
        let (mut core, captured, ring, telemetry) = capturing_core();
        core.set_listener_pose([0.0, 64.0, 0.0], [0.0; 3], 0.0, 0.0, false);
        assert!(ring.try_push(cmd));
        core.step_one_block(&ring, &telemetry);
        let pcm = captured_pcm(&captured);
        assert_eq!(pcm.len(), AUDIO_MIX_BLOCK_SAMPLES, "one block rendered");
        (rms_channel(&pcm, 0), rms_channel(&pcm, 1))
    }

    /// Voice frames land on the `Voice` bus (9) and follow the live sliders, so
    /// dragging Voice to zero silences a speaker mid-sentence and dragging it back
    /// restores the stream that is still arriving — the whole point of mixing
    /// voice through the real-time bus instead of an admission gain.
    #[test]
    fn voice_pcm_renders_through_the_live_voice_bus() {
        let (mut core, captured, ring, telemetry) = capturing_core();
        core.set_listener_pose([0.0, 64.0, 0.0], [0.0; 3], 0.0, 0.0, false);

        // Centered speaker (no position): the same level in both ears.
        assert!(ring.try_push(voice_pcm_cmd(0x5EED, 0.25, None, 0.0, 48.0, false, 1.0)));
        core.step_one_block(&ring, &telemetry);
        let pcm = captured_pcm(&captured);
        let left = rms_channel(&pcm, 0);
        let right = rms_channel(&pcm, 1);
        assert!(left > 6_000.0, "voice must reach the sink, RMS {left}");
        assert!((left - right).abs() < 1.0, "a centered voice is symmetric");

        // Voice slider to zero: the same stream is silent on the next block.
        let mut categories = [1.0f32; 10];
        categories[SOUND_CATEGORY_VOICE as usize] = 0.0;
        assert!(ring.try_push(AudioCmd::SetVolumes {
            master: 1.0,
            categories,
            max_volume_cap: 1.0,
        }));
        core.step_one_block(&ring, &telemetry);
        let pcm = captured_pcm(&captured);
        let muted = &pcm[pcm.len() - AUDIO_MIX_BLOCK_SAMPLES..];
        assert!(
            muted.iter().all(|s| *s == 0),
            "Voice 0 must silence a live voice stream"
        );

        // Master to zero silences it too.
        assert!(ring.try_push(AudioCmd::SetVolumes {
            master: 0.0,
            categories: [1.0; 10],
            max_volume_cap: 1.0,
        }));
        core.step_one_block(&ring, &telemetry);
        let pcm = captured_pcm(&captured);
        let muted = &pcm[pcm.len() - AUDIO_MIX_BLOCK_SAMPLES..];
        assert!(muted.iter().all(|s| *s == 0), "Master 0 silences voice");

        // Back to unity: the still-buffered stream resumes without a re-send.
        assert!(ring.try_push(AudioCmd::SetVolumes {
            master: 1.0,
            categories: [1.0; 10],
            max_volume_cap: 1.0,
        }));
        core.step_one_block(&ring, &telemetry);
        let pcm = captured_pcm(&captured);
        let resumed = &pcm[pcm.len() - AUDIO_MIX_BLOCK_SAMPLES..];
        assert!(
            rms_channel(resumed, 0) > 6_000.0,
            "voice resumes when the slider returns, RMS {}",
            rms_channel(resumed, 0)
        );
    }

    /// The vanilla positional law applies to voice: `1 - dist / max` on the
    /// relay's exact squared distance, an equal-power pan when the speaker has a
    /// position, and the whisper drop on top.
    #[test]
    fn voice_pcm_pans_by_position_and_fades_with_distance() {
        // Four blocks to +X: `listener_basis` at yaw 0 puts that in the left ear,
        // and its mirror in the right.
        let (left, right) = voice_block_rms(voice_pcm_cmd(
            7,
            0.25,
            Some([4.0, 64.0, 0.0]),
            16.0,
            48.0,
            false,
            1.0,
        ));
        assert!(left > 6_000.0, "the near speaker is audible, RMS {left}");
        assert!(
            right < left * 0.05,
            "pan must place the speaker in one ear: L {left} R {right}"
        );
        let (mirror_left, mirror_right) = voice_block_rms(voice_pcm_cmd(
            7,
            0.25,
            Some([-4.0, 64.0, 0.0]),
            16.0,
            48.0,
            false,
            1.0,
        ));
        assert!(mirror_right > 6_000.0);
        assert!(
            mirror_left < mirror_right * 0.05,
            "mirror pan swaps the ears: L {mirror_left} R {mirror_right}"
        );

        // Half the earshot is half the level, the edge is silence.
        let (center, _) = voice_block_rms(voice_pcm_cmd(8, 0.5, None, 0.0, 48.0, false, 1.0));
        let (half, _) = voice_block_rms(voice_pcm_cmd(
            8,
            0.5,
            None,
            24.0 * 24.0,
            48.0,
            false,
            1.0,
        ));
        assert!(
            (half / center - 0.5).abs() < 0.02,
            "half earshot must halve the level: {half} vs {center}"
        );
        let (edge, _) = voice_block_rms(voice_pcm_cmd(
            8,
            0.5,
            None,
            48.0 * 48.0,
            48.0,
            false,
            1.0,
        ));
        assert_eq!(edge, 0.0, "the earshot edge is silence");

        // Whisper drops the level on top of the relay's smaller radius; a caller
        // mute (gain 0) is silence even at zero distance.
        let (whisper, _) = voice_block_rms(voice_pcm_cmd(9, 0.5, None, 0.0, 48.0, true, 1.0));
        assert!(
            (whisper / center - f64::from(VOICE_WHISPER_GAIN)).abs() < 0.02,
            "whisper gain applies: {whisper} vs {center}"
        );
        let (muted, _) = voice_block_rms(voice_pcm_cmd(9, 0.5, None, 0.0, 48.0, false, 0.0));
        assert_eq!(muted, 0.0, "a muted speaker is silent");
    }

    /// A speaking player emits 50 frames a second: the stream must stay audible
    /// frame after frame (the default same-sound budget is 2, so anything routed
    /// through the limiter would go silent on frame 3) and mix state must stay
    /// bounded per speaker.
    #[test]
    fn voice_streams_bound_per_speaker_and_skip_same_sound_throttling() {
        let (mut core, captured, ring, telemetry) = capturing_core();
        core.set_listener_pose([0.0, 64.0, 0.0], [0.0; 3], 0.0, 0.0, false);

        for frame in 0..10 {
            assert!(ring.try_push(voice_pcm_cmd(
                0xA11CE, 0.2, None, 0.0, 48.0, false, 1.0
            )));
            core.step_one_block(&ring, &telemetry);
            let pcm = captured_pcm(&captured);
            let tail = &pcm[pcm.len() - AUDIO_MIX_BLOCK_SAMPLES..];
            assert!(
                rms_channel(tail, 0) > 1_000.0,
                "voice frame {frame} must sound, RMS {}",
                rms_channel(tail, 0)
            );
        }
        assert_eq!(
            telemetry.events_suppressed.load(Ordering::Relaxed),
            0,
            "voice must never be suppressed by same-sound coalescing"
        );
        assert_eq!(core.voice_streams.iter().filter(|s| s.active).count(), 1);
        assert!(
            core.voice_streams
                .iter()
                .all(|s| s.len <= VOICE_STREAM_SAMPLES),
            "a stream never buffers more than two 20 ms frames"
        );

        // More distinct speakers than streams: the least recently fed stream is
        // evicted, so forged sender keys cannot grow mix state.
        for speaker in 1..=AUDIO_MIX_VOICE_STREAMS as u64 + 4 {
            assert!(ring.try_push(voice_pcm_cmd(
                speaker, 0.05, None, 0.0, 48.0, false, 1.0
            )));
        }
        core.step_one_block(&ring, &telemetry);
        assert_eq!(
            core.voice_streams.iter().filter(|s| s.active).count(),
            AUDIO_MIX_VOICE_STREAMS
        );
        assert!(core
            .voice_streams
            .iter()
            .all(|s| s.samples.len() == VOICE_STREAM_SAMPLES));
    }
