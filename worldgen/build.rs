// Emit `megu_vanilla_data` and `MEGU_REPO_ROOT` from the workspace root so
// `megu-worldgen` mirrors the root crate's clean-room / vanilla-data gating.
fn main() {
    println!("cargo::rustc-check-cfg=cfg(megu_vanilla_data)");
    let manifest_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let root = manifest_dir
        .parent()
        .expect("worldgen crate sits one directory below workspace root");
    println!("cargo:rustc-env=MEGU_REPO_ROOT={}", root.display());
    if root.join("assets/block_states_1211.json").is_file()
        && root.join("datapacks/vanilla").is_dir()
    {
        println!("cargo:rustc-cfg=megu_vanilla_data");
    }
    println!(
        "cargo:rerun-if-changed={}",
        root.join("assets/block_states_1211.json").display()
    );
    println!(
        "cargo:rerun-if-changed={}",
        root.join("datapacks/vanilla").display()
    );
}
