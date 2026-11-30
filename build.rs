// Emit `megu_vanilla_data` when the generated 1.21.1 fixtures the
// vanilla-parity test modules need are checked out. Strict-public exports
// omit them on purpose; modules gated on this cfg are compiled out there
// instead of failing to build or panicking, while every clean-room test
// still runs unconditionally.
fn main() {
    println!("cargo::rustc-check-cfg=cfg(megu_vanilla_data)");
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    if root.join("assets/block_states_1211.json").is_file()
        && root.join("datapacks/vanilla").is_dir()
    {
        println!("cargo:rustc-cfg=megu_vanilla_data");
    }
    println!("cargo:rerun-if-changed=assets/block_states_1211.json");
    println!("cargo:rerun-if-changed=datapacks/vanilla");

    // `assets/block_behaviour_facts_1211.json`,
    // `assets/block_entity_facts_1211.json` and
    // `assets/villager_type_facts_1211.json` are deliberately not part of the
    // condition above: they are separately pinned local artifacts, and the tests
    // that read them through the production loaders guard on
    // `datapack::block_behaviour_facts_test_ready()` /
    // `block_registry::block_entity_facts_test_ready()` /
    // `villager_type_facts_tests::villager_type_facts_test_ready()` instead.
    // Folding them in would silently de-gate every world fixture in a checkout
    // that carries the committed data but has not generated these artifacts yet.
}
