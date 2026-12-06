// SPDX-License-Identifier: LGPL-3.0-or-later
//! Unit, integration and end-to-end tests for `megu_core::self_updater`.

use std::path::{Path, PathBuf};

use megu_core::crypto::sha256_hex;
use megu_core::hash::crc32_ieee;
use megu_core::self_updater::{
    cleanup_stale_files, expected_sha256, extract_bundle_member, extract_tar_gz_member,
    extract_zip_member, failed_path, is_sha256_hex, is_trusted_download_url, launcher_mc_version,
    mc_version_compatible, parse_release_list, parse_sha256sums, previous_path, rollback,
    rollback_launcher_sha256_pin, select_update, staged_path, sync_launcher_sha256_pin,
    verify_bytes_sha256, verify_file_sha256, ArchiveKind, AtomicBinarySwap, AtomicBundleSwap,
    PinSyncOutcome, ReleaseArch, ReleaseOs, SemVer, TargetPlatform, UpdateChannel, UpdateComponent,
    UpdateError, MAX_MEMBER_BYTES, MAX_TAR_BYTES,
};

// ---------------------------------------------------------------------------
// fixtures
// ---------------------------------------------------------------------------

struct TestDir(PathBuf);

impl TestDir {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "megu-self-updater-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// `aaa…` / `bbb…` style deterministic digests for fixture construction.
fn fixed_sha(byte: u8) -> String {
    std::iter::repeat_n(char::from_digit(byte as u32, 16).unwrap(), 64).collect()
}

const OLD_SHA: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const NEW_SHA: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

/// A GitHub Releases API asset object as it appears in the wild.
fn asset_json(tag: &str, name: &str) -> String {
    format!(
        "{{\"name\":\"{name}\",\"browser_download_url\":\
         \"https://github.com/nekomario28/megu-mc/releases/download/{tag}/{name}\"}}"
    )
}

fn release_json(tag: &str, draft: bool, prerelease: bool, assets: &[&str]) -> String {
    let owned: Vec<String> = assets.iter().map(|name| (*name).to_owned()).collect();
    release_json_owned(tag, draft, prerelease, &owned)
}

fn release_json_owned(tag: &str, draft: bool, prerelease: bool, assets: &[String]) -> String {
    let assets = assets
        .iter()
        .map(|name| asset_json(tag, name))
        .collect::<Vec<_>>()
        .join(",");
    format!(
        "{{\"tag_name\":\"{tag}\",\"draft\":{draft},\"prerelease\":{prerelease},\
         \"published_at\":\"2026-11-01T00:00:00Z\",\"assets\":[{assets}]}}"
    )
}

/// The four unversioned universal bundles every tag publishes, exactly as
/// `.github/workflows/release.yml` maps them from its build-matrix labels.
/// The names carry no version: the release workflow copies the verified
/// per-target tarball to these public names and repacks Windows as a `.zip`.
const UNIVERSAL_BUNDLES: [(&str, &str); 4] = [
    ("linux-x64", "megu-linux-x64.tar.gz"),
    ("linux-arm64", "megu-linux-arm64.tar.gz"),
    ("windows-x64", "megu-windows-x64.zip"),
    ("macos-universal", "megu-macos-universal.tar.gz"),
];

/// Opt-in `include_extra_targets` lanes: these keep the versioned
/// `megu-<tag>-<target>.tar.gz` name instead of a universal bundle.
const EXTRA_TARGETS: [&str; 7] = [
    "linux-x86_64-musl",
    "linux-arm64-musl",
    "linux-x86_64-musl-client",
    "linux-arm64-musl-client",
    "freebsd-x86_64",
    "linux-riscv64",
    "windows-arm64",
];

fn platform(os: ReleaseOs, arch: ReleaseArch, musl: bool) -> TargetPlatform {
    TargetPlatform {
        os,
        arch,
        prefer_musl: musl,
    }
}

fn read(path: &Path) -> Vec<u8> {
    std::fs::read(path).unwrap()
}

fn read_string(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap()
}

// ---------------------------------------------------------------------------
// SemVer
// ---------------------------------------------------------------------------

#[test]
fn semver_orders_prereleases_per_semver2() {
    let ordered = [
        "0.1.0-alpha.3",
        "0.1.0-alpha.4",
        "0.1.0-alpha.10",
        "0.1.0-beta.1",
        "0.1.0-rc.1",
        "0.1.0",
        "0.2.0-alpha.1",
        "0.2.0",
    ];
    let versions: Vec<SemVer> = ordered.iter().map(|s| SemVer::parse(s).unwrap()).collect();
    for pair in versions.windows(2) {
        assert!(pair[0] < pair[1], "{} !< {}", pair[0], pair[1]);
    }
    // Numeric identifiers compare numerically, not lexically.
    assert!(SemVer::parse("0.1.0-alpha.10").unwrap() > SemVer::parse("0.1.0-alpha.9").unwrap());
    // A release outranks all of its own prereleases.
    assert!(SemVer::parse("0.1.0").unwrap() > SemVer::parse("0.1.0-rc.99").unwrap());
    // Numeric identifiers sort below alphanumeric ones.
    assert!(SemVer::parse("0.1.0-1").unwrap() < SemVer::parse("0.1.0-alpha").unwrap());
    // Longer prerelease list wins over its strict prefix.
    assert!(SemVer::parse("0.1.0-alpha.1.1").unwrap() > SemVer::parse("0.1.0-alpha.1").unwrap());
    // Cross-major/minor ordering.
    assert!(SemVer::parse("1.0.0-alpha.1").unwrap() > SemVer::parse("0.99.99").unwrap());
}

#[test]
fn semver_parses_v_prefix_and_build_metadata() {
    let v = SemVer::parse("v0.1.0-alpha.3").unwrap();
    assert_eq!(v, SemVer::parse("0.1.0-alpha.3").unwrap());
    assert!(v.is_prerelease());
    assert_eq!(v.to_string(), "0.1.0-alpha.3");
    let built = SemVer::parse("0.1.0-rc.1+build.42").unwrap();
    assert_eq!(built, SemVer::parse("0.1.0-rc.1").unwrap());
    assert!(!SemVer::parse("0.1.0").unwrap().is_prerelease());
    assert_eq!(SemVer::parse("v1.21.4").unwrap().to_string(), "1.21.4");
}

#[test]
fn semver_rejects_malformed_input() {
    for bad in [
        "",
        "v",
        "0.1",
        "0.1.0.0",
        "0.1.0-",
        "0.1.0-alpha..1",
        "0.1.0-alpha_1",
        "0.1.0+build..x",
        "1.02.3",
        "01.2.3",
        "0.1.0-01",
        "x.1.0",
        "0.1.x",
        "0.1.0-alpha.18446744073709551616",
        "vv1.0.0",
    ] {
        assert!(
            matches!(SemVer::parse(bad), Err(UpdateError::MalformedSemVer(_))),
            "{bad:?} must be rejected"
        );
    }
}

// ---------------------------------------------------------------------------
// update channel filtering
// ---------------------------------------------------------------------------

#[test]
fn stable_channel_skips_prereleases() {
    let current = SemVer::parse("0.1.0").unwrap();
    let releases = parse_release_list(&format!(
        "[{},{}]",
        release_json(
            "v0.1.1",
            false,
            false,
            &["megu-linux-x64.tar.gz", "SHA256SUMS-all.txt",]
        ),
        release_json(
            "v0.2.0-alpha.1",
            false,
            true,
            &[
                "megu-linux-x64.tar.gz",
                "SHA256SUMS-all.txt",
            ]
        ),
    ))
    .unwrap();
    let linux = platform(ReleaseOs::Linux, ReleaseArch::X86_64, false);
    let plan = select_update(
        &releases,
        &current,
        UpdateChannel::Stable,
        linux,
        UpdateComponent::Server,
    )
    .unwrap()
    .expect("a stable update must be offered");
    assert_eq!(plan.tag, "v0.1.1");
}

#[test]
fn prerelease_channel_picks_newest_alpha() {
    let current = SemVer::parse("0.1.0-alpha.3").unwrap();
    let releases = parse_release_list(&format!(
        "[{},{},{}]",
        release_json(
            "v0.1.0-alpha.4",
            false,
            true,
            &[
                "megu-linux-x64.tar.gz",
                "SHA256SUMS-all.txt",
            ]
        ),
        // alpha.10 must beat alpha.4 (numeric, not lexical, ordering).
        release_json(
            "v0.1.0-alpha.10",
            false,
            true,
            &[
                "megu-linux-x64.tar.gz",
                "SHA256SUMS-all.txt",
            ]
        ),
        release_json(
            "v0.1.0-alpha.2",
            false,
            true,
            &[
                "megu-linux-x64.tar.gz",
                "SHA256SUMS-all.txt",
            ]
        ),
    ))
    .unwrap();
    let linux = platform(ReleaseOs::Linux, ReleaseArch::X86_64, false);
    let plan = select_update(
        &releases,
        &current,
        UpdateChannel::Prerelease,
        linux,
        UpdateComponent::Server,
    )
    .unwrap()
    .unwrap();
    assert_eq!(plan.tag, "v0.1.0-alpha.10");
}

#[test]
fn stable_channel_on_prerelease_host_tracks_prereleases() {
    // Users already on an alpha are on the alpha train: Stable still offers
    // the newer prerelease AND the final stable, picking the newest.
    let current = SemVer::parse("0.1.0-alpha.3").unwrap();
    let releases = parse_release_list(&format!(
        "[{},{}]",
        release_json(
            "v0.1.0-alpha.4",
            false,
            true,
            &[
                "megu-linux-x64.tar.gz",
                "SHA256SUMS-all.txt",
            ]
        ),
        release_json(
            "v0.1.0",
            false,
            false,
            &["megu-linux-x64.tar.gz", "SHA256SUMS-all.txt",]
        ),
    ))
    .unwrap();
    let linux = platform(ReleaseOs::Linux, ReleaseArch::X86_64, false);
    let plan = select_update(
        &releases,
        &current,
        UpdateChannel::Stable,
        linux,
        UpdateComponent::Server,
    )
    .unwrap()
    .unwrap();
    assert_eq!(plan.tag, "v0.1.0");
}

#[test]
fn drafts_and_older_releases_are_never_selected() {
    let current = SemVer::parse("0.1.0-alpha.3").unwrap();
    let releases = parse_release_list(&format!(
        "[{},{}]",
        // A draft at a much higher version must never win.
        release_json(
            "v9.9.9",
            true,
            false,
            &["megu-linux-x64.tar.gz", "SHA256SUMS-all.txt",]
        ),
        release_json(
            "v0.1.0-alpha.2",
            false,
            true,
            &[
                "megu-linux-x64.tar.gz",
                "SHA256SUMS-all.txt",
            ]
        ),
    ))
    .unwrap();
    let linux = platform(ReleaseOs::Linux, ReleaseArch::X86_64, false);
    assert!(select_update(
        &releases,
        &current,
        UpdateChannel::Prerelease,
        linux,
        UpdateComponent::Server,
    )
    .unwrap()
    .is_none());
}

// ---------------------------------------------------------------------------
// release JSON parsing, asset mapping, URL allowlist
// ---------------------------------------------------------------------------

/// Every archive a tag publishes: the four universal bundles plus, when
/// `extras` is set, the versioned opt-in lanes — the same asset set
/// `.github/workflows/release.yml` attaches to a release.
fn published_archives(tag: &str, extras: bool) -> Vec<String> {
    let mut names: Vec<String> = UNIVERSAL_BUNDLES
        .iter()
        .map(|(_, asset)| (*asset).to_owned())
        .collect();
    if extras {
        names.extend(
            EXTRA_TARGETS
                .iter()
                .map(|target| format!("megu-{tag}-{target}.tar.gz")),
        );
    }
    names
}

/// One standalone installer per published lane, exactly as `release.yml`
/// extracts them out of the verified tarballs.
fn published_installers(extras: bool) -> Vec<String> {
    let mut lanes: Vec<&str> = UNIVERSAL_BUNDLES
        .iter()
        .map(|(target, _)| *target)
        .collect();
    if extras {
        lanes.extend(EXTRA_TARGETS);
    }
    lanes
        .into_iter()
        .map(|target| {
            let suffix = if target.starts_with("windows-") {
                ".exe"
            } else {
                ""
            };
            format!("megu-installer-{target}{suffix}")
        })
        .collect()
}

fn full_asset_release(tag: &str, extras: bool) -> String {
    let mut assets = published_archives(tag, extras);
    assets.extend(published_installers(extras));
    assets.push(format!("megu-{tag}-release-manifest.json"));
    assets.push("SHA256SUMS.txt".to_owned());
    assets.push("SHA256SUMS-all.txt".to_owned());
    release_json_owned(tag, false, tag.contains('-'), &assets)
}

#[test]
fn select_update_maps_real_release_asset_names() {
    let tag = "v0.1.0-alpha.4";
    let releases = parse_release_list(&format!("[{}]", full_asset_release(tag, false))).unwrap();
    let current = SemVer::parse("0.1.0-alpha.3").unwrap();

    let plan = select_update(
        &releases,
        &current,
        UpdateChannel::Prerelease,
        platform(ReleaseOs::Linux, ReleaseArch::X86_64, false),
        UpdateComponent::Server,
    )
    .unwrap()
    .unwrap();
    // The public bundle name carries no version: `megu-linux-x64.tar.gz`, not
    // the pre-consolidation `megu-<tag>-linux-x86_64.tar.gz`.
    assert_eq!(plan.asset_name, "megu-linux-x64.tar.gz");
    assert_eq!(
        plan.asset_url,
        "https://github.com/nekomario28/megu-mc/releases/download/\
         v0.1.0-alpha.4/megu-linux-x64.tar.gz"
    );
    assert_eq!(plan.archive_kind, Some(ArchiveKind::TarGz));
    assert_eq!(plan.checksums_name, "SHA256SUMS-all.txt");
    // Inside the bundle the member prefix still carries version + target.
    assert_eq!(plan.archive_member, "megu-v0.1.0-alpha.4-linux-x64/megu");
    assert_eq!(plan.binary_name, "megu");
    assert_eq!(
        plan.manifest_name.as_deref(),
        Some("megu-v0.1.0-alpha.4-release-manifest.json")
    );
    assert_eq!(
        plan.summary(),
        "v0.1.0-alpha.3 -> v0.1.0-alpha.4 (linux-x64, megu)"
    );
}

#[test]
fn select_update_covers_every_release_target() {
    let tag = "v0.1.0-alpha.4";
    let releases = parse_release_list(&format!("[{}]", full_asset_release(tag, true))).unwrap();
    let current = SemVer::parse("0.1.0-alpha.3").unwrap();
    let plan_for = |host: TargetPlatform, component: UpdateComponent| {
        select_update(
            &releases,
            &current,
            UpdateChannel::Prerelease,
            host,
            component,
        )
        .unwrap()
    };
    // (os, arch, musl, published `<target>` label, universal bundle?)
    let lanes = [
        (
            ReleaseOs::Linux,
            ReleaseArch::X86_64,
            false,
            "linux-x64",
            true,
        ),
        (
            ReleaseOs::Linux,
            ReleaseArch::Arm64,
            false,
            "linux-arm64",
            true,
        ),
        (
            ReleaseOs::Windows,
            ReleaseArch::X86_64,
            false,
            "windows-x64",
            true,
        ),
        (
            ReleaseOs::Macos,
            ReleaseArch::Arm64,
            false,
            "macos-universal",
            true,
        ),
        (
            ReleaseOs::Macos,
            ReleaseArch::X86_64,
            false,
            "macos-universal",
            true,
        ),
        (
            ReleaseOs::Linux,
            ReleaseArch::X86_64,
            true,
            "linux-x86_64-musl",
            false,
        ),
        (
            ReleaseOs::Linux,
            ReleaseArch::Arm64,
            true,
            "linux-arm64-musl",
            false,
        ),
        (
            ReleaseOs::FreeBsd,
            ReleaseArch::X86_64,
            false,
            "freebsd-x86_64",
            false,
        ),
        (
            ReleaseOs::Linux,
            ReleaseArch::Riscv64,
            false,
            "linux-riscv64",
            false,
        ),
        (
            ReleaseOs::Windows,
            ReleaseArch::Arm64,
            false,
            "windows-arm64",
            false,
        ),
    ];
    for (os, arch, musl, target, universal) in lanes {
        let expected_asset = if universal {
            UNIVERSAL_BUNDLES
                .iter()
                .find(|(lane, _)| *lane == target)
                .expect("universal lane")
                .1
                .to_owned()
        } else {
            // Opt-in lanes keep the versioned per-target archive name.
            format!("megu-{tag}-{target}.tar.gz")
        };
        let expected_kind = if expected_asset.ends_with(".zip") {
            ArchiveKind::Zip
        } else {
            ArchiveKind::TarGz
        };
        let plan = plan_for(platform(os, arch, musl), UpdateComponent::Server)
            .unwrap_or_else(|| panic!("no server plan for {target}"));
        let suffix = if os == ReleaseOs::Windows { ".exe" } else { "" };
        assert_eq!(plan.release_target, target);
        assert_eq!(plan.asset_name, expected_asset);
        assert_eq!(plan.archive_kind, Some(expected_kind));
        assert_eq!(plan.binary_name, format!("megu{suffix}"));
        assert_eq!(
            plan.archive_member,
            format!("megu-{tag}-{target}/megu{suffix}")
        );
        assert_eq!(
            plan.manifest_name.as_deref(),
            Some("megu-v0.1.0-alpha.4-release-manifest.json")
        );

        // Every lane attaches one standalone installer under its own target.
        let installer = plan_for(platform(os, arch, musl), UpdateComponent::Installer)
            .unwrap_or_else(|| panic!("no installer plan for {target}"));
        assert_eq!(
            installer.asset_name,
            format!("megu-installer-{target}{suffix}")
        );
        assert_eq!(installer.archive_kind, None);
        assert_eq!(installer.archive_member, "");
        assert_eq!(installer.binary_name, format!("megu-installer{suffix}"));
    }

    // Each universal desktop bundle also supplies the GPU client; on Windows
    // the `.exe` basename is part of the `.zip` member path.
    for (os, arch, target) in [
        (ReleaseOs::Linux, ReleaseArch::X86_64, "linux-x64"),
        (ReleaseOs::Linux, ReleaseArch::Arm64, "linux-arm64"),
        (ReleaseOs::Windows, ReleaseArch::X86_64, "windows-x64"),
        (ReleaseOs::Macos, ReleaseArch::Arm64, "macos-universal"),
        (ReleaseOs::Macos, ReleaseArch::X86_64, "macos-universal"),
    ] {
        let client = plan_for(platform(os, arch, false), UpdateComponent::Client)
            .unwrap_or_else(|| panic!("no client plan for {target}"));
        assert_eq!(client.release_target, target);
        let suffix = if os == ReleaseOs::Windows { ".exe" } else { "" };
        assert_eq!(client.binary_name, format!("megu-client-gpu{suffix}"));
        assert_eq!(
            client.archive_member,
            format!("megu-{tag}-{target}/megu-client-gpu{suffix}")
        );
        assert_eq!(
            client.archive_kind,
            Some(if os == ReleaseOs::Windows {
                ArchiveKind::Zip
            } else {
                ArchiveKind::TarGz
            })
        );
    }

    // musl clients use the dedicated dynamic-musl GPU archives, never the
    // static server archive or a glibc fallback.
    for (arch, target) in [
        (ReleaseArch::X86_64, "linux-x86_64-musl-client"),
        (ReleaseArch::Arm64, "linux-arm64-musl-client"),
    ] {
        let plan = plan_for(
            platform(ReleaseOs::Linux, arch, true),
            UpdateComponent::Client,
        )
        .unwrap_or_else(|| panic!("no musl client plan for {target}"));
        assert_eq!(plan.release_target, target);
        assert_eq!(plan.asset_name, format!("megu-{tag}-{target}.tar.gz"));
        assert_eq!(
            plan.archive_member,
            format!("megu-{tag}-{target}/megu-client-gpu")
        );
    }

    // FreeBSD and RISC-V publish server/installer artifacts, but no GPU
    // client; unsupported client selection fails closed.
    for (os, arch) in [
        (ReleaseOs::FreeBsd, ReleaseArch::X86_64),
        (ReleaseOs::Linux, ReleaseArch::Riscv64),
    ] {
        assert!(
            plan_for(platform(os, arch, false), UpdateComponent::Client).is_none(),
            "FreeBSD/RISC-V lanes ship no GPU client"
        );
    }
    // RISC-V musl is not one of the published lanes (the matrix ships
    // riscv64gc-unknown-linux-gnu), so it must not receive the glibc artifact.
    assert!(plan_for(
        platform(ReleaseOs::Linux, ReleaseArch::Riscv64, true),
        UpdateComponent::Server
    )
    .is_none());
}

// ---------------------------------------------------------------------------
// release-workflow parity (the authoritative naming source)
// ---------------------------------------------------------------------------

/// `.github/workflows/release.yml`, read-only — the same file
/// `website/check_site.py` validates the published bundles against.
fn read_release_workflow() -> Option<String> {
    std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../.github/workflows/release.yml"
    ))
    .ok()
}

/// The `primary = { 'target': 'asset' }` map the publish job copies each
/// verified tarball to — the four universal bundles, verbatim.
fn workflow_universal_bundles(workflow: &str) -> Vec<(String, String)> {
    let Some(start) = workflow.find("primary = {") else {
        return Vec::new();
    };
    let body = &workflow[start..];
    let end = body.find('}').unwrap_or(body.len());
    body[..end]
        .lines()
        .filter_map(|line| {
            let fields: Vec<&str> = line.split('\'').collect();
            (fields.len() >= 4 && !fields[1].is_empty())
                .then(|| (fields[1].to_owned(), fields[3].to_owned()))
        })
        .collect()
}

/// The `"target": "<slug>"` labels of one build-matrix plan list — the lines
/// between `marker` and the bracket that closes it.
fn matrix_targets_after(workflow: &str, marker: &str) -> Vec<String> {
    let Some(start) = workflow.find(marker) else {
        return Vec::new();
    };
    let body = &workflow[start + marker.len()..];
    let mut end = body.len();
    let mut offset = 0usize;
    for line in body.lines() {
        match line.trim() {
            "]" | "];" => {
                end = offset;
                break;
            }
            _ => offset += line.len() + 1,
        }
    }
    body[..end]
        .split("\"target\":")
        .skip(1)
        .filter_map(|chunk| {
            let rest = chunk.trim_start().strip_prefix('"')?;
            Some(rest[..rest.find('"')?].to_owned())
        })
        .collect()
}

/// Every lane `TargetPlatform::release_lane` can return, discovered by
/// enumerating the host/component space instead of restating the mapping.
fn documented_lanes() -> Vec<(String, Option<String>)> {
    let hosts = [
        (ReleaseOs::Linux, ReleaseArch::X86_64, false),
        (ReleaseOs::Linux, ReleaseArch::X86_64, true),
        (ReleaseOs::Linux, ReleaseArch::Arm64, false),
        (ReleaseOs::Linux, ReleaseArch::Arm64, true),
        (ReleaseOs::Linux, ReleaseArch::Riscv64, false),
        (ReleaseOs::Linux, ReleaseArch::Riscv64, true),
        (ReleaseOs::FreeBsd, ReleaseArch::X86_64, false),
        (ReleaseOs::Macos, ReleaseArch::Arm64, false),
        (ReleaseOs::Macos, ReleaseArch::X86_64, false),
        (ReleaseOs::Windows, ReleaseArch::X86_64, false),
        (ReleaseOs::Windows, ReleaseArch::Arm64, false),
    ];
    let mut lanes: Vec<(String, Option<String>)> = Vec::new();
    for (os, arch, musl) in hosts {
        for component in [
            UpdateComponent::Server,
            UpdateComponent::Client,
            UpdateComponent::Installer,
        ] {
            let Some(lane) = platform(os, arch, musl).release_lane(component) else {
                continue;
            };
            if lanes.iter().any(|(target, _)| target == lane.target) {
                continue;
            }
            lanes.push((lane.target.to_owned(), lane.bundle.map(str::to_owned)));
        }
    }
    lanes
}

#[test]
fn release_lanes_match_the_release_workflow() {
    let Some(workflow) = read_release_workflow() else {
        eprintln!("skipped: .github/workflows/release.yml is absent from this checkout");
        return;
    };
    let bundles = workflow_universal_bundles(&workflow);
    assert_eq!(
        bundles.len(),
        4,
        "the workflow must publish exactly the four universal bundles: {bundles:?}"
    );
    let lanes = documented_lanes();
    let universals: Vec<(String, String)> = lanes
        .iter()
        .filter_map(|(target, bundle)| {
            bundle
                .as_ref()
                .map(|asset| (target.clone(), asset.clone()))
        })
        .collect();
    // Bidirectional: the updater never asks for an asset the workflow does not
    // publish, and never misses one it does. The pre-consolidation scheme
    // (`megu-<tag>-<target>.tar.gz` for every lane) fails both directions.
    for (target, asset) in &bundles {
        assert!(
            universals
                .iter()
                .any(|(lane, published)| lane == target && published == asset),
            "updater lane {target:?} must publish {asset:?}; updater has {universals:?}"
        );
    }
    for (target, asset) in &universals {
        assert!(
            bundles
                .iter()
                .any(|(lane, published)| lane == target && published == asset),
            "updater publishes {asset:?} for {target:?}, which release.yml does not"
        );
    }
    // The build matrix's always-on lanes map onto those bundles; its two macOS
    // lanes are slices that only exist to be lipo'd into the universal bundle.
    let primary = matrix_targets_after(&workflow, "primary = [");
    assert!(!primary.is_empty(), "no primary matrix lanes parsed");
    for target in &primary {
        if target.starts_with("macos-") {
            continue;
        }
        assert!(
            universals.iter().any(|(lane, _)| lane == target),
            "matrix lane {target:?} has no universal bundle in the updater"
        );
    }
    for arch in [ReleaseArch::Arm64, ReleaseArch::X86_64] {
        let lane = platform(ReleaseOs::Macos, arch, false)
            .release_lane(UpdateComponent::Server)
            .expect("every macOS arch maps to the universal bundle");
        assert_eq!(lane.target, "macos-universal");
    }
    // Opt-in `include_extra_targets` lanes keep the versioned per-target name.
    let extras = matrix_targets_after(&workflow, "extras = [");
    assert!(!extras.is_empty(), "no opt-in matrix lanes parsed");
    let versioned: Vec<&str> = lanes
        .iter()
        .filter(|(_, bundle)| bundle.is_none())
        .map(|(target, _)| target.as_str())
        .collect();
    for target in &extras {
        assert!(
            versioned.contains(&target.as_str()),
            "opt-in lane {target:?} is missing from the updater; it has {versioned:?}"
        );
    }
    assert_eq!(
        versioned.len(),
        extras.len(),
        "updater invents versioned lanes release.yml never builds: {versioned:?} vs {extras:?}"
    );
    // No lane may still carry a pre-consolidation target name.
    for legacy in [
        "linux-x86_64",
        "windows-x86_64",
        "macos-arm64",
        "macos-x86_64",
    ] {
        assert!(
            !lanes.iter().any(|(target, _)| target == legacy),
            "{legacy} is the pre-consolidation lane name"
        );
    }
}

#[test]
fn non_semver_and_draftless_entries_parse_safely() {
    let releases = parse_release_list(
        "[{\"tag_name\":\"nightly-2026\",\"assets\":[]},\
          {\"tag_name\":\"v0.1.0-alpha.1\",\"assets\":[]}]",
    )
    .unwrap();
    // The non-SemVer tag is dropped entirely — it can never be newer.
    assert_eq!(releases.len(), 1);
    assert!(releases[0].draft, "missing draft flag defaults to true");
    // `latest` style objects are tolerated; a non-array top level is not.
    assert!(parse_release_list("{\"a\":1}").is_err());
    assert!(parse_release_list("not json").is_err());
}

#[test]
fn untrusted_download_urls_fail_closed() {
    for url in [
        "http://github.com/nekomario28/megu-mc/releases/download/v1/x",
        "https://evil.example.com/megu.tar.gz",
        "https://github.com/nekomario28/megu-mc.evil/releases/download/v1/x",
        "https://api.github.com.evil.com/repos/nekomario28/megu-mc/x",
        "https://github.com/nekomario28/megu-mc/releases/download/",
        "https://github.com:443@evil.com/nekomario28/megu-mc/releases/download/v1/x",
        "",
        "https://objects.githubusercontent.com/x y",
    ] {
        assert!(!is_trusted_download_url(url), "{url} must be refused");
    }
    for url in [
        "https://api.github.com/repos/nekomario28/megu-mc/releases/123",
        "https://github.com/nekomario28/megu-mc/releases/download/v0.1.0/SHA256SUMS-all.txt",
        "https://objects.githubusercontent.com/github-production-release-asset/x?sig=abc",
    ] {
        assert!(is_trusted_download_url(url), "{url} must be trusted");
    }
    // A release whose only asset URL is off-allowlist is refused, not used.
    let current = SemVer::parse("0.1.0-alpha.3").unwrap();
    let bad = "[{\"tag_name\":\"v0.1.0-alpha.4\",\"draft\":false,\
        \"prerelease\":true,\"assets\":[\
        {\"name\":\"megu-linux-x64.tar.gz\",\"browser_download_url\":\"https://evil.example.com/x\"},\
        {\"name\":\"SHA256SUMS-all.txt\",\"browser_download_url\":\"https://github.com/nekomario28/megu-mc/releases/download/v0.1.0-alpha.4/SHA256SUMS-all.txt\"}]}]";
    let releases = parse_release_list(bad).unwrap();
    let err = select_update(
        &releases,
        &current,
        UpdateChannel::Prerelease,
        platform(ReleaseOs::Linux, ReleaseArch::X86_64, false),
        UpdateComponent::Server,
    );
    assert!(matches!(err, Err(UpdateError::UntrustedUrl(_))));
}

// ---------------------------------------------------------------------------
// SHA256SUMS
// ---------------------------------------------------------------------------

#[test]
fn sha256sums_parses_text_and_binary_modes() {
    let text = format!(
        "{a}  megu-linux-x64.tar.gz\n{b} *megu-installer-windows-x64.exe\n",
        a = fixed_sha(0xa),
        b = fixed_sha(0xb),
    );
    let sums = parse_sha256sums(&text).unwrap();
    assert_eq!(sums.len(), 2);
    assert_eq!(
        expected_sha256(&sums, "megu-linux-x64.tar.gz").unwrap(),
        fixed_sha(0xa)
    );
    assert_eq!(
        expected_sha256(&sums, "megu-installer-windows-x64.exe").unwrap(),
        fixed_sha(0xb)
    );
    assert!(matches!(
        expected_sha256(&sums, "missing.tar.gz"),
        Err(UpdateError::MissingChecksumEntry(_))
    ));
}

#[test]
fn sha256sums_rejects_malformed_lines() {
    let good = format!("{}  file.bin\n", fixed_sha(0xc));
    for bad in [
        "not-hex  file.bin",
        "abcd  file.bin",
        &format!("{} file.bin", fixed_sha(0xc)),
        &format!("{}   ", fixed_sha(0xc)),
        &format!("{}ZZ file.bin", &fixed_sha(0xc)[..62]),
        &format!("{0}  a.bin\n{0}  a.bin", fixed_sha(0xc)),
        &format!("{}  spaced name.bin", fixed_sha(0xc)),
    ] {
        assert!(
            matches!(
                parse_sha256sums(bad),
                Err(UpdateError::MalformedSums { .. })
            ),
            "{bad:?} must be rejected"
        );
    }
    // A good file with blank lines still parses.
    assert_eq!(parse_sha256sums(&format!("\n{good}\n")).unwrap().len(), 1);
}

#[test]
fn checksum_verification_rejects_single_bit_corruption() {
    let payload = b"megu release binary v2";
    let sums = format!("{}  megu\n", sha256_hex(payload));
    verify_bytes_sha256(payload, &sums, "megu").unwrap();
    let mut corrupted = payload.to_vec();
    corrupted[0] ^= 0x01;
    assert!(matches!(
        verify_bytes_sha256(&corrupted, &sums, "megu"),
        Err(UpdateError::ChecksumMismatch { .. })
    ));
    assert!(matches!(
        verify_bytes_sha256(&[], &sums, "megu"),
        Err(UpdateError::EmptyPayload(_))
    ));
    // On-disk variant: matching passes, zero-length and mismatch fail.
    let dir = TestDir::new("sha-file");
    let file = dir.path("megu");
    std::fs::write(&file, payload).unwrap();
    verify_file_sha256(&file, &sums, "megu").unwrap();
    std::fs::write(&file, corrupted).unwrap();
    assert!(matches!(
        verify_file_sha256(&file, &sums, "megu"),
        Err(UpdateError::ChecksumMismatch { .. })
    ));
    std::fs::write(&file, b"").unwrap();
    assert!(matches!(
        verify_file_sha256(&file, &sums, "megu"),
        Err(UpdateError::EmptyPayload(_))
    ));
}

// ---------------------------------------------------------------------------
// tar.gz member extraction (hand-built stored-deflate gzip + USTAR)
// ---------------------------------------------------------------------------

fn ustar_header(name: &str, size: usize, mode: u32, typeflag: u8) -> [u8; 512] {
    let mut h = [0u8; 512];
    h[..name.len()].copy_from_slice(name.as_bytes());
    let put_octal = |field: &mut [u8], value: u64| {
        let text = format!("{:0>width$o}", value, width = field.len() - 1);
        field[..text.len()].copy_from_slice(text.as_bytes());
    };
    put_octal(&mut h[100..108], u64::from(mode));
    put_octal(&mut h[124..136], size as u64);
    h[156] = typeflag;
    h[257..262].copy_from_slice(b"ustar");
    h[263..265].copy_from_slice(b"00");
    // POSIX checksum: field treated as eight spaces.
    h[148..156].fill(b' ');
    let sum: u64 = h.iter().map(|&b| u64::from(b)).sum();
    let text = format!("{:06o}\0 ", sum);
    h[148..156].copy_from_slice(text.as_bytes());
    h
}

fn make_tar_gz(member_name: &str, member: &[u8]) -> Vec<u8> {
    let mut tar = Vec::new();
    tar.extend_from_slice(&ustar_header(member_name, member.len(), 0o755, b'0'));
    tar.extend_from_slice(member);
    tar.resize(tar.len().next_multiple_of(512), 0);
    tar.extend_from_slice(&[0u8; 1024]);
    let mut gz = vec![0x1f, 0x8b, 0x08, 0x00, 0, 0, 0, 0, 0, 0xff];
    // One stored deflate block (payload stays well under 65535).
    assert!(tar.len() <= 65535);
    gz.push(0x01);
    let len = tar.len() as u16;
    gz.extend_from_slice(&len.to_le_bytes());
    gz.extend_from_slice(&(!len).to_le_bytes());
    gz.extend_from_slice(&tar);
    gz.extend_from_slice(&crc32_ieee(&tar).to_le_bytes());
    gz.extend_from_slice(&(tar.len() as u32).to_le_bytes());
    gz
}

#[test]
fn extract_tar_gz_member_round_trips_real_layout() {
    let member_path = "megu-v0.1.0-alpha.4-linux-x64/megu";
    let binary = b"\x7fELF fake megu v2 binary";
    let gz = make_tar_gz(member_path, binary);
    let out = extract_tar_gz_member(&gz, member_path, MAX_MEMBER_BYTES, MAX_TAR_BYTES).unwrap();
    assert_eq!(out, binary);
    assert!(extract_tar_gz_member(
        &gz,
        "megu-v0.1.0-alpha.4-linux-x64/megu-client",
        MAX_MEMBER_BYTES,
        MAX_TAR_BYTES
    )
    .is_err());
    // Truncated / corrupt archives fail closed.
    assert!(extract_tar_gz_member(
        &gz[..gz.len() - 4],
        member_path,
        MAX_MEMBER_BYTES,
        MAX_TAR_BYTES
    )
    .is_err());
    let mut bad_crc = gz.clone();
    let n = bad_crc.len();
    bad_crc[n - 8] ^= 0x01;
    assert!(extract_tar_gz_member(&bad_crc, member_path, MAX_MEMBER_BYTES, MAX_TAR_BYTES).is_err());
    // A smuggled second gzip member after the trailer is refused.
    let mut extra = gz.clone();
    extra.extend_from_slice(&gz);
    assert!(extract_tar_gz_member(&extra, member_path, MAX_MEMBER_BYTES, MAX_TAR_BYTES).is_err());
}

// ---------------------------------------------------------------------------
// .zip bundle extraction (the Windows lane) + container dispatch
// ---------------------------------------------------------------------------

fn w16(out: &mut Vec<u8>, value: u16) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn w32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
}

/// One stored Deflate block (BFINAL=1, BTYPE=00) — a valid RFC 1951 stream, so
/// the fixture takes the same method-8 path `release.yml` produces with
/// `zipfile.ZIP_DEFLATED` without a compressor in the test.
fn deflate_stored(payload: &[u8]) -> Vec<u8> {
    assert!(payload.len() <= 65535, "one stored block only");
    let mut out = vec![0x01];
    let len = payload.len() as u16;
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(&(!len).to_le_bytes());
    out.extend_from_slice(payload);
    out
}

/// Minimal deflate `.zip` writer with real CRC-32 fields, mirroring the archive
/// `release.yml` builds: every member sits under one `megu-<tag>-<target>/`
/// prefix, exactly like the Universal bundle it repacks.
fn make_zip(members: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut offsets = Vec::new();
    for (name, payload) in members {
        offsets.push(out.len() as u32);
        let stored = deflate_stored(payload);
        w32(&mut out, 0x0403_4b50);
        w16(&mut out, 20);
        w16(&mut out, 0);
        w16(&mut out, 8);
        w16(&mut out, 0);
        w16(&mut out, 0);
        w32(&mut out, crc32_ieee(payload));
        w32(&mut out, stored.len() as u32);
        w32(&mut out, payload.len() as u32);
        w16(&mut out, name.len() as u16);
        w16(&mut out, 0);
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(&stored);
    }
    let cd_off = out.len() as u32;
    for (index, (name, payload)) in members.iter().enumerate() {
        let stored = deflate_stored(payload);
        w32(&mut out, 0x0201_4b50);
        w16(&mut out, 20);
        w16(&mut out, 20);
        w16(&mut out, 0);
        w16(&mut out, 8);
        w16(&mut out, 0);
        w16(&mut out, 0);
        w32(&mut out, crc32_ieee(payload));
        w32(&mut out, stored.len() as u32);
        w32(&mut out, payload.len() as u32);
        w16(&mut out, name.len() as u16);
        w16(&mut out, 0);
        w16(&mut out, 0);
        w16(&mut out, 0);
        w16(&mut out, 0);
        w32(&mut out, 0);
        w32(&mut out, offsets[index]);
        out.extend_from_slice(name.as_bytes());
    }
    let cd_size = out.len() as u32 - cd_off;
    w32(&mut out, 0x0605_4b50);
    w16(&mut out, 0);
    w16(&mut out, 0);
    w16(&mut out, members.len() as u16);
    w16(&mut out, members.len() as u16);
    w32(&mut out, cd_size);
    w32(&mut out, cd_off);
    w16(&mut out, 0);
    out
}

/// The Windows bundle `release.yml` repacks from the verified tarball: three
/// end-user `.exe` members under the unchanged `megu-<tag>-windows-x64/` prefix.
fn windows_bundle_fixture() -> Vec<u8> {
    make_zip(&[
        (
            "megu-v0.1.0-alpha.4-windows-x64/megu.exe",
            b"MZ fake megu server",
        ),
        (
            "megu-v0.1.0-alpha.4-windows-x64/megu-client-gpu.exe",
            b"MZ fake megu gpu client",
        ),
        (
            "megu-v0.1.0-alpha.4-windows-x64/megu-installer.exe",
            b"MZ fake megu installer",
        ),
    ])
}

#[test]
fn zip_bundle_extraction_verifies_members_and_crc() {
    let zip = windows_bundle_fixture();
    let member = "megu-v0.1.0-alpha.4-windows-x64/megu-client-gpu.exe";
    let out = extract_zip_member(&zip, member, MAX_MEMBER_BYTES).unwrap();
    assert_eq!(out, b"MZ fake megu gpu client");
    // A member under a different prefix (a stale per-target name) is absent,
    // never fuzzy-matched.
    assert!(matches!(
        extract_zip_member(
            &zip,
            "megu-v0.1.0-alpha.4-windows-x86_64/megu.exe",
            MAX_MEMBER_BYTES
        ),
        Err(UpdateError::Archive(_))
    ));
    // One flipped payload byte fails the CRC-32 check on that member.
    let mut corrupted = zip.clone();
    let at = corrupted
        .windows(member.len())
        .position(|window| window == member.as_bytes())
        .expect("local header carries the name")
        + member.len()
        + 5; // past the one-byte deflate header + LEN/NLEN
    corrupted[at] ^= 0x01;
    assert!(matches!(
        extract_zip_member(&corrupted, member, MAX_MEMBER_BYTES),
        Err(UpdateError::Archive(_))
    ));
    // Not a ZIP at all, and an oversized-member cap, both fail closed.
    assert!(extract_zip_member(b"not a zip", member, MAX_MEMBER_BYTES).is_err());
    assert!(matches!(
        extract_zip_member(&zip, member, 4),
        Err(UpdateError::Archive(_))
    ));
}

#[test]
fn extract_bundle_member_dispatches_both_published_containers() {
    let windows = windows_bundle_fixture();
    let windows_member = "megu-v0.1.0-alpha.4-windows-x64/megu.exe";
    assert_eq!(
        extract_bundle_member(
            &windows,
            ArchiveKind::Zip,
            windows_member,
            MAX_MEMBER_BYTES,
            MAX_TAR_BYTES
        )
        .unwrap(),
        b"MZ fake megu server"
    );
    // Feeding the `.zip` bytes to the tarball path (a mislabelled
    // `archive_kind`) fails closed instead of yielding garbage.
    assert!(extract_bundle_member(
        &windows,
        ArchiveKind::TarGz,
        windows_member,
        MAX_MEMBER_BYTES,
        MAX_TAR_BYTES
    )
    .is_err());

    let linux_member = "megu-v0.1.0-alpha.4-linux-x64/megu";
    let tar_gz = make_tar_gz(linux_member, b"\x7fELF fake megu");
    assert_eq!(
        extract_bundle_member(
            &tar_gz,
            ArchiveKind::TarGz,
            linux_member,
            MAX_MEMBER_BYTES,
            MAX_TAR_BYTES
        )
        .unwrap(),
        b"\x7fELF fake megu"
    );
    assert!(extract_bundle_member(
        &tar_gz,
        ArchiveKind::Zip,
        linux_member,
        MAX_MEMBER_BYTES,
        MAX_TAR_BYTES
    )
    .is_err());
}

// ---------------------------------------------------------------------------
// atomic binary swap & rollback
// ---------------------------------------------------------------------------

#[test]
fn atomic_swap_installs_verified_binary_and_rolls_back() {
    let dir = TestDir::new("swap");
    let bin = dir.path("megu");
    let v1 = b"megu v1 binary";
    let v2 = b"megu v2 binary with more bytes";
    std::fs::write(&bin, v1).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    AtomicBinarySwap::install(&bin, v2, &sha256_hex(v2)).unwrap();
    assert_eq!(read(&bin), v2);
    assert_eq!(read(&previous_path(&bin)), v1);
    assert!(!staged_path(&bin).exists());
    assert!(AtomicBinarySwap::has_rollback(&bin));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&bin).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode & 0o111, 0o111, "installed binary must stay executable");
        assert_eq!(mode, 0o755);
    }

    rollback(&bin).unwrap();
    assert_eq!(read(&bin), v1, "rollback must restore v1");
    assert_eq!(
        read(&failed_path(&bin)),
        v2,
        "failed binary kept for diagnosis"
    );
    assert!(!previous_path(&bin).exists());
    assert!(!AtomicBinarySwap::has_rollback(&bin));
    assert!(matches!(
        rollback(&bin),
        Err(UpdateError::NoPreviousVersion(_))
    ));

    cleanup_stale_files(&bin).unwrap();
    assert!(!failed_path(&bin).exists());
    assert_eq!(read(&bin), v1);
}

#[test]
fn failed_checksum_aborts_with_zero_filesystem_mutation() {
    let dir = TestDir::new("reject");
    let bin = dir.path("megu");
    let v1 = b"megu v1 binary";
    std::fs::write(&bin, v1).unwrap();
    let wrong = fixed_sha(0xd);
    assert!(is_sha256_hex(&wrong));
    assert!(matches!(
        AtomicBinarySwap::install(&bin, b"evil v2", &wrong),
        Err(UpdateError::ChecksumMismatch { .. })
    ));
    // Active binary untouched, no staged/backup remnants left behind.
    assert_eq!(read(&bin), v1);
    assert!(!staged_path(&bin).exists());
    assert!(!previous_path(&bin).exists());
    assert!(!failed_path(&bin).exists());
}

#[test]
fn swap_replaces_stale_prev_and_cleanup_only_touches_stale() {
    let dir = TestDir::new("restage");
    let bin = dir.path("megu");
    std::fs::write(&bin, b"v1").unwrap();
    AtomicBinarySwap::install(&bin, b"v2", &sha256_hex(b"v2")).unwrap();
    AtomicBinarySwap::install(&bin, b"v3", &sha256_hex(b"v3")).unwrap();
    assert_eq!(read(&bin), b"v3");
    assert_eq!(read(&previous_path(&bin)), b"v2");
    // Stale staged + failed files from an interrupted run are removed;
    // the rollback target survives.
    std::fs::write(staged_path(&bin), b"partial").unwrap();
    std::fs::write(failed_path(&bin), b"broken").unwrap();
    cleanup_stale_files(&bin).unwrap();
    assert!(!staged_path(&bin).exists());
    assert!(!failed_path(&bin).exists());
    assert!(previous_path(&bin).exists());
    assert_eq!(read(&bin), b"v3");
}

#[test]
fn end_to_end_verified_archive_update() {
    // The real pipeline: sums entry -> verify archive -> extract member ->
    // verified swap -> rollback. All in pure std.
    let dir = TestDir::new("e2e");
    let bin = dir.path("megu");
    std::fs::write(&bin, b"megu v1").unwrap();
    let member_path = "megu-v0.1.0-alpha.4-linux-x64/megu";
    let v2 = b"megu v0.1.0-alpha.4 binary";
    let archive = make_tar_gz(member_path, v2);
    let sums = format!(
        "{}  megu-linux-x64.tar.gz\n",
        sha256_hex(&archive)
    );
    verify_bytes_sha256(&archive, &sums, "megu-linux-x64.tar.gz").unwrap();
    let payload =
        extract_tar_gz_member(&archive, member_path, MAX_MEMBER_BYTES, MAX_TAR_BYTES).unwrap();
    AtomicBinarySwap::install_verified(&bin, &payload).unwrap();
    assert_eq!(read(&bin), v2);
    rollback(&bin).unwrap();
    assert_eq!(read(&bin), b"megu v1");
}

// ---------------------------------------------------------------------------
// launcher -Dmegu.clientSha256= pin synchronisation
// ---------------------------------------------------------------------------

fn official_launcher_json(sha: &str) -> String {
    format!(
        "{{\n  \"id\": \"megu-1.21.1\",\n  \"inheritsFrom\": \"1.21.1\",\n  \
         \"type\": \"release\",\n  \"mainClass\": \"net.megu.launcher.Main\",\n  \
         \"arguments\": {{\"jvm\": [\n    \
         \"-Dmegu.clientBin=/opt/megu/bin/megu-client-gpu\",\n    \
         \"-Dmegu.clientSha256={sha}\"\n  ]}},\n  \
         \"libraries\": [{{\"name\": \"net.megu:bootstrapper:1.0.0\"}}]\n}}\n"
    )
}

fn prism_patch_json(sha: &str) -> String {
    format!(
        "{{\"formatVersion\":1,\"uid\":\"net.megu.bootstrapper\",\
         \"version\":\"1.0.0\",\"name\":\"megu bootstrapper\",\
         \"mainClass\":\"net.megu.launcher.Main\",\"inheritsFrom\":\"1.21.1\",\
         \"libraries\":[{{\"name\":\"net.megu:bootstrapper:1.0.0\",\"MMC-hint\":\"local\"}}],\
         \"+jvmArgs\":[\"-Dmegu.clientSha256={sha}\"]}}\n"
    )
}

#[test]
fn launcher_pin_syncs_and_rolls_back_atomically() {
    let dir = TestDir::new("pin");
    let json = dir.path("megu-1.21.1.json");
    let original = official_launcher_json(OLD_SHA);
    std::fs::write(&json, &original).unwrap();

    let outcome = sync_launcher_sha256_pin(&json, OLD_SHA, NEW_SHA).unwrap();
    assert_eq!(outcome, PinSyncOutcome::Updated);
    let updated = read_string(&json);
    assert!(updated.contains(&format!("-Dmegu.clientSha256={NEW_SHA}")));
    assert!(!updated.contains(OLD_SHA));
    // Untouched formatting: only the digest digits changed.
    assert_eq!(updated, official_launcher_json(NEW_SHA));
    assert_eq!(read_string(&previous_path(&json)), original);

    rollback_launcher_sha256_pin(&json).unwrap();
    assert_eq!(read_string(&json), original);
    // The superseded pin file is kept for diagnosis, not deleted silently.
    assert_eq!(
        read_string(&failed_path(&json)),
        official_launcher_json(NEW_SHA)
    );
}

#[test]
fn prism_patch_jvm_args_pin_syncs() {
    let dir = TestDir::new("prism-pin");
    let patch = dir.path("net.megu.bootstrapper.json");
    let original = prism_patch_json(OLD_SHA);
    std::fs::write(&patch, &original).unwrap();
    sync_launcher_sha256_pin(&patch, OLD_SHA, NEW_SHA).unwrap();
    assert_eq!(read_string(&patch), prism_patch_json(NEW_SHA));
    rollback_launcher_sha256_pin(&patch).unwrap();
    assert_eq!(read_string(&patch), original);
}

#[test]
fn launcher_pin_mismatch_and_missing_pin_fail_closed() {
    let dir = TestDir::new("pin-mismatch");
    let json = dir.path("megu-1.21.1.json");
    let original = official_launcher_json(&fixed_sha(0xe));
    std::fs::write(&json, &original).unwrap();
    // Pin holds a different digest than expected: refuse, touch nothing.
    assert!(matches!(
        sync_launcher_sha256_pin(&json, OLD_SHA, NEW_SHA),
        Err(UpdateError::PinMismatch { .. })
    ));
    assert_eq!(read_string(&json), original);
    assert!(!staged_path(&json).exists());
    assert!(!previous_path(&json).exists());
    // Valid JSON without the property is reported, not rewritten.
    let nopin = dir.path("unpinned.json");
    std::fs::write(
        &nopin,
        "{\"id\":\"megu-1.21.1\",\"inheritsFrom\":\"1.21.1\"}",
    )
    .unwrap();
    assert_eq!(
        sync_launcher_sha256_pin(&nopin, OLD_SHA, NEW_SHA).unwrap(),
        PinSyncOutcome::NotPinned
    );
    // Malformed JSON and malformed digests are rejected before any write.
    let broken = dir.path("broken.json");
    std::fs::write(&broken, "{not json").unwrap();
    assert!(sync_launcher_sha256_pin(&broken, OLD_SHA, NEW_SHA).is_err());
    assert!(sync_launcher_sha256_pin(&json, "not-a-sha", NEW_SHA).is_err());
    assert!(sync_launcher_sha256_pin(&json, OLD_SHA, "short").is_err());
}

#[test]
fn launcher_mc_version_reads_every_profile_shape() {
    assert_eq!(
        launcher_mc_version(&official_launcher_json(OLD_SHA)).as_deref(),
        Some("1.21.1")
    );
    assert_eq!(
        launcher_mc_version(&prism_patch_json(OLD_SHA)).as_deref(),
        Some("1.21.1")
    );
    assert_eq!(
        launcher_mc_version(
            "{\"formatVersion\":1,\"components\":[{\"uid\":\"net.minecraft\",\"version\":\"1.21.1\",\"important\":true}]}"
        )
        .as_deref(),
        Some("1.21.1")
    );
    assert_eq!(
        launcher_mc_version("{\"requires\":[{\"uid\":\"net.minecraft\",\"equals\":\"1.21.4\"}]}")
            .as_deref(),
        Some("1.21.4")
    );
    assert_eq!(launcher_mc_version("{\"id\":\"x\"}"), None);
}

// ---------------------------------------------------------------------------
// multi-binary atomic bundle swap
// ---------------------------------------------------------------------------

#[test]
fn bundle_swaps_binaries_and_pin_as_one_transaction() {
    let dir = TestDir::new("bundle");
    let client = dir.path("megu-client-gpu");
    let server = dir.path("megu");
    let json = dir.path("megu-1.21.1.json");
    std::fs::write(&client, b"client v1").unwrap();
    std::fs::write(&server, b"server v1").unwrap();
    std::fs::write(&json, official_launcher_json(OLD_SHA)).unwrap();

    let mut bundle = AtomicBundleSwap::new();
    bundle.add_binary(client.clone(), b"client v2".to_vec());
    bundle.add_binary(server.clone(), b"server v2".to_vec());
    bundle.add_launcher_pin(json.clone(), OLD_SHA, NEW_SHA);
    let receipt = bundle.apply().unwrap();
    assert_eq!(receipt.paths.len(), 3);
    assert_eq!(read(&client), b"client v2");
    assert_eq!(read(&server), b"server v2");
    assert!(read_string(&json).contains(NEW_SHA));
    assert_eq!(read(&previous_path(&client)), b"client v1");

    AtomicBundleSwap::rollback(&receipt).unwrap();
    assert_eq!(read(&client), b"client v1");
    assert_eq!(read(&server), b"server v1");
    assert_eq!(read_string(&json), official_launcher_json(OLD_SHA));
    AtomicBundleSwap::cleanup(&receipt).unwrap();
    assert!(!failed_path(&client).exists());
}

#[test]
fn bundle_failure_mid_swap_unwinds_everything() {
    let dir = TestDir::new("bundle-fail");
    let first = dir.path("megu-client-gpu");
    let second = dir.path("megu");
    std::fs::write(&first, b"client v1").unwrap();
    std::fs::write(&second, b"server v1").unwrap();
    // A directory where `.megu-prev` must be a file forces the second
    // swap to fail after the first already committed.
    std::fs::create_dir(previous_path(&second)).unwrap();

    let mut bundle = AtomicBundleSwap::new();
    bundle.add_binary(first.clone(), b"client v2".to_vec());
    bundle.add_binary(second.clone(), b"server v2".to_vec());
    assert!(bundle.apply().is_err());
    // First binary rolled back to v1, second never touched, nothing staged.
    assert_eq!(read(&first), b"client v1");
    assert_eq!(read(&second), b"server v1");
    assert!(!staged_path(&first).exists());
    assert!(!staged_path(&second).exists());
    std::fs::remove_dir(previous_path(&second)).unwrap();
    cleanup_stale_files(&first).unwrap();
    cleanup_stale_files(&second).unwrap();
    assert_eq!(read(&first), b"client v1");
}

#[test]
fn bundle_pin_drift_aborts_before_any_write() {
    let dir = TestDir::new("bundle-pin-drift");
    let bin = dir.path("megu-client-gpu");
    let json = dir.path("megu-1.21.1.json");
    std::fs::write(&bin, b"client v1").unwrap();
    let original = official_launcher_json(&fixed_sha(0xe));
    std::fs::write(&json, &original).unwrap();

    let mut bundle = AtomicBundleSwap::new();
    bundle.add_binary(bin.clone(), b"client v2".to_vec());
    bundle.add_launcher_pin(json.clone(), OLD_SHA, NEW_SHA);
    assert!(matches!(
        bundle.apply(),
        Err(UpdateError::PinMismatch { .. })
    ));
    // Phase-0 abort: no staged files, no .megu-prev, both files original.
    assert_eq!(read(&bin), b"client v1");
    assert_eq!(read_string(&json), original);
    assert!(!staged_path(&bin).exists());
    assert!(!previous_path(&bin).exists());
    assert!(!previous_path(&json).exists());
}

// ---------------------------------------------------------------------------
// minecraft version boundary guard
// ---------------------------------------------------------------------------

#[test]
fn mc_version_boundary_blocks_silent_cross_version_update() {
    mc_version_compatible("1.21.1", "1.21.1", false).unwrap();
    mc_version_compatible("1.21.1", "1.21.4", true).unwrap();
    assert!(matches!(
        mc_version_compatible("1.21.1", "1.21.4", false),
        Err(UpdateError::CrossMcVersion {
            ref installed,
            ref candidate
        }) if installed == "1.21.1" && candidate == "1.21.4"
    ));
    // Through the plan: a release targeting a different MC version is
    // refused in-place even when every other check passes.
    let releases =
        parse_release_list(&format!("[{}]", full_asset_release("v0.2.0-alpha.1", false))).unwrap();
    let mut plan = select_update(
        &releases,
        &SemVer::parse("0.1.0").unwrap(),
        UpdateChannel::Prerelease,
        platform(ReleaseOs::Linux, ReleaseArch::X86_64, false),
        UpdateComponent::Client,
    )
    .unwrap()
    .unwrap();
    plan.mc_version = Some("1.21.4".to_owned());
    let installed = launcher_mc_version(&official_launcher_json(OLD_SHA)).unwrap();
    assert!(matches!(
        plan.check_mc_compat(&installed, false),
        Err(UpdateError::CrossMcVersion { .. })
    ));
    plan.mc_version = Some("1.21.1".to_owned());
    plan.check_mc_compat(&installed, false).unwrap();
    plan.check_mc_compat("1.21.4", true).unwrap();
}
