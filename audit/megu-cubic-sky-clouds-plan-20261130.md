# Megu Cubic-3D & Hybrid Cubic-Realistic Sky/Clouds Design (Coexists with MeguNatural)

Date: 2026-11-30
Status: Clean-room architectural design (strictly opt-in independent toggles inside Megu Settings — NOT a mutually exclusive preset; coexists cleanly with `MeguNatural` and defers automatically whenever a user equips a custom 3D resource pack).

## 1. Key Principle: Independent Coexisting Toggles + Resource-Pack First

- **Independent from `VisualStylePreset`**:
  - `Vanilla` default: ALL off (100% vanilla 1.21.1).
  - Inside **Megu Settings**, users can toggle independently and combine freely with `MeguNatural`:
    - `3D Voxel Flora & Crops` (smart botanical extrusion, distance LOD 24m)
    - `3D Voxel Blocks & Relief` (rails, ladders, torches, lanterns, chains, subtle bookshelf/ore relief)
    - `Hybrid Cubic Clouds` (Minecraft cubic voxel geometry + physical scattering/silver-lining/cloud shadows)
    - `3D Cubic Sky & Celestials` (3D cubic sun with HDR corona, 8-phase 3D cubic moon with earthshine, stars/Milky Way band, cold-biome aurora)
- **Zero conflict with custom 3D packs**: Any resource pack (e.g. `3D Default`, `Crops-3D`, `Farmer's Delight Crops 3D`, `Nautilus3D`, `cubic-sun-moon`) providing authored `models/block/*.json` or `environment/*.png` automatically takes precedence (`MeshUpgradeDecision::DeferToResourcePack`).

## 2. Solving "Unnatural Procedural 3D Flowers & Crops" (Generic, Works on Vanilla + Modded Plants!)

Why naive 1-texel cross-plane extrusion looks blocky/unnatural:
- Thickening a flat cross sprite uniformly turns thin stems into thick vertical walls and leaves an obvious `+` slit when viewed from above.

Clean-room generic solution (`SmartBotanicalExtrude` over the resolved 16×16 atlas tile — ZERO per-mod hardcoded tables, works on vanilla + Quark + Farmer's Delight + BoP!):
1. **Alpha Silhouette Segmentation**: Inspect the resolved 16×16 sprite alpha/color:
   - Lower stem zone -> slender 1.0–1.5 texel centered stalk (not a wide wall).
   - Mid foliage blades -> angled thin leaf cards (`±25°`) with upward-biased normals.
   - Upper blossom/fruit cluster -> cupped 3D rosette / tilted petals + top-facing sampled cap so top-down views look like a real voxel flower instead of an `X` slit.
2. **Crop Archetype Inference (from model template + `age` state)**:
   - Root crops -> grounded 3D bulb peeking out of soil + radiating leaf blades.
   - Grain/tall crops -> multi-stalk thin bundle with top-heavy bent grain heads (works on vanilla wheat AND Farmer's Delight rice/tomatoes/onions automatically!).
   - Berry/bush/flower pots -> 3D foliage cluster + protruding pixel-sized fruit cubes.
3. **Lighting & Sound Coupling**:
   - Upward-blended foliage normals + `MAT_FLAG_FOLIAGE_BIT` -> pairs seamlessly with `MeguNatural` CSM shadows, Backlit Foliage SSS (sunlit translucent petals & leaves!), and vertex-anchored wind sway.
   - Subtle leaf-rustle / crop-brush audio cues tie directly to the same foliage tags.

## 3. Hybrid Cubic × Realistic Clouds & Sky (Beyond Better Clouds + Better Skies + cubic-sun-moon)

1. **Hybrid Cubic Clouds**:
   - Pure Minecraft 3D cubic/voxel silhouettes (multi-layer cumulus + high thin cirrus) — NEVER blurry noisy spheres that clash with blocks.
   - Physically motivated shading on the cubic faces:
     - Henyey-Greenstein forward-scattering **silver lining** on sun-facing edges (`silver_lining_strength`)
     - Soft bottom-face self-shadowing + warm amber dusk under-lighting (`rim_warmth`) + cool moonlight rim (`moon_silver`)
     - Smooth horizon aerial-perspective fade (zero hard pop-in edge)
     - Subtle projected **cloud shadows** drifting across sunlit terrain & softening volumetric god-rays when clouds pass over the sun.
2. **3D Cubic Celestial & Atmospheric Sky (Stellar View + cubic-sun-moon inspired)**:
   - Existing 3D voxel Sun (`build_3d_sun_mesh`) + HDR solar corona glow (feeding `HdrPostPipeline` bloom cleanly) + 8-phase 3D voxel Moon (`build_3d_moon_mesh(phase)`) with subtle earthshine on the unlit hemisphere.
   - **Stellar View-grade Procedural Night Sky** (single lightweight sky-pass WGSL, < 0.1 ms, zero heavy cubemap textures, 100% off in `Vanilla`):
     - Multi-magnitude **blackbody-colored stars** (O/B blue-white, A white, F/G gold, K/M amber-red) with subtle scintillation and sharp cubic/pixel-consistent crispness.
     - Tilted **Milky Way band** with soft galactic dust lanes & faint nebula tint.
     - Rare, unobtrusive **shooting stars / meteors** + cold-biome nocturnal **aurora ribbons**.
     - **Eye-Adaptation (HDR Auto-Exposure) coupling**: near bright torches/lanterns only bright 1st-magnitude stars show; stepping out into dark plains/mountaintops adapts exposure and reveals the full Milky Way!
     - **Dimension-driven sky profile**: Overworld, End deep-space void stars, and custom Mod dimensions (Eternal Starlight / Ad Astra) override star density, nebula palette, and celestial bodies cleanly via data!
