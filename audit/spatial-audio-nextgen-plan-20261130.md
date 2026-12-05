# Spatial Audio Next-Gen — Beyond Sound Physics Remastered & Long-Range Natural Acoustics

Date: 2026-11-30
Status: Design plan (strictly opt-in under Spatial Audio presets; `SpatialAudioPreset::Off` stays 100% vanilla OpenAL linear rolloff).

## 1. Universal Physical Laws (Zero Per-Sound Hardcoding)

Applies uniformly to vanilla thunder, explosions, bells, fireworks, Create train whistles/steam engines, Ice & Fire dragon roars, distant waterfalls, and friend voice chat:

1. **Speed-of-Sound Propagation Delay (`delay_s = distance / 343.0`)**:
   - Sounds beyond near-field (> 24 blocks, configurable) queue with physically accurate arrival delay (capped e.g. 2.5s so extreme coordinates never stall voice slots). Lightning flashes visibly first, then thunder rolls in naturally; distant Create train whistles trail slightly behind visible steam plumes.
2. **ISO 9613-1 Distance Air Absorption (Humidity/Weather-Coupled LPF)**:
   - Continuous frequency-dependent attenuation over distance: crisp highs fade progressively with distance while warm lows/lower-mids carry across valleys (`fc(d)` smoothly drops from ~18 kHz near-field to ~2.5 kHz at 100m and ~700 Hz at 300m, modulated by rain/humidity & `SeasonSignal::snow_acoustic_absorption`).
3. **Long-Range Terrain / Valley Echo (LOD Heightmap Slapback)**:
   - Lightweight long-range ray probes against loaded chunk/LOD heightmaps detect cliff faces / mountain walls 60–350 blocks away and inject 1–2 low-passed 200ms–1.2s slapback echo taps so thunder, explosions, and Create train whistles naturally echo across valleys.
4. **Generic Long-Range Attenuation Class (`SoundAcousticClass::LongRange { max_range }`)**:
   - Smooth inverse-distance rolloff (`1 / (1 + d / ref_dist)`) for high-energy events (vanilla `volume > 1.0` sounds like thunder/bell/explosion/firework + mod sounds declaring `LongRange` via `megu-mod-api`) while normal footsteps/blocks stay bounded to vanilla range.

## 2. Near-Field Spatial Upgrades (Completing 3D Localization)

1. **Directional Acoustic Portals / Diffraction Re-Projection**: Shift perceived arrival azimuth smoothly toward the open doorway / cave mouth / Seamless Portal aperture when the direct line is occluded.
2. **Lightweight Elevation Pinna HRTF**: 2–3 band elevation notch/shelf filter so overhead cave spiders and below-floor caverns are immediately distinguishable on headphones.
3. **Data-Driven Tag & Season Acoustics**: Derive `AcousticMaterialLut` from block tags (`#wool`, `#leaves`, `#ice`, `#logs`), mod `SoundType`, and `SeasonSignal::snow_acoustic_absorption` (real winter snow acoustic damping).
4. **Unified Routing for Voice Chat (`voice_relay.rs`), In-World Screens, & Seamless Portals**: Route friend voice & portal-aperture sounds through the exact same `SpatialAudioEngine`.
