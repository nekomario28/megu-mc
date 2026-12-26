// SPDX-License-Identifier: LGPL-3.0-or-later
//! Pure `data/scoreboard.dat` (`ScoreboardSaveData`) NBT document codec.
//! Live scoreboard/team registry mapping stays in the server crate.

use super::nbt::{
    anvil_bool_byte_core, anvil_component_json, anvil_component_text, anvil_flag_core,
    codec_nbt_i32, codec_nbt_list, codec_nbt_obj, codec_nbt_s, codec_nbt_str,
    codec_nbt_str_of_opt, CodecNbt, ANVIL_DATA_VERSION, ANVIL_SCOREBOARD_SLOTS,
    ANVIL_SCOREBOARD_SLOT_COUNT,
};

/// One decoded objective document record.
#[derive(Clone, Debug)]
pub struct ScoreboardObjectiveDoc {
    pub name: String,
    pub criteria: String,
    pub display_name: String,
    pub render_type: Option<String>,
}

/// One decoded team document record.
#[derive(Clone, Debug)]
pub struct ScoreboardTeamDoc {
    pub name: String,
    pub display_name: Option<String>,
    pub color: Option<String>,
    pub friendly_fire: bool,
    pub see_friendly_invisibles: bool,
    pub nametag_visibility: Option<String>,
    pub collision_rule: Option<String>,
    pub prefix: Option<String>,
    pub suffix: Option<String>,
    pub death_message_visibility: Option<String>,
    pub members: Vec<String>,
}

/// One `scoreboard.dat` document independent of live scoreboard/team types.
#[derive(Clone, Debug, Default)]
pub struct ScoreboardDoc {
    pub objectives: Vec<ScoreboardObjectiveDoc>,
    pub scores: Vec<(String, String, i32, bool)>,
    pub slots: [Option<String>; ANVIL_SCOREBOARD_SLOT_COUNT],
    pub teams: Vec<ScoreboardTeamDoc>,
}

/// Decode one `scoreboard.dat` root compound (`{data: {...}}`).
pub fn anvil_scoreboard_doc_from_nbt_core(root: &CodecNbt) -> Result<ScoreboardDoc, String> {
    let Some(data) = root.get("data") else {
        return Err("scoreboard.dat has no `data` compound".to_owned());
    };
    let mut doc = ScoreboardDoc::default();
    if let Some(CodecNbt::List(_, objectives)) = data.get("Objectives") {
        for tag in objectives {
            let Some(name) = codec_nbt_str(tag, "Name").filter(|name| !name.is_empty()) else {
                continue;
            };
            let criteria = codec_nbt_str(tag, "CriteriaName").unwrap_or_default();
            let display_name = codec_nbt_str(tag, "DisplayName")
                .map(|value| anvil_component_text(&value))
                .unwrap_or_else(|| name.clone());
            let render_type = codec_nbt_str(tag, "RenderType");
            doc.objectives.push(ScoreboardObjectiveDoc {
                name,
                criteria,
                display_name,
                render_type,
            });
        }
    }
    if let Some(CodecNbt::List(_, scores)) = data.get("PlayerScores") {
        for tag in scores {
            let (Some(owner), Some(objective)) =
                (codec_nbt_str(tag, "Name"), codec_nbt_str(tag, "Objective"))
            else {
                continue;
            };
            if !doc.objectives.iter().any(|o| o.name == objective) {
                continue;
            }
            let value = codec_nbt_i32(tag, "Score").unwrap_or(0);
            let locked = anvil_flag_core(tag, "Locked").unwrap_or(true);
            doc.scores.push((objective, owner, value, locked));
        }
    }
    if let Some(display_slots @ CodecNbt::Compound(_)) = data.get("DisplaySlots") {
        for (index, slot) in ANVIL_SCOREBOARD_SLOTS.iter().enumerate() {
            let Some(objective) = codec_nbt_str(display_slots, slot) else {
                continue;
            };
            if doc.objectives.iter().any(|o| o.name == objective) {
                doc.slots[index] = Some(objective);
            }
        }
    }
    if let Some(CodecNbt::List(_, teams)) = data.get("Teams") {
        for tag in teams {
            let Some(name) = codec_nbt_str(tag, "Name").filter(|name| !name.is_empty()) else {
                continue;
            };
            if doc.teams.iter().any(|team| team.name == name) {
                continue;
            }
            let mut members = Vec::new();
            if let Some(CodecNbt::List(_, players)) = tag.get("Players") {
                for player in players {
                    if let Some(member) =
                        codec_nbt_str_of_opt(player).filter(|member| !member.is_empty())
                    {
                        members.push(member);
                    }
                }
            }
            doc.teams.push(ScoreboardTeamDoc {
                name,
                display_name: codec_nbt_str(tag, "DisplayName")
                    .map(|value| anvil_component_text(&value)),
                color: codec_nbt_str(tag, "TeamColor"),
                friendly_fire: anvil_flag_core(tag, "AllowFriendlyFire").unwrap_or(false),
                see_friendly_invisibles: anvil_flag_core(tag, "SeeFriendlyInvisibles")
                    .unwrap_or(false),
                prefix: codec_nbt_str(tag, "MemberNamePrefix")
                    .map(|value| anvil_component_text(&value)),
                suffix: codec_nbt_str(tag, "MemberNameSuffix")
                    .map(|value| anvil_component_text(&value)),
                nametag_visibility: codec_nbt_str(tag, "NameTagVisibility"),
                collision_rule: codec_nbt_str(tag, "CollisionRule"),
                death_message_visibility: codec_nbt_str(tag, "DeathMessageVisibility"),
                members,
            });
        }
    }
    Ok(doc)
}

/// Encode one document as the vanilla root compound `{DataVersion, data}`.
pub fn anvil_scoreboard_nbt_from_doc_core(doc: &ScoreboardDoc) -> CodecNbt {
    let mut objectives = Vec::with_capacity(doc.objectives.len());
    for objective in &doc.objectives {
        objectives.push(codec_nbt_obj(&[
            ("Name", codec_nbt_s(&objective.name)),
            ("CriteriaName", codec_nbt_s(&objective.criteria)),
            (
                "DisplayName",
                codec_nbt_s(&anvil_component_json(&objective.display_name)),
            ),
            (
                "RenderType",
                codec_nbt_s(objective.render_type.as_deref().unwrap_or("integer")),
            ),
            ("display_auto_update", anvil_bool_byte_core(false)),
        ]));
    }
    let mut scores = Vec::with_capacity(doc.scores.len());
    for (objective, owner, value, locked) in &doc.scores {
        scores.push(codec_nbt_obj(&[
            ("Name", codec_nbt_s(owner)),
            ("Objective", codec_nbt_s(objective)),
            ("Score", CodecNbt::Int(*value)),
            ("Locked", anvil_bool_byte_core(*locked)),
        ]));
    }
    let mut slots = Vec::new();
    for (index, slot) in ANVIL_SCOREBOARD_SLOTS.iter().enumerate() {
        if let Some(objective) = &doc.slots[index] {
            slots.push((*slot, codec_nbt_s(objective)));
        }
    }
    let mut teams = Vec::with_capacity(doc.teams.len());
    for team in &doc.teams {
        let mut pairs: Vec<(&str, CodecNbt)> = vec![
            ("Name", codec_nbt_s(&team.name)),
            (
                "DisplayName",
                codec_nbt_s(&anvil_component_json(
                    team.display_name.as_deref().unwrap_or(&team.name),
                )),
            ),
        ];
        if let Some(color) = team.color.as_deref() {
            pairs.push(("TeamColor", codec_nbt_s(color)));
        }
        pairs.push(("AllowFriendlyFire", anvil_bool_byte_core(team.friendly_fire)));
        pairs.push((
            "SeeFriendlyInvisibles",
            anvil_bool_byte_core(team.see_friendly_invisibles),
        ));
        pairs.push((
            "MemberNamePrefix",
            codec_nbt_s(&anvil_component_json(team.prefix.as_deref().unwrap_or(""))),
        ));
        pairs.push((
            "MemberNameSuffix",
            codec_nbt_s(&anvil_component_json(team.suffix.as_deref().unwrap_or(""))),
        ));
        pairs.push((
            "NameTagVisibility",
            codec_nbt_s(team.nametag_visibility.as_deref().unwrap_or("always")),
        ));
        pairs.push((
            "DeathMessageVisibility",
            codec_nbt_s(team.death_message_visibility.as_deref().unwrap_or("always")),
        ));
        pairs.push((
            "CollisionRule",
            codec_nbt_s(team.collision_rule.as_deref().unwrap_or("always")),
        ));
        pairs.push((
            "Players",
            codec_nbt_list(team.members.iter().map(|member| codec_nbt_s(member)).collect()),
        ));
        teams.push(codec_nbt_obj(&pairs));
    }
    let mut payload: Vec<(&str, CodecNbt)> = vec![
        ("Objectives", codec_nbt_list(objectives)),
        ("PlayerScores", codec_nbt_list(scores)),
        ("Teams", codec_nbt_list(teams)),
    ];
    if !slots.is_empty() {
        payload.push(("DisplaySlots", codec_nbt_obj(&slots)));
    }
    codec_nbt_obj(&[
        ("DataVersion", CodecNbt::Int(ANVIL_DATA_VERSION)),
        ("data", codec_nbt_obj(&payload)),
    ])
}
