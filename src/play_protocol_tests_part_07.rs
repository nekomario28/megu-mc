// SPDX-License-Identifier: LGPL-3.0-or-later

#[cfg(test)]
mod place_recipe_tests {
    use super::*;

    fn slots(recipe: &PlaceableRecipe, dim: usize) -> Vec<(i16, i64)> {
        recipe
            .placement(dim)
            .expect("the recipe fits the grid")
            .into_iter()
            .map(|(slot, ingredient)| {
                assert_eq!(
                    ingredient.len(),
                    1,
                    "the fixture ingredient names exactly one item"
                );
                (slot, i64::from(ingredient[0].item_id))
            })
            .collect()
    }

    /// The deleted `W3_PLACE_RECIPES` held seven recipes and `minecraft:iron_pickaxe`
    /// was not one of them, so a recipe-book click on it did nothing. Resolution
    /// now comes from the loaded recipe set, and the placed layout is the
    /// trimmed pattern at the grid origin.
    #[test]
    fn place_recipe_resolves_a_recipe_outside_the_old_seven() {
        let _guard = world_guard();
        let Some(recipe) = placeable_recipe("minecraft:iron_pickaxe") else {
            eprintln!(
                "skipping: {} carries no recipe datapack to resolve from",
                DATAPACK_DIRECTORY
            );
            return;
        };
        let iron = name_to_item("iron_ingot").expect("iron ingot exists");
        let stick = name_to_item("stick").expect("stick exists");
        // 1.21.1 `minecraft:iron_pickaxe`: ["XXX", " # ", " # "]
        assert_eq!(
            slots(&recipe, 3),
            vec![(1, iron), (2, iron), (3, iron), (5, stick), (8, stick)]
        );
        // A pickaxe does not fit the 2x2 grid: `canCraftInDimensions(2, 2)`.
        assert_eq!(recipe.placement(2), None);
    }

    /// A shaped pattern is trimmed to its occupied bounding box
    /// (`ShapedRecipePattern.shrink`), so a pattern drawn with an empty leading
    /// row/column still lands at the grid origin.
    #[test]
    fn shaped_pattern_is_trimmed_before_placement() {
        let body = r#"{"type":"minecraft:crafting_shaped","pattern":["  X","  S"],"key":{"X":{"item":"minecraft:iron_ingot"},"S":{"item":"minecraft:stick"}},"result":{"id":"minecraft:iron_sword"}}"#;
        let json = jparse(body.as_bytes()).expect("fixture parses");
        let recipe = placeable_recipe_from_json(&json).expect("shaped fixture is placeable");
        let iron = name_to_item("iron_ingot").unwrap();
        let stick = name_to_item("stick").unwrap();
        assert_eq!(recipe.width, 1);
        assert_eq!(recipe.height, 2);
        assert_eq!(slots(&recipe, 2), vec![(1, iron), (3, stick)]);
        assert_eq!(slots(&recipe, 3), vec![(1, iron), (4, stick)]);
    }

    /// Shapeless recipes fill the grid row-major in ingredient order.
    #[test]
    fn shapeless_recipe_fills_the_grid_in_order() {
        let body = r#"{"type":"minecraft:crafting_shapeless","ingredients":[{"item":"minecraft:oak_planks"},{"item":"minecraft:oak_planks"},{"item":"minecraft:red_dye"}],"result":{"id":"minecraft:stick"}}"#;
        let json = jparse(body.as_bytes()).expect("fixture parses");
        let recipe = placeable_recipe_from_json(&json).expect("shapeless fixture is placeable");
        let planks = name_to_item("oak_planks").unwrap();
        let dye = name_to_item("red_dye").unwrap();
        assert_eq!(
            slots(&recipe, 3),
            vec![(1, planks), (2, planks), (3, dye)]
        );
        // Three ingredients do not fit the 2x2 grid.
        assert_eq!(recipe.placement(2).map(|wants| wants.len()), Some(3));
        assert_eq!(recipe.placement(1), None);
    }

    /// Only craft-grid recipes are placeable; the same file for a cooking,
    /// stonecutting or special recipe is not a `ServerPlaceRecipe` target.
    #[test]
    fn non_grid_recipes_are_not_placeable() {
        for body in [
            r#"{"type":"minecraft:smelting","ingredient":{"item":"minecraft:iron_ore"},"result":{"id":"minecraft:iron_ingot"}}"#,
            r#"{"type":"minecraft:stonecutting","ingredient":{"item":"minecraft:stone"},"result":{"id":"minecraft:stone_slab"}}"#,
            r#"{"type":"minecraft:crafting_special_repairitem"}"#,
            // A pattern char with no `key` entry fails the vanilla codec too.
            r#"{"type":"minecraft:crafting_shaped","pattern":["Q"],"key":{},"result":{"id":"minecraft:stone"}}"#,
            // An unresolvable ingredient leaves an empty alternative list.
            r#"{"type":"minecraft:crafting_shapeless","ingredients":[{"item":"minecraft:not_an_item"}],"result":{"id":"minecraft:stone"}}"#,
        ] {
            let json = jparse(body.as_bytes()).expect("fixture parses");
            assert!(
                placeable_recipe_from_json(&json).is_none(),
                "not a placeable crafting-grid recipe: {body}"
            );
        }
    }
}

