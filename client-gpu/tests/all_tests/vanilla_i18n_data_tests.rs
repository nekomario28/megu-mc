// SPDX-License-Identifier: LGPL-3.0-or-later
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use megu_client_gpu::vanilla_i18n_data::{
    discover_vanilla_locales, VanillaJarDataCatalog, VanillaLanguageTable, VanillaRecipeKind,
    VanillaTextsAndFonts,
};

static NEXT: AtomicUsize = AtomicUsize::new(0);

struct TempDir(PathBuf);
impl TempDir {
    fn new() -> Self {
        let p = std::env::temp_dir().join(format!(
            "megu-vanilla-i18n-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&p).unwrap();
        Self(p)
    }
    fn path(&self) -> &Path {
        &self.0
    }
}

fn stored_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central = Vec::new();
    for (name, data) in entries {
        let name = name.as_bytes();
        let off = out.len() as u32;
        let crc = megu_core::hash::crc32_ieee_update(0, data);
        out.extend_from_slice(&0x04034b50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&(name.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(name);
        out.extend_from_slice(data);
        central.extend_from_slice(&0x02014b50u32.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&(data.len() as u32).to_le_bytes());
        central.extend_from_slice(&(data.len() as u32).to_le_bytes());
        central.extend_from_slice(&(name.len() as u16).to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u32.to_le_bytes());
        central.extend_from_slice(&off.to_le_bytes());
        central.extend_from_slice(name);
    }
    let cd_off = out.len() as u32;
    out.extend_from_slice(&central);
    out.extend_from_slice(&0x06054b50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&(central.len() as u32).to_le_bytes());
    out.extend_from_slice(&cd_off.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

fn write_asset(root: &Path, bytes: &[u8]) -> String {
    let hash = megu_core::crypto::sha1_hex(bytes);
    let object = root.join("objects").join(&hash[..2]).join(&hash);
    fs::create_dir_all(object.parent().unwrap()).unwrap();
    fs::write(object, bytes).unwrap();
    hash
}

#[test]
fn loads_localization_texts_fonts_recipes_and_recursive_tags_fail_closed() {
    let temp = TempDir::new();
    let root = temp.path();
    let jar = root.join("1.21.1.jar");
    let end = b"The End";
    let credits = b"Post credits";
    let default_font = br#"{"providers":[{"type":"bitmap"},{"type":"space"}]}"#;
    let jar_bytes=stored_zip(&[
        ("assets/minecraft/lang/en_us.json",br#"{"hello":"Hello","fmt":"%s %1$s %2$s %%","item.minecraft.apple":"Apple","missing.fallback":"English"}"#),
        ("assets/minecraft/texts/end.txt",end),("assets/minecraft/texts/postcredits.txt",credits),
        ("assets/minecraft/font/default.json",default_font),("assets/minecraft/textures/font/nonlatin_european.png",b"nonlatin-png"),
        ("assets/minecraft/textures/font/accented.png",b"accented-png"),
        ("data/minecraft/recipe/shaped.json",br#"{"type":"minecraft:crafting_shaped","group":"g","category":"building","key":{"A":{"item":"minecraft:oak_planks"}},"result":{"id":"minecraft:stick","count":4}}"#),
        ("data/minecraft/recipe/shapeless.json",br#"{"type":"minecraft:crafting_shapeless","ingredients":[{"item":"minecraft:oak_planks"}],"result":{"id":"minecraft:button"}}"#),
        ("data/minecraft/recipe/smelting.json",br#"{"type":"minecraft:smelting","ingredient":{"tag":"minecraft:logs"},"result":{"id":"minecraft:charcoal"}}"#),
        ("data/minecraft/recipe/stonecutting.json",br#"{"type":"minecraft:stonecutting","ingredient":{"item":"minecraft:stone"},"result":{"id":"minecraft:stone_bricks"}}"#),
        ("data/minecraft/recipe/smithing.json",br#"{"type":"minecraft:smithing_transform","template":{"item":"minecraft:template"},"base":{"item":"minecraft:diamond_sword"},"addition":{"item":"minecraft:netherite_ingot"},"result":{"id":"minecraft:netherite_sword"}}"#),
        ("data/minecraft/tags/item/logs.json",br##"{"values":["minecraft:oak_log","#minecraft:wood"]}"##),
        ("data/minecraft/tags/item/wood.json",br##"{"values":["minecraft:oak_planks","#minecraft:logs"]}"##),
        ("data/minecraft/tags/item/cycle.json",br##"{"values":["#minecraft:cycle","minecraft:stick"]}"##),
    ]);
    fs::write(&jar, jar_bytes).unwrap();
    let assets = root.join("assets");
    let ja = r#"{"hello":"こんにちは","ja.only":"日本語"}"#.as_bytes();
    let h = write_asset(&assets, ja);
    let unihex = b"not-read-font-payload";
    let h2 = write_asset(&assets, unihex);
    let provider = br#"{"providers":[{"type":"unihex","hex_file":"minecraft:font/unifont.zip"},{"type":"unihex","hex_file":"minecraft:font/unifont_jp.zip"},]}"#;
    let provider_hash = write_asset(&assets, provider);
    let indexes = assets.join("indexes/17.json");
    fs::create_dir_all(indexes.parent().unwrap()).unwrap();
    let index = format!(
        r#"{{"objects":{{
            "minecraft/lang/ja_jp.json":{{"hash":"{h}","size":{lang_size}}},
            "minecraft/lang/zlm_arab.json":{{"hash":"{h}","size":{lang_size}}},
            "minecraft/font/include/unifont.json":{{"hash":"{provider_hash}","size":{provider_size}}},
            "minecraft/font/unifont.zip":{{"hash":"{h2}","size":{font_size}}},
            "minecraft/font/unifont_jp.zip":{{"hash":"{h2}","size":{font_size}}}
        }}}}"#,
        lang_size = ja.len(),
        provider_size = provider.len(),
        font_size = unihex.len(),
    );
    fs::write(indexes, index).unwrap();
    let extended =
        VanillaLanguageTable::load(&jar, Some(&assets), Some("17"), "zlm_arab", &[], &[]).unwrap();
    assert_eq!(extended.translate("hello"), Some("こんにちは"));
    let pack = root.join("pack");
    let lang = pack.join("assets/minecraft/lang/ja_jp.json");
    fs::create_dir_all(lang.parent().unwrap()).unwrap();
    fs::write(
        lang,
        br#"{"hello":"Pack Hello","item.minecraft.apple":"Pack Apple"}"#,
    )
    .unwrap();
    let pack_end = pack.join("assets/minecraft/texts/end.txt");
    fs::create_dir_all(pack_end.parent().unwrap()).unwrap();
    fs::write(&pack_end, "Pack credits").unwrap();
    let pack_font = pack.join("assets/minecraft/font/default.json");
    fs::create_dir_all(pack_font.parent().unwrap()).unwrap();
    fs::write(&pack_font, br#"{"providers":[{"type":"space"}]}"#).unwrap();
    let pack_accented = pack.join("assets/minecraft/textures/font/accented.png");
    fs::create_dir_all(pack_accented.parent().unwrap()).unwrap();
    fs::write(pack_accented, b"pack-accented").unwrap();

    let table = VanillaLanguageTable::load(
        &jar,
        Some(&assets),
        Some("17"),
        "ja_jp",
        &[],
        std::slice::from_ref(&pack),
    )
    .unwrap();
    assert_eq!(table.translate("hello"), Some("Pack Hello"));
    assert_eq!(table.translate("missing.fallback"), Some("English"));
    assert_eq!(table.translate("ja.only"), Some("日本語"));
    assert_eq!(table.item_display_name("minecraft:apple"), "Pack Apple");
    assert_eq!(table.block_display_name("minecraft:oak_log"), "Oak Log");
    assert_eq!(table.menu_title("menu.title"), "Menu Title");
    let en = VanillaLanguageTable::load(&jar, None, None, "en_us", &[], &[]).unwrap();
    assert_eq!(en.format("fmt", &["A", "B"]), "A A B %");

    let fonts =
        VanillaTextsAndFonts::load(&jar, Some(&assets), Some("17"), std::slice::from_ref(&pack))
            .unwrap();
    assert_eq!(fonts.end_text.as_deref(), Some("Pack credits"));
    assert_eq!(fonts.postcredits_text.as_deref(), Some("Post credits"));
    assert_eq!(fonts.font_provider_count, 1);
    assert!(fonts.has_unihex_in_assets_index);
    assert_eq!(
        fonts.nonlatin_european_png.as_deref(),
        Some(&b"nonlatin-png"[..])
    );
    assert_eq!(fonts.accented_png.as_deref(), Some(&b"pack-accented"[..]));

    let overlay = root.join("datapack");
    let plural = overlay.join("data/extra/recipes/plural.json");
    fs::create_dir_all(plural.parent().unwrap()).unwrap();
    fs::write(&plural, br#"{"type":"minecraft:smoking","ingredient":{"item":"minecraft:oak_log"},"result":{"id":"extra:charcoal"}}"#).unwrap();
    let block_tag = overlay.join("data/minecraft/tags/blocks/natural.json");
    fs::create_dir_all(block_tag.parent().unwrap()).unwrap();
    fs::write(block_tag, br#"{"values":["minecraft:stone"]}"#).unwrap();
    let catalog = VanillaJarDataCatalog::load(&jar, std::slice::from_ref(&overlay)).unwrap();
    assert_eq!(
        catalog.recipes["minecraft:shaped"].kind,
        VanillaRecipeKind::CraftingShaped
    );
    assert_eq!(
        catalog.recipes["minecraft:shapeless"].kind,
        VanillaRecipeKind::CraftingShapeless
    );
    assert_eq!(
        catalog.recipes["minecraft:smelting"].kind,
        VanillaRecipeKind::Smelting
    );
    assert_eq!(
        catalog.recipes["minecraft:stonecutting"].kind,
        VanillaRecipeKind::Stonecutting
    );
    assert_eq!(
        catalog.recipes["minecraft:smithing"].kind,
        VanillaRecipeKind::SmithingTransform
    );
    assert_eq!(
        catalog.recipes["extra:plural"].kind,
        VanillaRecipeKind::Smoking
    );
    assert_eq!(
        catalog.recipes["minecraft:shaped"]
            .result
            .as_ref()
            .unwrap()
            .count,
        4
    );
    assert_eq!(
        catalog.resolve_item_tag("minecraft:logs"),
        vec!["minecraft:oak_log", "minecraft:oak_planks"]
    );
    assert_eq!(
        catalog.resolve_item_tag("minecraft:cycle"),
        vec!["minecraft:stick"]
    );
    assert_eq!(
        catalog.resolve_block_tag("minecraft:natural"),
        vec!["minecraft:stone"]
    );
    assert_eq!(catalog.recipes_for_result("minecraft:stick").len(), 1);
    assert_eq!(catalog.recipes_using_item("minecraft:oak_log").len(), 2);

    // A corrupt/traversal hash is ignored; English remains available.
    let bad = root.join("bad-assets");
    let idx = bad.join("indexes/17.json");
    fs::create_dir_all(idx.parent().unwrap()).unwrap();
    fs::write(
        idx,
        r#"{"objects":{"minecraft/lang/ja_jp.json":{"hash":"../../escape","size":4}}}"#,
    )
    .unwrap();
    let safe = VanillaLanguageTable::load(&jar, Some(&bad), Some("17"), "ja_jp", &[], &[]).unwrap();
    assert_eq!(safe.translate("hello"), Some("Hello"));
    let malformed = root.join("malformed.jar");
    fs::write(
        &malformed,
        stored_zip(&[("assets/minecraft/lang/en_us.json", b"{broken")]),
    )
    .unwrap();
    let malformed_table =
        VanillaLanguageTable::load(&malformed, None, None, "en_us", &[], &[]).unwrap();
    assert_eq!(malformed_table.translate("hello"), None);
}

/// `pack.mcmeta` is the only owner of the language list: Vanilla's
/// `LanguageManager` builds one `LanguageInfo` per entry, keeps them in a
/// `TreeMap` keyed by code (so the menu is sorted by code), and a code whose
/// `minecraft/lang/<code>.json` the installation does not carry has nothing to
/// load. Discovery has to reproduce exactly that from the data — a
/// hand-maintained list drifts the moment Mojang adds a language, and offering a
/// dead code hands the user a menu entry that translates nothing.
#[test]
fn discover_locales_reads_pack_mcmeta_and_skips_missing_languages() {
    let temp = TempDir::new();
    let root = temp.path();
    let assets = root.join("assets");
    // Five advertised languages; `de_de` deliberately has no lang object, and
    // `fr_fr` carries no region so the `"<name> (<region>)"` rule has both arms.
    let pack_mcmeta = r#"{"pack":{"pack_format":34,"description":"Megu locale fixture"},"language":{"en_us":{"name":"English","region":"US"},"ja_jp":{"name":"日本語","region":"日本"},"fr_fr":{"name":"Français"},"ar_sa":{"name":"Arabic","region":"Saudi Arabia","bidirectional":true},"de_de":{"name":"Deutsch","region":"Germany"}}}"#
        .as_bytes();
    let ja = r#"{"hello":"こんにちは"}"#.as_bytes();
    let fr = r#"{"hello":"Bonjour"}"#.as_bytes();
    let ar = r#"{"hello":"مرحبا"}"#.as_bytes();
    let meta_hash = write_asset(&assets, pack_mcmeta);
    let ja_hash = write_asset(&assets, ja);
    let fr_hash = write_asset(&assets, fr);
    let ar_hash = write_asset(&assets, ar);
    let indexes = assets.join("indexes/17.json");
    fs::create_dir_all(indexes.parent().unwrap()).unwrap();
    let index = format!(
        r#"{{"objects":{{
            "pack.mcmeta":{{"hash":"{meta_hash}","size":{meta_size}}},
            "minecraft/lang/ja_jp.json":{{"hash":"{ja_hash}","size":{ja_size}}},
            "minecraft/lang/fr_fr.json":{{"hash":"{fr_hash}","size":{fr_size}}},
            "minecraft/lang/ar_sa.json":{{"hash":"{ar_hash}","size":{ar_size}}}
        }}}}"#,
        meta_size = pack_mcmeta.len(),
        ja_size = ja.len(),
        fr_size = fr.len(),
        ar_size = ar.len(),
    );
    fs::write(&indexes, index).unwrap();

    let locales = discover_vanilla_locales(None, Some(&assets), Some("17"));
    let codes: Vec<&str> = locales.iter().map(|meta| meta.code.as_str()).collect();
    assert_eq!(
        codes,
        ["ar_sa", "en_us", "fr_fr", "ja_jp"],
        "sorted by code, and `de_de` has no lang object to load"
    );
    let ar_sa = locales
        .iter()
        .find(|meta| meta.code == "ar_sa")
        .expect("ar_sa is advertised and installed");
    assert_eq!(ar_sa.display_name(), "Arabic (Saudi Arabia)");
    assert!(
        ar_sa.bidirectional,
        "`bidirectional` comes from pack.mcmeta, not from the code"
    );
    assert_eq!(
        locales
            .iter()
            .find(|meta| meta.code == "en_us")
            .expect("en_us is always available")
            .display_name(),
        "English (US)"
    );
    assert_eq!(
        locales
            .iter()
            .find(|meta| meta.code == "ja_jp")
            .expect("ja_jp is installed")
            .display_name(),
        "日本語 (日本)"
    );
    assert_eq!(
        locales
            .iter()
            .find(|meta| meta.code == "fr_fr")
            .expect("fr_fr is installed")
            .display_name(),
        "Français",
        "an empty region prints the bare name, like LanguageInfo.toComponent"
    );
    assert!(
        locales
            .iter()
            .filter(|meta| meta.code != "ar_sa")
            .all(|meta| !meta.bidirectional),
        "no other entry declared the flag: {:?}",
        locales
            .iter()
            .filter(|meta| meta.bidirectional)
            .map(|meta| meta.code.as_str())
            .collect::<Vec<_>>()
    );

    // The game JAR is the other layer that owns `pack.mcmeta` and the lang
    // files; with no assets store, only the JAR's own files count.
    let jar = root.join("1.21.1.jar");
    fs::write(
        &jar,
        stored_zip(&[
            ("pack.mcmeta", pack_mcmeta),
            ("assets/minecraft/lang/en_us.json", br#"{"hello":"Hello"}"#),
            ("assets/minecraft/lang/ja_jp.json", ja),
        ]),
    )
    .unwrap();
    let from_jar = discover_vanilla_locales(Some(&jar), None, None);
    let jar_codes: Vec<&str> = from_jar.iter().map(|meta| meta.code.as_str()).collect();
    assert_eq!(
        jar_codes,
        ["en_us", "ja_jp"],
        "`fr_fr`, `ar_sa` and `de_de` have no file in this JAR"
    );
    assert_eq!(
        from_jar[0].display_name(),
        "English (US)",
        "the display name still comes from pack.mcmeta"
    );

    // Nothing bootstrapable: the caller keeps its own fallback list rather than
    // an `en_us`-only menu built from nothing.
    assert!(discover_vanilla_locales(None, None, None).is_empty());
}

/// The session translator installs the whole map, so `translations()` has to
/// carry the English fallback keys *and* the requested locale's overrides —
/// Vanilla's layer order, last wins. A getter that exposed only the requested
/// locale's own file would silently drop every key that locale does not
/// translate.
#[test]
fn translations_expose_the_english_fallback_under_locale_overrides() {
    let temp = TempDir::new();
    let root = temp.path();
    let jar = root.join("1.21.1.jar");
    fs::write(
        &jar,
        stored_zip(&[
            (
                "assets/minecraft/lang/en_us.json",
                br#"{"a":"A-en","b":"B-en","c":"C-en"}"#,
            ),
            (
                "assets/minecraft/lang/ja_jp.json",
                br#"{"a":"A-ja","c":"C-ja"}"#,
            ),
        ]),
    )
    .unwrap();
    let table = VanillaLanguageTable::load(&jar, None, None, "ja_jp", &[], &[]).unwrap();
    assert_eq!(table.locale(), "ja_jp");
    let map = table.translations();
    assert_eq!(
        map.get("a").map(String::as_str),
        Some("A-ja"),
        "locale wins"
    );
    assert_eq!(
        map.get("c").map(String::as_str),
        Some("C-ja"),
        "locale wins"
    );
    assert_eq!(
        map.get("b").map(String::as_str),
        Some("B-en"),
        "an untranslated key keeps its English fallback"
    );
    assert_eq!(map.len(), 3);
    assert_eq!(table.translate("b"), Some("B-en"));
}
