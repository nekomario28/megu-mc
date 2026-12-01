// SPDX-License-Identifier: LGPL-3.0-or-later

//! Bounded static extraction of block/item/food property-builder chains from
//! JVM `.class` bytecode and in-memory JAR archives.
//!
//! The extractor reuses [`crate::bytecode_subset_vm::parse_class_methods`] for
//! the JVMS §4 structure and constant pool, then runs a constant-propagating
//! abstract interpreter over method bytecode. It never launches a JVM, never
//! writes archive members to disk, and every scan is bounded by an explicit
//! [`ExtractionBudget`].

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::fmt;

use crate::block_behavior::{
    BehaviorProvenance, BlockFace, BlockPushReaction, CapabilityPort, JarBehaviorFacts,
    JarBlockFacts, JarRecipeTypeFact, PortSpec,
};
use crate::bytecode_subset_vm::{
    parse_class_methods, LambdaImplementation, LdcConst, ParsedClassMethods, ParsedMethod, VmError,
};
use crate::modpack::{read_zip_member, zip_member_list};

/// Hard bounds for one extraction run. Every exceeding input is an error
/// rather than a silently partial extraction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExtractionBudget {
    /// Maximum `.class` members scanned in one archive.
    pub max_classes: usize,
    /// Maximum methods interpreted in one class.
    pub max_methods_per_class: usize,
    /// Maximum abstractly executed instructions in one method.
    pub max_instructions_per_method: usize,
    /// Maximum input archive bytes; the same cap bounds cumulative
    /// decompressed `.class` bytes.
    pub max_archive_bytes: u64,
}

impl Default for ExtractionBudget {
    fn default() -> Self {
        Self {
            max_classes: 2048,
            max_methods_per_class: 512,
            max_instructions_per_method: 20_000,
            max_archive_bytes: 256 * 1024 * 1024,
        }
    }
}

/// Why class/JAR property extraction failed.
#[derive(Clone, Debug, PartialEq)]
pub enum ExtractorError {
    /// The shared JVMS §4 parser rejected the class.
    ClassParse(VmError),
    /// A configured extraction budget was exceeded.
    BudgetExceeded {
        /// Bounded resource (`classes`, `methods`, `instructions`, or `archive_bytes`).
        resource: &'static str,
        /// Configured limit.
        limit: usize,
    },
    /// The input archive itself is larger than [`ExtractionBudget::max_archive_bytes`].
    ArchiveTooLarge {
        /// Input or cumulative decompressed size.
        size: u64,
        /// Configured cap.
        max: u64,
    },
    /// The archive reader rejected the JAR/ZIP structure or a member.
    Zip(String),
    /// Bytecode is structurally invalid in a way the class parser cannot see.
    Malformed(&'static str),
    /// A multi-byte instruction crosses the end of the code array.
    TruncatedInstruction {
        /// Byte offset of the instruction.
        offset: usize,
    },
    /// Verified Java bytecode cannot underflow, so this means malformed input.
    StackUnderflow {
        /// Byte offset of the instruction.
        offset: usize,
    },
}

impl fmt::Display for ExtractorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ClassParse(error) => write!(f, "class parse failed: {error}"),
            Self::BudgetExceeded { resource, limit } => {
                write!(
                    f,
                    "extraction budget exceeded for {resource} (limit {limit})"
                )
            }
            Self::ArchiveTooLarge { size, max } => {
                write!(f, "archive byte budget exceeded: {size} > {max}")
            }
            Self::Zip(message) => f.write_str(message),
            Self::Malformed(what) => write!(f, "malformed bytecode: {what}"),
            Self::TruncatedInstruction { offset } => {
                write!(f, "instruction at offset {offset} is truncated")
            }
            Self::StackUnderflow { offset } => {
                write!(f, "operand stack underflow at offset {offset}")
            }
        }
    }
}

impl std::error::Error for ExtractorError {}

impl From<VmError> for ExtractorError {
    fn from(error: VmError) -> Self {
        Self::ClassParse(error)
    }
}

/// Extracted `BlockBehaviour.Properties` / `AbstractBlock.Settings` values.
/// `None` means the bytecode did not statically establish that property.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ExtractedBlockProperties {
    /// `destroyTime`/`hardness` (the first argument of two-argument `strength`).
    pub destroy_time: Option<f32>,
    /// `explosionResistance`/`resistance` (the second argument of `strength`).
    pub explosion_resistance: Option<f32>,
    /// Constant light emission, including constant-return light lambdas.
    pub light_level: Option<i32>,
    /// `requiresCorrectToolForDrops`/`requiresTool`.
    pub requires_correct_tool: Option<bool>,
    /// `noOcclusion`/`nonOpaque`.
    pub no_occlusion: Option<bool>,
    /// `noCollission`/`noCollision`.
    pub no_collision: Option<bool>,
    /// `friction`/`slipperiness`.
    pub friction: Option<f32>,
    /// `instabreak` was invoked; `destroy_time` is also set to zero when seen.
    pub instabreak: Option<bool>,
    /// `air` was invoked.
    pub air: Option<bool>,
    /// `pushReaction(PushReaction.X)` — the vanilla push reaction the builder
    /// declares, resolved from the `PushReaction` enum constant operand.
    pub push_reaction: Option<BlockPushReaction>,
}

/// Extracted `FoodProperties`/`FoodComponent` values.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ExtractedFoodProperties {
    /// `nutrition`/`hunger`.
    pub nutrition: Option<i32>,
    /// `saturationModifier`/`saturation`.
    pub saturation_modifier: Option<f32>,
    /// `alwaysEdible`/`alwaysEat`.
    pub always_edible: Option<bool>,
    /// `fast`/`snack`.
    pub fast: Option<bool>,
}

/// Extracted `Item.Properties`/`Item.Settings` values.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ExtractedItemProperties {
    /// `stacksTo`/`maxCount`.
    pub stacks_to: Option<i32>,
    /// `durability`/`maxDamage`.
    pub durability: Option<i32>,
    /// `fireResistant`/`fireproof`.
    pub fire_resistant: Option<bool>,
    /// Nested food properties passed to `food(...)`.
    pub food: Option<ExtractedFoodProperties>,
    /// `fuel`/`burnTime` when a mod or loader exposes it on the item builder.
    pub burn_time: Option<i32>,
}

/// One extracted block property record.
#[derive(Clone, Debug, PartialEq)]
pub struct BlockPropertyRecord {
    /// Stable record key: the registration id when visible, otherwise a
    /// deterministic class/method/builder key.
    pub key: String,
    /// Registration id visible in a `register...` call in the same method.
    pub registration_name: Option<String>,
    /// Method whose bytecode produced the builder.
    pub source_method: String,
    /// JVM internal name of the class the builder was handed to
    /// (`net/minecraft/world/level/block/Block`), when the constructor was
    /// statically visible. This is the fact a behaviour profile transports
    /// instead of inferring a role from the registration id.
    pub block_class: Option<String>,
    /// Extracted properties.
    pub properties: ExtractedBlockProperties,
}

/// One extracted item property record.
#[derive(Clone, Debug, PartialEq)]
pub struct ItemPropertyRecord {
    /// Stable record key: the registration id when visible, otherwise a
    /// deterministic class/method/builder key.
    pub key: String,
    /// Registration id visible in a `register...` call in the same method.
    pub registration_name: Option<String>,
    /// Method whose bytecode produced the builder.
    pub source_method: String,
    /// Extracted properties.
    pub properties: ExtractedItemProperties,
}

/// Extraction telemetry. Dynamic calls that could not be resolved are counted
/// explicitly rather than treated as successfully understood.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ExtractionStats {
    /// `.class` files structurally parsed.
    pub classes_scanned: usize,
    /// Methods whose bytecode was abstractly interpreted.
    pub methods_analyzed: usize,
    /// Touched block builders emitted.
    pub blocks_extracted: usize,
    /// Touched item builders emitted.
    pub items_extracted: usize,
    /// `invokedynamic` sites or lambda bodies that could not be constant-folded.
    pub unresolved_dynamic_calls: usize,
}

impl ExtractionStats {
    fn merge(&mut self, other: &Self) {
        self.classes_scanned += other.classes_scanned;
        self.methods_analyzed += other.methods_analyzed;
        self.blocks_extracted += other.blocks_extracted;
        self.items_extracted += other.items_extracted;
        self.unresolved_dynamic_calls += other.unresolved_dynamic_calls;
    }
}

/// Property records extracted from one class.
#[derive(Clone, Debug, PartialEq)]
pub struct ClassPropertyReport {
    /// JVM internal class name.
    pub class_name: String,
    /// Extracted block builders.
    pub blocks: Vec<BlockPropertyRecord>,
    /// Extracted item builders.
    pub items: Vec<ItemPropertyRecord>,
    /// Per-class telemetry.
    pub stats: ExtractionStats,
}

/// Property records extracted from every class in one in-memory JAR.
#[derive(Clone, Debug, PartialEq)]
pub struct JarPropertyReport {
    /// Per-class reports in deterministic archive central-directory order.
    pub classes: Vec<ClassPropertyReport>,
    /// Aggregate telemetry.
    pub stats: ExtractionStats,
}

/// Maximum `.class` member failures [`extract_jar_properties_tolerant`]
/// records verbatim before the rejection list saturates; the
/// `rejected_total` counter keeps counting past the cap.
pub const MAX_JAR_PROPERTY_REJECTIONS: usize = 64;

/// Outcome of [`extract_jar_properties_tolerant`]: the successful
/// per-class reports plus an explicit, bounded list of `.class` members
/// that failed. Production ingestion uses this so one malformed or
/// unsupported class never discards a whole mod's extracted properties —
/// but every rejection stays visible in the report, never silently
/// dropped.
#[derive(Clone, Debug, PartialEq)]
pub struct JarPropertyScan {
    /// Per-class reports in deterministic archive central-directory order.
    pub classes: Vec<ClassPropertyReport>,
    /// Aggregate telemetry over the successfully extracted classes.
    pub stats: ExtractionStats,
    /// `(member path, reason)` for each rejected `.class` member, capped
    /// at [`MAX_JAR_PROPERTY_REJECTIONS`].
    pub rejected: Vec<(String, String)>,
    /// Total `.class` members that failed extraction; may exceed
    /// `rejected.len()` once the note cap is reached.
    pub rejected_total: usize,
}

#[derive(Clone, Debug, PartialEq)]
struct BlockBuilderValue {
    id: u32,
    properties: ExtractedBlockProperties,
    /// Block class the builder was passed to, when statically visible.
    block_class: Option<String>,
    touched: bool,
}

#[derive(Clone, Debug, PartialEq)]
struct ItemBuilderValue {
    id: u32,
    properties: ExtractedItemProperties,
    touched: bool,
}

#[derive(Clone, Debug, PartialEq)]
struct FoodBuilderValue {
    id: u32,
    properties: ExtractedFoodProperties,
    touched: bool,
}

#[derive(Clone, Debug, PartialEq)]
struct ObjectValue {
    class_name: String,
    id: u32,
}

#[derive(Clone, Debug, PartialEq)]
enum AbstractValue {
    Int(i32),
    Float(f32),
    Bool(bool),
    Str(String),
    BlockPropertiesBuilder(BlockBuilderValue),
    ItemPropertiesBuilder(ItemBuilderValue),
    FoodPropertiesBuilder(FoodBuilderValue),
    Lambda {
        implementation: LambdaImplementation,
    },
    Object(ObjectValue),
    ResourceId(String),
    Unknown,
}

#[derive(Clone, Debug)]
enum FinalBuilder {
    Block(BlockBuilderValue),
    Item(ItemBuilderValue),
}

#[derive(Clone)]
struct AbstractState {
    stack: Vec<AbstractValue>,
    locals: BTreeMap<usize, AbstractValue>,
}

impl AbstractState {
    fn new() -> Self {
        Self {
            stack: Vec::new(),
            locals: BTreeMap::new(),
        }
    }

    fn pop(&mut self, offset: usize) -> Result<AbstractValue, ExtractorError> {
        self.stack
            .pop()
            .ok_or(ExtractorError::StackUnderflow { offset })
    }

    fn push(&mut self, value: AbstractValue) {
        self.stack.push(value);
    }
}

#[derive(Default)]
struct MethodAnalysis {
    final_builders: BTreeMap<u32, FinalBuilder>,
    registration_names: Vec<String>,
    /// Builder-expression id -> registration id established by the register
    /// call that consumed the exact constructed object expression.
    registrations_by_builder: BTreeMap<u32, String>,
    /// Constructed object id -> builder-expression id passed to its constructor.
    object_builders: BTreeMap<u32, u32>,
    /// Builder ids consumed as the donor operand of a copy operation. They
    /// are suppressed unless independently bound to another registration.
    consumed_builders: BTreeSet<u32>,
    /// `(registration id, lambda implementation)` for DeferredRegister-style
    /// supplier registrations. Class-level finalization uses the lambda body
    /// identity rather than registration ordering.
    lambda_registrations: Vec<(String, LambdaImplementation)>,
    unresolved_dynamic_calls: usize,
}

struct MethodInterpreter<'a> {
    class: &'a ParsedClassMethods,
    method: &'a ParsedMethod,
    budget: &'a ExtractionBudget,
    /// Constant-pool `Fieldref` view, used to read enum constants
    /// (`PushReaction.BLOCK`) that arrive as operands instead of literals.
    fields: &'a FieldRefTable,
    /// `(owner, field)` of the most recent `getstatic`.
    last_static_field: Option<(String, String)>,
    analysis: MethodAnalysis,
    next_builder_id: u32,
    next_object_id: u32,
    steps: usize,
}

impl<'a> MethodInterpreter<'a> {
    fn new(
        class: &'a ParsedClassMethods,
        method: &'a ParsedMethod,
        budget: &'a ExtractionBudget,
        fields: &'a FieldRefTable,
    ) -> Self {
        Self {
            class,
            method,
            budget,
            fields,
            last_static_field: None,
            analysis: MethodAnalysis::default(),
            next_builder_id: 1,
            next_object_id: 1,
            steps: 0,
        }
    }

    fn new_object(&mut self, class_name: String) -> AbstractValue {
        let id = self.next_object_id;
        self.next_object_id = self.next_object_id.saturating_add(1);
        AbstractValue::Object(ObjectValue { class_name, id })
    }

    fn new_block_builder(&mut self) -> AbstractValue {
        let id = self.next_builder_id;
        self.next_builder_id = self.next_builder_id.saturating_add(1);
        let builder = BlockBuilderValue {
            id,
            properties: ExtractedBlockProperties::default(),
            block_class: None,
            touched: false,
        };
        self.analysis
            .final_builders
            .insert(id, FinalBuilder::Block(builder.clone()));
        AbstractValue::BlockPropertiesBuilder(builder)
    }

    fn new_item_builder(&mut self) -> AbstractValue {
        let id = self.next_builder_id;
        self.next_builder_id = self.next_builder_id.saturating_add(1);
        let builder = ItemBuilderValue {
            id,
            properties: ExtractedItemProperties::default(),
            touched: false,
        };
        self.analysis
            .final_builders
            .insert(id, FinalBuilder::Item(builder.clone()));
        AbstractValue::ItemPropertiesBuilder(builder)
    }

    fn new_food_builder(&mut self) -> AbstractValue {
        let id = self.next_builder_id;
        self.next_builder_id = self.next_builder_id.saturating_add(1);
        let builder = FoodBuilderValue {
            id,
            properties: ExtractedFoodProperties::default(),
            touched: false,
        };
        AbstractValue::FoodPropertiesBuilder(builder)
    }

    fn copy_block_builder(&mut self, source: &BlockBuilderValue) -> AbstractValue {
        let id = self.next_builder_id;
        self.next_builder_id = self.next_builder_id.saturating_add(1);
        let builder = BlockBuilderValue {
            id,
            properties: source.properties.clone(),
            // A copied settings object belongs to a different block: carrying
            // the donor's class over would misattribute the block class.
            block_class: None,
            touched: source.touched,
        };
        self.analysis
            .final_builders
            .insert(id, FinalBuilder::Block(builder.clone()));
        AbstractValue::BlockPropertiesBuilder(builder)
    }

    fn builder_for_owner(&mut self, owner: &str) -> Option<AbstractValue> {
        if is_block_properties_owner(owner) {
            Some(self.new_block_builder())
        } else if is_item_properties_owner(owner) {
            Some(self.new_item_builder())
        } else if is_food_builder_owner(owner) {
            Some(self.new_food_builder())
        } else {
            None
        }
    }

    fn record_builder(&mut self, value: &AbstractValue) {
        let (id, final_value) = match value {
            AbstractValue::BlockPropertiesBuilder(builder) => {
                (builder.id, FinalBuilder::Block(builder.clone()))
            }
            AbstractValue::ItemPropertiesBuilder(builder) => {
                (builder.id, FinalBuilder::Item(builder.clone()))
            }
            _ => return,
        };
        self.analysis.final_builders.insert(id, final_value);
    }

    fn propagate_builder(&self, state: &mut AbstractState, replacement: &AbstractValue) {
        let replacement_id = builder_id(replacement);
        for value in state.stack.iter_mut().chain(state.locals.values_mut()) {
            if builder_id(value) == replacement_id && same_builder_kind(value, replacement) {
                *value = replacement.clone();
            }
        }
    }

    fn replace_object(
        &self,
        state: &mut AbstractState,
        object_id: u32,
        replacement: AbstractValue,
    ) {
        for value in state.stack.iter_mut().chain(state.locals.values_mut()) {
            if matches!(value, AbstractValue::Object(object) if object.id == object_id) {
                *value = replacement.clone();
            }
        }
    }

    fn registration_candidate(value: &AbstractValue) -> Option<String> {
        match value {
            AbstractValue::Str(candidate) if is_registration_name(candidate) => {
                Some(candidate.clone())
            }
            AbstractValue::ResourceId(candidate) if is_registration_name(candidate) => {
                Some(candidate.clone())
            }
            _ => None,
        }
    }

    fn note_registration_strings(&mut self, args: &[AbstractValue]) {
        let registration = args.iter().find_map(Self::registration_candidate);
        let Some(registration) = registration else {
            return;
        };

        // Identity binding: if one of the operands is the exact object whose
        // constructor consumed a properties builder, bind that builder to
        // this registration id directly. This makes argument order irrelevant
        // and avoids the old positional next-registration failure mode.
        for arg in args {
            let AbstractValue::Object(object) = arg else {
                continue;
            };
            if let Some(builder_id) = self.analysis.object_builders.get(&object.id) {
                self.analysis
                    .registrations_by_builder
                    .insert(*builder_id, registration.clone());
            }
        }

        // DeferredRegister/DeferredHolder supplier form:
        // `register("name", () -> new Block(properties))`. Record the lambda
        // implementation identity; class finalization binds properties emitted
        // by that exact synthetic method.
        for arg in args {
            if let AbstractValue::Lambda { implementation } = arg {
                let pair = (registration.clone(), implementation.clone());
                if !self.analysis.lambda_registrations.contains(&pair) {
                    self.analysis.lambda_registrations.push(pair);
                }
            }
        }

        if !self.analysis.registration_names.contains(&registration) {
            self.analysis.registration_names.push(registration);
        }
    }

    fn constant_lambda_int(&self, implementation: &LambdaImplementation) -> Option<i32> {
        let method = self.class.methods.iter().find(|method| {
            method.name == implementation.name && method.descriptor == implementation.descriptor
        })?;
        constant_int_return(self.class, method)
    }

    fn mutate_block_builder(
        &mut self,
        mut builder: BlockBuilderValue,
        name: &str,
        args: &[AbstractValue],
    ) -> BlockBuilderValue {
        let lower = name.to_ascii_lowercase();
        match lower.as_str() {
            "strength" => {
                let first = args.first().and_then(as_f32);
                if let Some(first) = first {
                    builder.properties.destroy_time = Some(first);
                    if let Some(second) = args.get(1).and_then(as_f32) {
                        builder.properties.explosion_resistance = Some(second);
                    } else if args.len() == 1 {
                        builder.properties.explosion_resistance = Some(first);
                    }
                    builder.touched = true;
                }
            }
            "hardness" | "destroytime" => {
                if let Some(value) = args.first().and_then(as_f32) {
                    builder.properties.destroy_time = Some(value);
                    builder.touched = true;
                }
            }
            "explosionresistance" | "resistance" => {
                if let Some(value) = args.first().and_then(as_f32) {
                    builder.properties.explosion_resistance = Some(value);
                    builder.touched = true;
                }
            }
            "requirescorrecttoolfordrops" | "requirestool" => {
                builder.properties.requires_correct_tool = Some(true);
                builder.touched = true;
            }
            "lightlevel" | "luminance" => {
                if let Some(arg) = args.first() {
                    match arg {
                        AbstractValue::Int(value) => {
                            builder.properties.light_level = Some(*value);
                            builder.touched = true;
                        }
                        AbstractValue::Float(value) if value.fract() == 0.0 => {
                            builder.properties.light_level = Some(*value as i32);
                            builder.touched = true;
                        }
                        AbstractValue::Lambda { implementation } => {
                            if let Some(value) = self.constant_lambda_int(implementation) {
                                builder.properties.light_level = Some(value);
                                builder.touched = true;
                            } else {
                                self.analysis.unresolved_dynamic_calls += 1;
                            }
                        }
                        _ => {}
                    }
                }
            }
            "noocclusion" | "nonopaque" => {
                builder.properties.no_occlusion = Some(true);
                builder.touched = true;
            }
            "nocollission" | "nocollision" => {
                builder.properties.no_collision = Some(true);
                builder.touched = true;
            }
            "friction" | "slipperiness" => {
                if let Some(value) = args.first().and_then(as_f32) {
                    builder.properties.friction = Some(value);
                    builder.touched = true;
                }
            }
            "instabreak" | "breakinstantly" => {
                builder.properties.instabreak = Some(true);
                builder.properties.destroy_time = Some(0.0);
                builder.touched = true;
            }
            "air" => {
                builder.properties.air = Some(true);
                builder.touched = true;
            }
            "pushreaction" => {
                // `pushReaction(PushReaction.BLOCK)` passes an enum constant,
                // which reaches the builder as the `getstatic` field the call
                // site read. Anything else stays unresolved instead of being
                // guessed from the method name.
                let reaction = self
                    .last_static_field
                    .as_ref()
                    .filter(|(owner, _)| owner.ends_with("PushReaction"))
                    .and_then(|(_, field)| BlockPushReaction::from_enum_constant(field));
                if let Some(reaction) = reaction {
                    builder.properties.push_reaction = Some(reaction);
                    builder.touched = true;
                } else {
                    self.analysis.unresolved_dynamic_calls += 1;
                }
            }
            _ => {}
        }
        builder
    }

    fn mutate_food_builder(
        &self,
        mut builder: FoodBuilderValue,
        name: &str,
        args: &[AbstractValue],
    ) -> FoodBuilderValue {
        let lower = name.to_ascii_lowercase();
        match lower.as_str() {
            "nutrition" | "hunger" => {
                if let Some(value) = args.first().and_then(as_i32) {
                    builder.properties.nutrition = Some(value);
                    builder.touched = true;
                }
            }
            "saturationmodifier" | "saturation" => {
                if let Some(value) = args.first().and_then(as_f32) {
                    builder.properties.saturation_modifier = Some(value);
                    builder.touched = true;
                }
            }
            "alwaysedible" | "alwayseat" => {
                builder.properties.always_edible = Some(true);
                builder.touched = true;
            }
            "fast" | "snack" => {
                builder.properties.fast = Some(true);
                builder.touched = true;
            }
            _ => {}
        }
        builder
    }

    fn mutate_item_builder(
        &self,
        mut builder: ItemBuilderValue,
        name: &str,
        args: &[AbstractValue],
    ) -> ItemBuilderValue {
        let lower = name.to_ascii_lowercase();
        match lower.as_str() {
            "stacksto" | "maxcount" => {
                if let Some(value) = args.first().and_then(as_i32) {
                    builder.properties.stacks_to = Some(value);
                    builder.touched = true;
                }
            }
            "durability" | "maxdamage" => {
                if let Some(value) = args.first().and_then(as_i32) {
                    builder.properties.durability = Some(value);
                    builder.touched = true;
                }
            }
            "fireresistant" | "fireproof" => {
                builder.properties.fire_resistant = Some(true);
                builder.touched = true;
            }
            "food" => {
                if let Some(AbstractValue::FoodPropertiesBuilder(food)) = args.first() {
                    builder.properties.food = Some(food.properties.clone());
                    builder.touched = true;
                }
            }
            "fuel" | "burntime" | "burn_time" => {
                if let Some(value) = args.first().and_then(as_i32) {
                    builder.properties.burn_time = Some(value);
                    builder.touched = true;
                }
            }
            _ => {}
        }
        builder
    }

    fn execute_invoke(
        &mut self,
        state: &mut AbstractState,
        offset: usize,
        kind: InvokeKind,
        index: u16,
    ) -> Result<(), ExtractorError> {
        let (owner, name, descriptor) = self.class.resolve_method_reference(index)?;
        let (argument_count, returns_value) = parse_method_descriptor(&descriptor)
            .ok_or(ExtractorError::Malformed("bad method descriptor"))?;
        if state.stack.len() < argument_count {
            return Err(ExtractorError::StackUnderflow { offset });
        }
        let args = state.stack.split_off(state.stack.len() - argument_count);
        let receiver = if kind == InvokeKind::Static {
            None
        } else {
            Some(state.pop(offset)?)
        };

        let lower_name = name.to_ascii_lowercase();
        if lower_name == "register" || lower_name.starts_with("register") {
            self.note_registration_strings(&args);
        }

        if name == "<init>" {
            if let Some(AbstractValue::Object(object)) = &receiver {
                if is_resource_location_owner(&owner) {
                    if let Some(id) = resource_id_from_args(&args) {
                        self.replace_object(state, object.id, AbstractValue::ResourceId(id));
                        return Ok(());
                    }
                }
                // Any constructor that receives a properties builder creates
                // an object expression whose identity is tied to that exact
                // builder. This is the key invariant used when the object is
                // later passed to Registry.register/DeferredRegister.
                for arg in &args {
                    if let Some(builder_id) = builder_id(arg) {
                        self.analysis.object_builders.insert(object.id, builder_id);
                    }
                }
                if let Some(mut replacement) = self.builder_for_owner(&owner) {
                    stamp_block_class(&mut replacement, &object.class_name);
                    self.record_builder(&replacement);
                    self.replace_object(state, object.id, replacement);
                }
            }
            return Ok(());
        }

        // `Identifier.of(ns, path)`, `ResourceLocation.fromNamespaceAndPath`,
        // `parse`, and their 1.21.1 mapping variants are pure value factory
        // calls. Preserve the resource id instead of collapsing to Unknown so
        // the register call can bind by operand identity.
        if kind == InvokeKind::Static
            && is_resource_location_owner(&owner)
            && is_resource_factory(&name)
        {
            if let Some(id) = resource_id_from_args(&args) {
                if returns_value {
                    state.push(AbstractValue::ResourceId(id));
                }
                return Ok(());
            }
        }

        // `FabricBlockSettings.copyOf(settings)` is a real copy operation:
        // clone the source builder into a fresh builder identity so later
        // mutations do not rewrite the donor block's properties.
        if kind == InvokeKind::Static
            && owner.ends_with("FabricBlockSettings")
            && matches!(name.to_ascii_lowercase().as_str(), "copyof" | "copy")
        {
            let donor_id = args.iter().find_map(builder_id);
            let copied = args.iter().find_map(|arg| match arg {
                AbstractValue::BlockPropertiesBuilder(source) => {
                    Some(self.copy_block_builder(source))
                }
                _ => None,
            });
            if let Some(donor_id) = donor_id {
                self.analysis.consumed_builders.insert(donor_id);
            }
            if returns_value {
                state.push(copied.unwrap_or_else(|| self.new_block_builder()));
            }
            return Ok(());
        }

        if kind == InvokeKind::Static
            && matches!(
                name.to_ascii_lowercase().as_str(),
                "of" | "create" | "builder"
            )
        {
            // Fabric `of(Material)` is intentionally accepted as well as
            // zero-argument `of()`: the Material value affects neither the
            // scalar builder properties nor identity binding.
            if let Some(builder) = self.builder_for_owner(&owner) {
                state.push(builder);
                return Ok(());
            }
        }

        if let Some(receiver) = receiver {
            let mut updated: Option<AbstractValue> = None;
            match receiver {
                AbstractValue::BlockPropertiesBuilder(builder) => {
                    let builder = self.mutate_block_builder(builder, &name, &args);
                    updated = Some(AbstractValue::BlockPropertiesBuilder(builder));
                }
                AbstractValue::ItemPropertiesBuilder(builder) => {
                    let builder = self.mutate_item_builder(builder, &name, &args);
                    updated = Some(AbstractValue::ItemPropertiesBuilder(builder));
                }
                AbstractValue::FoodPropertiesBuilder(builder) => {
                    let builder = self.mutate_food_builder(builder, &name, &args);
                    updated = Some(AbstractValue::FoodPropertiesBuilder(builder));
                }
                _ => {}
            }
            if let Some(value) = updated {
                self.record_builder(&value);
                self.propagate_builder(state, &value);
                if returns_value {
                    state.push(value);
                }
                return Ok(());
            }
        }

        if returns_value {
            state.push(AbstractValue::Unknown);
        }
        Ok(())
    }

    fn execute_invokedynamic(
        &mut self,
        state: &mut AbstractState,
        offset: usize,
        index: u16,
    ) -> Result<(), ExtractorError> {
        let reference = self.class.resolve_invoke_dynamic(index)?;
        let (argument_count, _) = parse_method_descriptor(&reference.descriptor)
            .ok_or(ExtractorError::Malformed("bad invokedynamic descriptor"))?;
        if state.stack.len() < argument_count {
            return Err(ExtractorError::StackUnderflow { offset });
        }
        state.stack.truncate(state.stack.len() - argument_count);
        if let Some(implementation) = reference.lambda_implementation {
            state.push(AbstractValue::Lambda { implementation });
        } else {
            self.analysis.unresolved_dynamic_calls += 1;
            state.push(AbstractValue::Unknown);
        }
        Ok(())
    }

    fn interpret(mut self) -> Result<MethodAnalysis, ExtractorError> {
        let code = &self.method.code;
        let mut worklist = VecDeque::new();
        worklist.push_back((0usize, AbstractState::new()));
        let mut visits: HashMap<usize, u8> = HashMap::new();

        while let Some((pc, mut state)) = worklist.pop_front() {
            if pc >= code.len() {
                continue;
            }
            let visit_count = visits.entry(pc).or_insert(0);
            if *visit_count >= 4 {
                continue;
            }
            *visit_count += 1;
            if self.steps >= self.budget.max_instructions_per_method {
                return Err(ExtractorError::BudgetExceeded {
                    resource: "instructions",
                    limit: self.budget.max_instructions_per_method,
                });
            }
            self.steps += 1;

            let instruction = decode_instruction(code, pc)?;
            let width = instruction_width(&instruction);
            // `getstatic` carries the enum constant a builder call consumes
            // (`PushReaction.BLOCK`); remember it so `mutate_block_builder` can
            // read the declared value instead of guessing at the call name.
            if code[pc] == 0xB2 {
                let index = operand_u2(code, pc)?;
                self.last_static_field = self.fields.resolve(index);
            }
            let next_pc = pc
                .checked_add(width)
                .ok_or(ExtractorError::Malformed("pc overflow"))?;
            match instruction {
                RawInstruction::ConstInt { value, .. } => state.push(match value {
                    0 => AbstractValue::Bool(false),
                    1 => AbstractValue::Bool(true),
                    _ => AbstractValue::Int(value),
                }),
                RawInstruction::ConstFloat(value) => state.push(AbstractValue::Float(value)),
                RawInstruction::Ldc { index, .. } => {
                    let value = match self.class.resolve_ldc_constant(index)? {
                        LdcConst::Int(value) => AbstractValue::Int(value),
                        LdcConst::Float(value) => AbstractValue::Float(value),
                        LdcConst::Str(value) => AbstractValue::Str(value),
                    };
                    state.push(value);
                }
                RawInstruction::Load { slot, .. } => {
                    if slot >= usize::from(self.method.max_locals) {
                        return Err(ExtractorError::Malformed("local load out of bounds"));
                    }
                    let value = state
                        .locals
                        .get(&slot)
                        .cloned()
                        .unwrap_or(AbstractValue::Unknown);
                    state.push(value);
                }
                RawInstruction::Store { slot, .. } => {
                    if slot >= usize::from(self.method.max_locals) {
                        return Err(ExtractorError::Malformed("local store out of bounds"));
                    }
                    let value = state.pop(pc)?;
                    state.locals.insert(slot, value);
                }
                RawInstruction::Pop => {
                    state.pop(pc)?;
                }
                RawInstruction::Pop2 => {
                    state.pop(pc)?;
                    if !state.stack.is_empty() {
                        state.pop(pc)?;
                    }
                }
                RawInstruction::Dup => {
                    let value = state
                        .stack
                        .last()
                        .cloned()
                        .ok_or(ExtractorError::StackUnderflow { offset: pc })?;
                    state.push(value);
                }
                RawInstruction::DupX1 => {
                    if state.stack.len() < 2 {
                        return Err(ExtractorError::StackUnderflow { offset: pc });
                    }
                    let top = state.stack[state.stack.len() - 1].clone();
                    state.stack.insert(state.stack.len() - 2, top);
                }
                RawInstruction::DupX2 => {
                    if state.stack.len() < 3 {
                        return Err(ExtractorError::StackUnderflow { offset: pc });
                    }
                    let top = state.stack[state.stack.len() - 1].clone();
                    state.stack.insert(state.stack.len() - 3, top);
                }
                RawInstruction::Swap => {
                    if state.stack.len() < 2 {
                        return Err(ExtractorError::StackUnderflow { offset: pc });
                    }
                    let len = state.stack.len();
                    state.stack.swap(len - 1, len - 2);
                }
                RawInstruction::I2F => {
                    let value = state.pop(pc)?;
                    state.push(match value {
                        AbstractValue::Int(value) => AbstractValue::Float(value as f32),
                        AbstractValue::Bool(value) => {
                            AbstractValue::Float(if value { 1.0 } else { 0.0 })
                        }
                        _ => AbstractValue::Unknown,
                    });
                }
                RawInstruction::F2I => {
                    let value = state.pop(pc)?;
                    state.push(match value {
                        AbstractValue::Float(value) => AbstractValue::Int(value as i32),
                        _ => AbstractValue::Unknown,
                    });
                }
                RawInstruction::New(index) => {
                    let class_name = self.class.resolve_class_name(index)?;
                    state.push(self.new_object(class_name));
                }
                RawInstruction::Invoke { kind, index } => {
                    self.execute_invoke(&mut state, pc, kind, index)?;
                }
                RawInstruction::InvokeDynamic { index } => {
                    self.execute_invokedynamic(&mut state, pc, index)?;
                }
                RawInstruction::Branch {
                    target,
                    pops,
                    unconditional,
                    ..
                } => {
                    for _ in 0..pops {
                        state.pop(pc)?;
                    }
                    let target = branch_target(pc, target)?;
                    if target >= code.len() {
                        return Err(ExtractorError::Malformed("branch target outside code"));
                    }
                    if !unconditional && next_pc < code.len() {
                        worklist.push_back((next_pc, state.clone()));
                    }
                    worklist.push_back((target, state));
                    continue;
                }
                RawInstruction::Switch { default, targets } => {
                    state.pop(pc)?;
                    for target in targets.into_iter().chain(std::iter::once(default)) {
                        let target = branch_target(pc, target)?;
                        if target >= code.len() {
                            return Err(ExtractorError::Malformed("switch target outside code"));
                        }
                        worklist.push_back((target, state.clone()));
                    }
                    continue;
                }
                RawInstruction::Return => continue,
                RawInstruction::Unknown { pops, pushes, .. } => {
                    for _ in 0..pops {
                        state.pop(pc)?;
                    }
                    for _ in 0..pushes {
                        state.push(AbstractValue::Unknown);
                    }
                }
            }
            if next_pc < code.len() {
                worklist.push_back((next_pc, state));
            }
        }

        Ok(self.analysis)
    }
}

fn builder_id(value: &AbstractValue) -> Option<u32> {
    match value {
        AbstractValue::BlockPropertiesBuilder(builder) => Some(builder.id),
        AbstractValue::ItemPropertiesBuilder(builder) => Some(builder.id),
        AbstractValue::FoodPropertiesBuilder(builder) => Some(builder.id),
        _ => None,
    }
}

fn same_builder_kind(a: &AbstractValue, b: &AbstractValue) -> bool {
    matches!(
        (a, b),
        (
            AbstractValue::BlockPropertiesBuilder(_),
            AbstractValue::BlockPropertiesBuilder(_)
        ) | (
            AbstractValue::ItemPropertiesBuilder(_),
            AbstractValue::ItemPropertiesBuilder(_)
        ) | (
            AbstractValue::FoodPropertiesBuilder(_),
            AbstractValue::FoodPropertiesBuilder(_)
        )
    )
}

/// Record the block class a properties builder was handed to. The class is the
/// fact a behaviour profile transports when it needs to know what a block *is*
/// without matching its registration id.
fn stamp_block_class(value: &mut AbstractValue, class_name: &str) {
    if let AbstractValue::BlockPropertiesBuilder(builder) = value {
        builder.block_class = Some(class_name.to_string());
    }
}

fn as_i32(value: &AbstractValue) -> Option<i32> {
    match value {
        AbstractValue::Int(value) => Some(*value),
        AbstractValue::Bool(value) => Some(i32::from(*value)),
        AbstractValue::Float(value) if value.fract() == 0.0 => Some(*value as i32),
        _ => None,
    }
}

fn as_f32(value: &AbstractValue) -> Option<f32> {
    match value {
        AbstractValue::Float(value) => Some(*value),
        AbstractValue::Int(value) => Some(*value as f32),
        AbstractValue::Bool(value) => Some(if *value { 1.0 } else { 0.0 }),
        _ => None,
    }
}

fn is_block_properties_owner(owner: &str) -> bool {
    owner.ends_with("BlockBehaviour$Properties")
        || owner.ends_with("AbstractBlock$Settings")
        || owner.ends_with("BlockSettings")
        || owner.ends_with("FabricBlockSettings")
        || owner.ends_with("class_4970$class_2251")
}

fn is_item_properties_owner(owner: &str) -> bool {
    owner.ends_with("Item$Properties")
        || owner.ends_with("Item$Settings")
        || owner.ends_with("class_1792$class_1793")
}

fn is_food_builder_owner(owner: &str) -> bool {
    owner.ends_with("FoodProperties$Builder")
        || owner.ends_with("FoodComponent$Builder")
        || owner.ends_with("class_4174$class_4175")
}

fn is_resource_location_owner(owner: &str) -> bool {
    owner.ends_with("Identifier")
        || owner.ends_with("ResourceLocation")
        || owner.ends_with("class_2960")
}

fn is_resource_factory(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "of" | "parse" | "trybuild" | "fromnamespaceandpath" | "method_60654" | "method_12829"
    )
}

fn resource_id_from_args(args: &[AbstractValue]) -> Option<String> {
    if args.len() == 1 {
        return match &args[0] {
            AbstractValue::Str(value) if is_registration_name(value) => Some(value.clone()),
            AbstractValue::ResourceId(value) => Some(value.clone()),
            _ => None,
        };
    }
    if args.len() == 2 {
        if let (AbstractValue::Str(namespace), AbstractValue::Str(path)) = (&args[0], &args[1]) {
            if is_registration_name(namespace) && is_registration_name(path) {
                return Some(format!("{namespace}:{path}"));
            }
        }
    }
    None
}

fn is_registration_name(candidate: &str) -> bool {
    !candidate.is_empty()
        && candidate.len() <= 128
        && candidate.bytes().all(|byte| {
            byte.is_ascii_lowercase()
                || byte.is_ascii_digit()
                || matches!(byte, b'_' | b'-' | b'.' | b'/' | b':')
        })
        && candidate.bytes().any(|byte| byte.is_ascii_lowercase())
}

/// Minimal constant-pool view: `Utf8`, `Class`, `NameAndType` and `Fieldref`.
///
/// The shared JVMS §4 parser ([`parse_class_methods`]) deliberately exposes only
/// methods and constant-*value* resolution, so the enum-constant operands a
/// builder call consumes (`PushReaction.BLOCK`, `Capabilities.ItemHandler.BLOCK`)
/// have no reader. This view is bounded to the pool entries a field reference
/// needs and fails closed (returns `None`) on any malformed or unknown tag, so a
/// class the extractor cannot read yields no facts instead of wrong ones.
#[derive(Debug, Default)]
struct FieldRefTable {
    utf8: Vec<Option<String>>,
    class: Vec<Option<u16>>,
    name_and_type: Vec<Option<(u16, u16)>>,
    field: Vec<Option<(u16, u16)>>,
}

impl FieldRefTable {
    fn parse(class_bytes: &[u8]) -> Option<Self> {
        match class_bytes.get(0..4)? {
            [0xCA, 0xFE, 0xBA, 0xBE] => {}
            _ => return None,
        }
        let count = usize::from(grow_u2(class_bytes, 8)?);
        let mut table = Self {
            utf8: vec![None],
            class: vec![None],
            name_and_type: vec![None],
            field: vec![None],
        };
        let mut pos = 10usize;
        let mut index = 1usize;
        while index < count {
            let tag = *class_bytes.get(pos)?;
            pos += 1;
            // Every entry occupies exactly one table slot; `Long`/`Double`
            // occupy two, which the `index` bump in that arm accounts for.
            table.push_slot();
            match tag {
                1 => {
                    let len = usize::from(grow_u2(class_bytes, pos)?);
                    pos += 2;
                    let text = std::str::from_utf8(class_bytes.get(pos..pos + len)?)
                        .ok()
                        .map(str::to_string);
                    pos += len;
                    table.utf8[index] = text;
                }
                3 | 4 | 9 | 10 | 11 | 12 | 17 | 18 => {
                    let (first, second) =
                        (grow_u2(class_bytes, pos)?, grow_u2(class_bytes, pos + 2)?);
                    pos += 4;
                    match tag {
                        9 => table.field[index] = Some((first, second)),
                        12 => table.name_and_type[index] = Some((first, second)),
                        _ => {}
                    }
                }
                5 | 6 => {
                    pos += 8;
                    table.push_slot();
                    index += 1;
                }
                7 => {
                    table.class[index] = Some(grow_u2(class_bytes, pos)?);
                    pos += 2;
                }
                8 | 16 | 19 | 20 => pos += 2,
                15 => pos += 3,
                _ => return None,
            }
            index += 1;
        }
        Some(table)
    }

    fn push_slot(&mut self) {
        self.utf8.push(None);
        self.class.push(None);
        self.name_and_type.push(None);
        self.field.push(None);
    }

    /// Resolve one `Fieldref` index to `(owner class, field name)`.
    fn resolve(&self, index: u16) -> Option<(String, String)> {
        let (class_index, nat_index) = (*self.field.get(usize::from(index))?)?;
        let owner = self.class_name(class_index)?;
        let (name_index, _) = (*self.name_and_type.get(usize::from(nat_index))?)?;
        let name = self.utf8.get(usize::from(name_index))?.clone()?;
        Some((owner, name))
    }

    /// Resolve one `Class` index to its internal name.
    fn class_name(&self, index: u16) -> Option<String> {
        let utf8_index = (*self.class.get(usize::from(index))?)?;
        self.utf8.get(usize::from(utf8_index))?.clone()
    }

    /// Every class name the pool references, in pool order.
    fn class_names(&self) -> Vec<String> {
        let mut names = Vec::new();
        for (index, entry) in self.class.iter().enumerate() {
            if entry.is_none() {
                continue;
            }
            let Ok(index) = u16::try_from(index) else {
                break;
            };
            if let Some(name) = self.class_name(index) {
                names.push(name);
            }
        }
        names
    }
}

/// Bounded big-endian `u2` read for the constant-pool walk.
fn grow_u2(bytes: &[u8], pos: usize) -> Option<u16> {
    Some(u16::from_be_bytes([*bytes.get(pos)?, *bytes.get(pos + 1)?]))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum InvokeKind {
    Virtual,
    Special,
    Static,
    Interface,
}

#[derive(Clone, Debug)]
enum RawInstruction {
    ConstInt {
        value: i32,
        width: usize,
    },
    ConstFloat(f32),
    Ldc {
        index: u16,
        width: usize,
    },
    Load {
        slot: usize,
        width: usize,
    },
    Store {
        slot: usize,
        width: usize,
    },
    Pop,
    Pop2,
    Dup,
    DupX1,
    DupX2,
    Swap,
    I2F,
    F2I,
    New(u16),
    Invoke {
        kind: InvokeKind,
        index: u16,
    },
    InvokeDynamic {
        index: u16,
    },
    Branch {
        target: i32,
        pops: usize,
        unconditional: bool,
        width: usize,
    },
    Switch {
        default: i32,
        targets: Vec<i32>,
    },
    Return,
    Unknown {
        width: usize,
        pops: usize,
        pushes: usize,
    },
}

fn instruction_width(instruction: &RawInstruction) -> usize {
    match instruction {
        RawInstruction::ConstInt { width, .. }
        | RawInstruction::Ldc { width, .. }
        | RawInstruction::Load { width, .. }
        | RawInstruction::Store { width, .. } => *width,
        RawInstruction::Invoke {
            kind: InvokeKind::Interface,
            ..
        }
        | RawInstruction::InvokeDynamic { .. } => 5,
        RawInstruction::Invoke { .. } | RawInstruction::New(_) => 3,
        RawInstruction::Unknown { width, .. } => *width,
        RawInstruction::Branch { width, .. } => *width,
        RawInstruction::Switch { .. } => 0,
        _ => 1,
    }
}

fn operand_u1(code: &[u8], offset: usize, index: usize) -> Result<u8, ExtractorError> {
    code.get(offset + 1 + index)
        .copied()
        .ok_or(ExtractorError::TruncatedInstruction { offset })
}

fn operand_u2(code: &[u8], offset: usize) -> Result<u16, ExtractorError> {
    let hi = operand_u1(code, offset, 0)?;
    let lo = operand_u1(code, offset, 1)?;
    Ok(u16::from_be_bytes([hi, lo]))
}

fn operand_i2(code: &[u8], offset: usize) -> Result<i16, ExtractorError> {
    Ok(operand_u2(code, offset)? as i16)
}

fn be_i4(bytes: &[u8]) -> i32 {
    i32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
}

fn decode_instruction(code: &[u8], offset: usize) -> Result<RawInstruction, ExtractorError> {
    let opcode = code[offset];
    let indexed_load_store = |slot: usize, load: bool, width: usize| {
        if load {
            RawInstruction::Load { slot, width }
        } else {
            RawInstruction::Store { slot, width }
        }
    };
    Ok(match opcode {
        0x01 => RawInstruction::Unknown {
            width: 1,
            pops: 0,
            pushes: 1,
        },
        0x02..=0x08 => RawInstruction::ConstInt {
            value: i32::from(opcode) - 3,
            width: 1,
        },
        0x09..=0x0A => RawInstruction::Unknown {
            width: 1,
            pops: 0,
            pushes: 1,
        },
        0x0B..=0x0D => RawInstruction::ConstFloat(f32::from(opcode - 0x0B)),
        0x0E..=0x0F => RawInstruction::Unknown {
            width: 1,
            pops: 0,
            pushes: 1,
        },
        0x10 => RawInstruction::ConstInt {
            value: i32::from(operand_u1(code, offset, 0)? as i8),
            width: 2,
        },
        0x11 => RawInstruction::ConstInt {
            value: i32::from(operand_i2(code, offset)?),
            width: 3,
        },
        0x12 => RawInstruction::Ldc {
            index: u16::from(operand_u1(code, offset, 0)?),
            width: 2,
        },
        0x13 => RawInstruction::Ldc {
            index: operand_u2(code, offset)?,
            width: 3,
        },
        0x14 => RawInstruction::Unknown {
            width: 3,
            pops: 0,
            pushes: 1,
        },
        0x15..=0x19 => indexed_load_store(usize::from(operand_u1(code, offset, 0)?), true, 2),
        0x1A..=0x1D => RawInstruction::Load {
            slot: usize::from(opcode) - 0x1A,
            width: 1,
        },
        0x1E..=0x21 => RawInstruction::Load {
            slot: usize::from(opcode) - 0x1E,
            width: 1,
        },
        0x22..=0x25 => RawInstruction::Load {
            slot: usize::from(opcode) - 0x22,
            width: 1,
        },
        0x26..=0x29 => RawInstruction::Load {
            slot: usize::from(opcode) - 0x26,
            width: 1,
        },
        0x2A..=0x2D => RawInstruction::Load {
            slot: usize::from(opcode) - 0x2A,
            width: 1,
        },
        0x36..=0x3A => indexed_load_store(usize::from(operand_u1(code, offset, 0)?), false, 2),
        0x3B..=0x3E => RawInstruction::Store {
            slot: usize::from(opcode) - 0x3B,
            width: 1,
        },
        0x3F..=0x42 => RawInstruction::Store {
            slot: usize::from(opcode) - 0x3F,
            width: 1,
        },
        0x43..=0x46 => RawInstruction::Store {
            slot: usize::from(opcode) - 0x43,
            width: 1,
        },
        0x47..=0x4A => RawInstruction::Store {
            slot: usize::from(opcode) - 0x47,
            width: 1,
        },
        0x4B..=0x4E => RawInstruction::Store {
            slot: usize::from(opcode) - 0x4B,
            width: 1,
        },
        0x57 => RawInstruction::Pop,
        0x58 => RawInstruction::Pop2,
        0x59 => RawInstruction::Dup,
        0x5A => RawInstruction::DupX1,
        0x5B => RawInstruction::DupX2,
        0x5F => RawInstruction::Swap,
        0x86 => RawInstruction::I2F,
        0x8B => RawInstruction::F2I,
        0x99..=0x9E => RawInstruction::Branch {
            target: i32::from(operand_i2(code, offset)?),
            pops: 1,
            unconditional: false,
            width: 3,
        },
        0x9F..=0xA6 => RawInstruction::Branch {
            target: i32::from(operand_i2(code, offset)?),
            pops: 2,
            unconditional: false,
            width: 3,
        },
        0xA7 => RawInstruction::Branch {
            target: i32::from(operand_i2(code, offset)?),
            pops: 0,
            unconditional: true,
            width: 3,
        },
        0xA8 => RawInstruction::Unknown {
            width: 3,
            pops: 0,
            pushes: 1,
        },
        0xA9 => RawInstruction::Unknown {
            width: 2,
            pops: 0,
            pushes: 0,
        },
        0xAA => return decode_tableswitch(code, offset),
        0xAB => return decode_lookupswitch(code, offset),
        0xAC..=0xB1 => RawInstruction::Return,
        0xB6 => RawInstruction::Invoke {
            kind: InvokeKind::Virtual,
            index: operand_u2(code, offset)?,
        },
        0xB7 => RawInstruction::Invoke {
            kind: InvokeKind::Special,
            index: operand_u2(code, offset)?,
        },
        0xB8 => RawInstruction::Invoke {
            kind: InvokeKind::Static,
            index: operand_u2(code, offset)?,
        },
        0xB9 => {
            ensure_width(code, offset, 5)?;
            RawInstruction::Invoke {
                kind: InvokeKind::Interface,
                index: operand_u2(code, offset)?,
            }
        }
        0xBA => {
            ensure_width(code, offset, 5)?;
            RawInstruction::InvokeDynamic {
                index: operand_u2(code, offset)?,
            }
        }
        0xBB => RawInstruction::New(operand_u2(code, offset)?),
        0xC4 => return decode_wide(code, offset),
        0xC6 | 0xC7 => RawInstruction::Branch {
            target: i32::from(operand_i2(code, offset)?),
            pops: 1,
            unconditional: false,
            width: 3,
        },
        0xC8 | 0xC9 => {
            let bytes = (0..4)
                .map(|i| operand_u1(code, offset, i))
                .collect::<Result<Vec<_>, _>>()?;
            RawInstruction::Branch {
                target: be_i4(&bytes),
                pops: 0,
                unconditional: opcode == 0xC8,
                width: 5,
            }
        }
        0xCA | 0xFE | 0xFF => return Err(ExtractorError::Malformed("reserved opcode")),
        _ => {
            let width = fixed_opcode_width(opcode)
                .ok_or(ExtractorError::Malformed("unknown opcode width"))?;
            ensure_width(code, offset, width)?;
            let (pops, pushes) = generic_stack_effect(opcode);
            RawInstruction::Unknown {
                width,
                pops,
                pushes,
            }
        }
    })
}

fn ensure_width(code: &[u8], offset: usize, width: usize) -> Result<(), ExtractorError> {
    if offset
        .checked_add(width)
        .is_some_and(|end| end <= code.len())
    {
        Ok(())
    } else {
        Err(ExtractorError::TruncatedInstruction { offset })
    }
}

fn decode_tableswitch(code: &[u8], offset: usize) -> Result<RawInstruction, ExtractorError> {
    let padding = (4 - ((offset + 1) % 4)) % 4;
    let base = offset + 1 + padding;
    if base.checked_add(12).is_none_or(|end| end > code.len()) {
        return Err(ExtractorError::TruncatedInstruction { offset });
    }
    let default = be_i4(&code[base..base + 4]);
    let low = be_i4(&code[base + 4..base + 8]);
    let high = be_i4(&code[base + 8..base + 12]);
    let count = high
        .checked_sub(low)
        .and_then(|delta| delta.checked_add(1))
        .filter(|count| *count >= 0 && *count <= 4096)
        .ok_or(ExtractorError::Malformed("bad tableswitch range"))? as usize;
    let targets_start = base + 12;
    let end = targets_start
        .checked_add(count.saturating_mul(4))
        .ok_or(ExtractorError::Malformed("tableswitch length overflow"))?;
    if end > code.len() {
        return Err(ExtractorError::TruncatedInstruction { offset });
    }
    let mut targets = Vec::with_capacity(count);
    for index in 0..count {
        let at = targets_start + index * 4;
        targets.push(be_i4(&code[at..at + 4]));
    }
    Ok(RawInstruction::Switch { default, targets })
}

fn decode_lookupswitch(code: &[u8], offset: usize) -> Result<RawInstruction, ExtractorError> {
    let padding = (4 - ((offset + 1) % 4)) % 4;
    let base = offset + 1 + padding;
    if base.checked_add(8).is_none_or(|end| end > code.len()) {
        return Err(ExtractorError::TruncatedInstruction { offset });
    }
    let default = be_i4(&code[base..base + 4]);
    let pairs = be_i4(&code[base + 4..base + 8]);
    if !(0..=4096).contains(&pairs) {
        return Err(ExtractorError::Malformed("bad lookupswitch pair count"));
    }
    let pairs = pairs as usize;
    let targets_start = base + 8;
    let end = targets_start
        .checked_add(pairs.saturating_mul(8))
        .ok_or(ExtractorError::Malformed("lookupswitch length overflow"))?;
    if end > code.len() {
        return Err(ExtractorError::TruncatedInstruction { offset });
    }
    let mut targets = Vec::with_capacity(pairs);
    for index in 0..pairs {
        let at = targets_start + index * 8 + 4;
        targets.push(be_i4(&code[at..at + 4]));
    }
    Ok(RawInstruction::Switch { default, targets })
}

fn decode_wide(code: &[u8], offset: usize) -> Result<RawInstruction, ExtractorError> {
    let widened = operand_u1(code, offset, 0)?;
    let width = if widened == 0x84 { 6 } else { 4 };
    ensure_width(code, offset, width)?;
    Ok(RawInstruction::Unknown {
        width,
        pops: usize::from(matches!(widened, 0x36..=0x3A)),
        pushes: usize::from(matches!(widened, 0x15..=0x19)),
    })
}

fn fixed_opcode_width(opcode: u8) -> Option<usize> {
    Some(match opcode {
        0x00..=0x0F
        | 0x1A..=0x35
        | 0x3B..=0x56
        | 0x57..=0x83
        | 0x85..=0x98
        | 0xAC..=0xB1
        | 0xBE..=0xBF
        | 0xC2..=0xC3 => 1,
        0x10 | 0x12 | 0x15..=0x19 | 0x36..=0x3A | 0xA9 => 2,
        0x11
        | 0x13..=0x14
        | 0x84
        | 0x99..=0xA8
        | 0xB2..=0xB8
        | 0xBB..=0xBD
        | 0xC0..=0xC1
        | 0xC6..=0xC7 => 3,
        0xB9..=0xBA | 0xC8..=0xC9 => 5,
        0xC5 => 4,
        _ => return None,
    })
}

fn generic_stack_effect(opcode: u8) -> (usize, usize) {
    match opcode {
        0x2E..=0x35 => (2, 1),
        0x4F..=0x56 => (3, 0),
        0x60..=0x73 | 0x78..=0x83 | 0x94..=0x98 => (2, 1),
        0x74..=0x77 | 0x85..=0x93 | 0xBE | 0xC1 => (1, 1),
        0xB2 => (0, 1),
        0xB3 | 0xC2 | 0xC3 => (1, 0),
        0xB4 | 0xBC | 0xBD => (1, 1),
        0xB5 => (2, 0),
        0xC0 => (0, 0),
        _ => (0, 0),
    }
}

fn branch_target(offset: usize, relative: i32) -> Result<usize, ExtractorError> {
    let target = if relative.is_negative() {
        offset.checked_sub(relative.unsigned_abs() as usize)
    } else {
        offset.checked_add(relative as usize)
    };
    target.ok_or(ExtractorError::Malformed("branch target overflow"))
}

fn parse_method_descriptor(descriptor: &str) -> Option<(usize, bool)> {
    let bytes = descriptor.as_bytes();
    if bytes.first() != Some(&b'(') {
        return None;
    }
    let mut pos = 1;
    let mut count = 0usize;
    while *bytes.get(pos)? != b')' {
        pos = skip_field_type(bytes, pos)?;
        count = count.checked_add(1)?;
    }
    pos = pos.checked_add(1)?;
    if pos >= bytes.len() {
        return None;
    }
    let returns_value = if bytes[pos] == b'V' {
        pos = pos.checked_add(1)?;
        false
    } else {
        pos = skip_field_type(bytes, pos)?;
        true
    };
    if pos == bytes.len() {
        Some((count, returns_value))
    } else {
        None
    }
}

fn skip_field_type(bytes: &[u8], mut pos: usize) -> Option<usize> {
    while *bytes.get(pos)? == b'[' {
        pos = pos.checked_add(1)?;
    }
    match *bytes.get(pos)? {
        b'B' | b'C' | b'D' | b'F' | b'I' | b'J' | b'S' | b'Z' => pos.checked_add(1),
        b'L' => {
            let end = bytes[pos..].iter().position(|byte| *byte == b';')? + pos;
            end.checked_add(1)
        }
        _ => None,
    }
}

fn constant_int_return(class: &ParsedClassMethods, method: &ParsedMethod) -> Option<i32> {
    let mut pc = 0usize;
    let mut value = None;
    let mut push_constant = |constant: i32| {
        if value.replace(constant).is_some() {
            return None;
        }
        Some(())
    };
    while pc < method.code.len() {
        let opcode = method.code[pc];
        match opcode {
            0x02..=0x08 => {
                push_constant(i32::from(opcode) - 3)?;
                pc += 1;
            }
            0x10 => {
                push_constant(i32::from(*method.code.get(pc + 1)? as i8))?;
                pc += 2;
            }
            0x11 => {
                let hi = *method.code.get(pc + 1)?;
                let lo = *method.code.get(pc + 2)?;
                push_constant(i32::from(i16::from_be_bytes([hi, lo])))?;
                pc += 3;
            }
            0x12 => {
                let index = u16::from(*method.code.get(pc + 1)?);
                match class.resolve_ldc_constant(index).ok()? {
                    LdcConst::Int(constant) => push_constant(constant)?,
                    _ => return None,
                }
                pc += 2;
            }
            0x13 => {
                let hi = *method.code.get(pc + 1)?;
                let lo = *method.code.get(pc + 2)?;
                let index = u16::from_be_bytes([hi, lo]);
                match class.resolve_ldc_constant(index).ok()? {
                    LdcConst::Int(constant) => push_constant(constant)?,
                    _ => return None,
                }
                pc += 3;
            }
            0xAC => {
                return if pc + 1 == method.code.len() {
                    value
                } else {
                    None
                };
            }
            _ => return None,
        }
    }
    None
}

fn finalize_method_records(
    class_name: &str,
    method_name: &str,
    analysis: MethodAnalysis,
) -> (
    Vec<BlockPropertyRecord>,
    Vec<ItemPropertyRecord>,
    Vec<(String, LambdaImplementation)>,
) {
    // Positional fallback is only a compatibility path for registrations
    // whose operand identity could not be recovered. Remove every name already
    // bound to a builder operand first — reusing such a name for an unrelated
    // unbound builder would recreate the ordinal mismatch this pass exists to
    // eliminate.
    let identity_bound: BTreeSet<&String> = analysis.registrations_by_builder.values().collect();
    let mut positional: VecDeque<&String> = analysis
        .registration_names
        .iter()
        .filter(|name| !identity_bound.contains(name))
        .collect();
    let mut blocks = Vec::new();
    let mut items = Vec::new();
    for (id, final_builder) in &analysis.final_builders {
        if analysis.consumed_builders.contains(id)
            && !analysis.registrations_by_builder.contains_key(id)
        {
            continue;
        }
        match final_builder {
            FinalBuilder::Block(builder) if builder.touched => {
                let registration_name = analysis
                    .registrations_by_builder
                    .get(id)
                    .cloned()
                    .or_else(|| positional.pop_front().cloned());
                let key = registration_name
                    .clone()
                    .unwrap_or_else(|| format!("{class_name}#{method_name}#block:{id}"));
                blocks.push(BlockPropertyRecord {
                    key,
                    registration_name,
                    source_method: method_name.to_string(),
                    block_class: builder.block_class.clone(),
                    properties: builder.properties.clone(),
                });
            }
            FinalBuilder::Item(builder) if builder.touched => {
                let registration_name = analysis
                    .registrations_by_builder
                    .get(id)
                    .cloned()
                    .or_else(|| positional.pop_front().cloned());
                let key = registration_name
                    .clone()
                    .unwrap_or_else(|| format!("{class_name}#{method_name}#item:{id}"));
                items.push(ItemPropertyRecord {
                    key,
                    registration_name,
                    source_method: method_name.to_string(),
                    properties: builder.properties.clone(),
                });
            }
            _ => {}
        }
    }
    (blocks, items, analysis.lambda_registrations)
}

/// Extract block/item property builder chains from one `.class` byte buffer.
pub fn extract_class_properties(
    class_bytes: &[u8],
    budget: &ExtractionBudget,
) -> Result<ClassPropertyReport, ExtractorError> {
    let class = parse_class_methods(class_bytes)?;
    let fields = FieldRefTable::parse(class_bytes)
        .ok_or(ExtractorError::Malformed("unreadable constant pool"))?;
    if class.methods.len() > budget.max_methods_per_class {
        return Err(ExtractorError::BudgetExceeded {
            resource: "methods",
            limit: budget.max_methods_per_class,
        });
    }

    let mut blocks = Vec::new();
    let mut items = Vec::new();
    let mut stats = ExtractionStats {
        classes_scanned: 1,
        ..ExtractionStats::default()
    };
    let mut lambda_registrations = Vec::new();
    for method in &class.methods {
        let analysis = MethodInterpreter::new(&class, method, budget, &fields).interpret()?;
        stats.methods_analyzed += 1;
        stats.unresolved_dynamic_calls += analysis.unresolved_dynamic_calls;
        let (method_blocks, method_items, method_lambdas) =
            finalize_method_records(&class.class_name, &method.name, analysis);
        blocks.extend(method_blocks);
        items.extend(method_items);
        lambda_registrations.extend(method_lambdas);
    }

    // DeferredRegister/DeferredHolder supplier binding. The supplier body is
    // a synthetic lambda method in the same class; use the exact lambda
    // implementation identity captured at the register call site instead of
    // guessing by ordinal position.
    for (registration, implementation) in lambda_registrations {
        let bind =
            |record_method: &str, key: &mut String, registration_name: &mut Option<String>| {
                if record_method == implementation.name {
                    *registration_name = Some(registration.clone());
                    *key = registration.clone();
                }
            };
        for record in &mut blocks {
            bind(
                &record.source_method,
                &mut record.key,
                &mut record.registration_name,
            );
        }
        for record in &mut items {
            bind(
                &record.source_method,
                &mut record.key,
                &mut record.registration_name,
            );
        }
    }
    stats.blocks_extracted = blocks.len();
    stats.items_extracted = items.len();
    Ok(ClassPropertyReport {
        class_name: class.class_name,
        blocks,
        items,
        stats,
    })
}

/// Extract block/item property builder chains from every `.class` member of
/// one in-memory JAR/ZIP archive. Members are decompressed and verified in
/// memory; nothing is written to disk.
pub fn extract_jar_properties(
    jar_bytes: &[u8],
    budget: &ExtractionBudget,
) -> Result<JarPropertyReport, ExtractorError> {
    let input_size = jar_bytes.len() as u64;
    if input_size > budget.max_archive_bytes {
        return Err(ExtractorError::ArchiveTooLarge {
            size: input_size,
            max: budget.max_archive_bytes,
        });
    }
    let entries = zip_member_list(jar_bytes, "property extraction JAR")
        .map_err(|error| ExtractorError::Zip(error.reason().to_string()))?;
    let class_entries: Vec<_> = entries
        .iter()
        .filter(|entry| entry.name.ends_with(".class") && entry.name != "module-info.class")
        .collect();
    if class_entries.len() > budget.max_classes {
        return Err(ExtractorError::BudgetExceeded {
            resource: "classes",
            limit: budget.max_classes,
        });
    }

    let mut classes = Vec::new();
    let mut stats = ExtractionStats::default();
    let mut decompressed_bytes = 0u64;
    for entry in class_entries {
        let bytes = read_zip_member(jar_bytes, entry, "property extraction JAR")
            .map_err(|error| ExtractorError::Zip(error.reason().to_string()))?;
        decompressed_bytes = decompressed_bytes.saturating_add(bytes.len() as u64);
        if decompressed_bytes > budget.max_archive_bytes {
            return Err(ExtractorError::ArchiveTooLarge {
                size: decompressed_bytes,
                max: budget.max_archive_bytes,
            });
        }
        let report = extract_class_properties(&bytes, budget)?;
        stats.merge(&report.stats);
        classes.push(report);
    }
    Ok(JarPropertyReport { classes, stats })
}

/// Tolerant variant of [`extract_jar_properties`] for production JAR
/// ingestion: archive-level bounds still fail closed (oversize input,
/// corrupt zip, member-count or cumulative-decompressed-byte budget), but
/// a `.class` member whose structure or bytecode the bounded interpreter
/// cannot handle is recorded in [`JarPropertyScan::rejected`] instead of
/// discarding every other class's properties. Per-class budget overruns
/// (methods/instructions) reject only that class; the archive-wide
/// `max_classes`/`max_archive_bytes` bounds remain hard errors.
pub fn extract_jar_properties_tolerant(
    jar_bytes: &[u8],
    budget: &ExtractionBudget,
) -> Result<JarPropertyScan, ExtractorError> {
    let input_size = jar_bytes.len() as u64;
    if input_size > budget.max_archive_bytes {
        return Err(ExtractorError::ArchiveTooLarge {
            size: input_size,
            max: budget.max_archive_bytes,
        });
    }
    let entries = zip_member_list(jar_bytes, "property extraction JAR")
        .map_err(|error| ExtractorError::Zip(error.reason().to_string()))?;
    let class_entries: Vec<_> = entries
        .iter()
        .filter(|entry| entry.name.ends_with(".class") && entry.name != "module-info.class")
        .collect();
    if class_entries.len() > budget.max_classes {
        return Err(ExtractorError::BudgetExceeded {
            resource: "classes",
            limit: budget.max_classes,
        });
    }

    let mut classes = Vec::new();
    let mut stats = ExtractionStats::default();
    let mut rejected = Vec::new();
    let mut rejected_total = 0usize;
    let mut decompressed_bytes = 0u64;
    for entry in class_entries {
        let bytes = read_zip_member(jar_bytes, entry, "property extraction JAR")
            .map_err(|error| ExtractorError::Zip(error.reason().to_string()))?;
        decompressed_bytes = decompressed_bytes.saturating_add(bytes.len() as u64);
        if decompressed_bytes > budget.max_archive_bytes {
            return Err(ExtractorError::ArchiveTooLarge {
                size: decompressed_bytes,
                max: budget.max_archive_bytes,
            });
        }
        match extract_class_properties(&bytes, budget) {
            Ok(report) => {
                stats.merge(&report.stats);
                classes.push(report);
            }
            Err(error) => {
                rejected_total += 1;
                if rejected.len() < MAX_JAR_PROPERTY_REJECTIONS {
                    rejected.push((entry.name.clone(), error.to_string()));
                }
            }
        }
    }
    Ok(JarPropertyScan {
        classes,
        stats,
        rejected,
        rejected_total,
    })
}

// ---------------------------------------------------------------------------
// Registration-call / class-fact pass
// ---------------------------------------------------------------------------

/// Registration calls and enum-constant operands one method performed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MethodFactRecord {
    /// Method whose bytecode produced the facts.
    pub method: String,
    /// Registration ids visible in a `register...` call in this method.
    pub registrations: Vec<String>,
    /// `pushReaction(PushReaction.X)` values this method declared.
    pub push_reactions: Vec<BlockPushReaction>,
    /// Capability ports this method wired up (`RegisterCapabilitiesEvent`).
    pub ports: Vec<PortSpec>,
    /// Capability registrations whose face constant was not a `BlockFace`
    /// (vanilla spells them `BLOCK`/`SIDED`): counted, never guessed.
    pub unresolved_face_constants: usize,
}

/// Class-level facts one `.class` member established.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ClassFactReport {
    /// JVM internal class name.
    pub class_name: String,
    /// Per-method registration/enum facts.
    pub methods: Vec<MethodFactRecord>,
    /// Short names of recipe classes this class references.
    pub recipe_classes: Vec<String>,
    /// Short names of block-entity classes this class references.
    pub block_entity_classes: Vec<String>,
}

/// Extract registration-call and class facts from one `.class` byte buffer.
///
/// This is the pass that answers "what did the mod *register*", which the
/// property builder folder cannot: `DeferredRegister`/`Registry.register`
/// registration strings, `pushReaction(PushReaction.X)`, the capabilities a
/// `RegisterCapabilitiesEvent` listener wires to a block, and the recipe and
/// block-entity classes a block class references. Member recovery is linear over
/// each method's code with no dataflow, so an unsupported instruction only stops
/// that method's scan at that point instead of failing the class.
pub fn extract_class_facts(
    class_bytes: &[u8],
    budget: &ExtractionBudget,
) -> Result<ClassFactReport, ExtractorError> {
    let class = parse_class_methods(class_bytes)?;
    let fields = FieldRefTable::parse(class_bytes)
        .ok_or(ExtractorError::Malformed("unreadable constant pool"))?;
    if class.methods.len() > budget.max_methods_per_class {
        return Err(ExtractorError::BudgetExceeded {
            resource: "methods",
            limit: budget.max_methods_per_class,
        });
    }

    let mut report = ClassFactReport {
        class_name: class.class_name.clone(),
        ..ClassFactReport::default()
    };
    for name in fields.class_names() {
        if name == report.class_name {
            continue;
        }
        let short = name
            .rsplit('/')
            .next()
            .unwrap_or(&name)
            .split('$')
            .next()
            .unwrap_or_default()
            .to_string();
        if short.is_empty() {
            continue;
        }
        if short.ends_with("Recipe") && !report.recipe_classes.contains(&short) {
            report.recipe_classes.push(short);
        } else if short.ends_with("BlockEntity") && !report.block_entity_classes.contains(&short) {
            report.block_entity_classes.push(short);
        }
    }
    report.recipe_classes.sort();
    report.block_entity_classes.sort();

    for method in &class.methods {
        let mut record = MethodFactRecord {
            method: method.name.clone(),
            ..MethodFactRecord::default()
        };
        let code = &method.code;
        let mut pc = 0usize;
        let mut steps = 0usize;
        let mut last_string: Option<String> = None;
        let mut last_field: Option<(String, String)> = None;
        while pc < code.len() {
            if steps >= budget.max_instructions_per_method {
                return Err(ExtractorError::BudgetExceeded {
                    resource: "instructions",
                    limit: budget.max_instructions_per_method,
                });
            }
            steps += 1;
            let Ok(instruction) = decode_instruction(code, pc) else {
                break;
            };
            // A `tableswitch`/`lookupswitch` has no fixed width here; stop this
            // method's linear scan rather than decode its payload as code.
            if matches!(instruction, RawInstruction::Switch { .. }) {
                break;
            }
            let width = instruction_width(&instruction);
            let width = if width == 0 { 1 } else { width };
            match instruction {
                RawInstruction::Ldc { index, .. } => {
                    if let Ok(LdcConst::Str(value)) = class.resolve_ldc_constant(index) {
                        last_string = Some(value);
                    }
                }
                RawInstruction::Invoke { index, .. } => {
                    let Ok((owner, name, _)) = class.resolve_method_reference(index) else {
                        break;
                    };
                    let lower = name.to_ascii_lowercase();
                    if lower.starts_with("register") {
                        if let Some(value) = last_string.take() {
                            if is_registration_name(&value)
                                && !record.registrations.contains(&value)
                            {
                                record.registrations.push(value);
                            }
                        }
                        if owner.ends_with("RegisterCapabilitiesEvent")
                            || owner.contains("Capabilities")
                        {
                            match last_field
                                .as_ref()
                                .and_then(|(owner, _)| capability_from_owner(owner))
                            {
                                Some(capability) => {
                                    let face = last_field
                                        .as_ref()
                                        .and_then(|(_, name)| BlockFace::parse(name))
                                        .unwrap_or(BlockFace::All);
                                    if face == BlockFace::All
                                        && last_field.as_ref().is_some_and(|(_, name)| {
                                            BlockFace::parse(name).is_none()
                                        })
                                    {
                                        record.unresolved_face_constants += 1;
                                    }
                                    let port = PortSpec {
                                        face,
                                        capability,
                                        provenance: BehaviorProvenance::Bytecode,
                                    };
                                    if !record.ports.contains(&port) {
                                        record.ports.push(port);
                                    }
                                }
                                None => record.unresolved_face_constants += 1,
                            }
                        }
                    }
                    if lower == "pushreaction" {
                        if let Some(reaction) = last_field
                            .as_ref()
                            .filter(|(owner, _)| owner.ends_with("PushReaction"))
                            .and_then(|(_, field)| BlockPushReaction::from_enum_constant(field))
                        {
                            if !record.push_reactions.contains(&reaction) {
                                record.push_reactions.push(reaction);
                            }
                        }
                    }
                }
                _ => {}
            }
            if code[pc] == 0xB2 {
                if let Ok(index) = operand_u2(code, pc) {
                    last_field = fields.resolve(index);
                }
            }
            pc += width;
        }
        if !record.registrations.is_empty()
            || !record.push_reactions.is_empty()
            || !record.ports.is_empty()
        {
            report.methods.push(record);
        }
    }
    Ok(report)
}

/// Capability a `Capabilities.<X>` field owner names, if any.
fn capability_from_owner(owner: &str) -> Option<CapabilityPort> {
    let short = owner.rsplit('/').next().unwrap_or(owner);
    let leaf = short.split('$').nth(1).unwrap_or(short);
    CapabilityPort::parse(leaf)
}

/// Tolerant JAR scan counterpart of [`extract_class_facts`]: per-class failures
/// are counted rather than discarding the archive, the archive-level byte and
/// class bounds stay hard errors.
pub fn extract_jar_class_facts(
    jar_bytes: &[u8],
    budget: &ExtractionBudget,
) -> Result<(Vec<ClassFactReport>, usize), ExtractorError> {
    let input_size = jar_bytes.len() as u64;
    if input_size > budget.max_archive_bytes {
        return Err(ExtractorError::ArchiveTooLarge {
            size: input_size,
            max: budget.max_archive_bytes,
        });
    }
    let entries = zip_member_list(jar_bytes, "class fact extraction JAR")
        .map_err(|error| ExtractorError::Zip(error.reason().to_string()))?;
    let class_entries: Vec<_> = entries
        .iter()
        .filter(|entry| entry.name.ends_with(".class") && entry.name != "module-info.class")
        .collect();
    if class_entries.len() > budget.max_classes {
        return Err(ExtractorError::BudgetExceeded {
            resource: "classes",
            limit: budget.max_classes,
        });
    }
    let mut reports = Vec::new();
    let mut rejected = 0usize;
    let mut decompressed_bytes = 0u64;
    for entry in class_entries {
        let bytes = read_zip_member(jar_bytes, entry, "class fact extraction JAR")
            .map_err(|error| ExtractorError::Zip(error.reason().to_string()))?;
        decompressed_bytes = decompressed_bytes.saturating_add(bytes.len() as u64);
        if decompressed_bytes > budget.max_archive_bytes {
            return Err(ExtractorError::ArchiveTooLarge {
                size: decompressed_bytes,
                max: budget.max_archive_bytes,
            });
        }
        match extract_class_facts(&bytes, budget) {
            Ok(report) => reports.push(report),
            Err(_) => rejected += 1,
        }
    }
    Ok((reports, rejected))
}

/// Join one JAR's property builder records with its registration/class facts
/// into the per-block fact rows [`crate::block_behavior`] consumes.
///
/// The join key is the *declaring method*: a block whose builder was folded in
/// method `registerBlocks` carries the push reaction and capability ports that
/// same method declared, so per-block values are never spread across the class.
/// Blocks and recipe types are returned in deterministic id order, and a fact
/// the bytecode did not establish stays `None` rather than defaulting.
pub fn extract_jar_behavior_facts(
    jar_bytes: &[u8],
    namespace: &str,
    budget: &ExtractionBudget,
) -> Result<JarBehaviorFacts, ExtractorError> {
    let properties = extract_jar_properties_tolerant(jar_bytes, budget)?;
    let (class_facts, rejected_classes) = extract_jar_class_facts(jar_bytes, budget)?;
    let mut methods_by_class: BTreeMap<&str, &[MethodFactRecord]> = BTreeMap::new();
    for report in &class_facts {
        methods_by_class.insert(report.class_name.as_str(), &report.methods);
    }

    let mut blocks: Vec<JarBlockFacts> = Vec::new();
    for class in &properties.classes {
        let method_facts: &[MethodFactRecord] = methods_by_class
            .get(class.class_name.as_str())
            .copied()
            .unwrap_or(&[]);
        let class_recipes = class_facts
            .iter()
            .find(|report| report.class_name == class.class_name)
            .map(|report| report.recipe_classes.clone())
            .unwrap_or_default();
        for record in &class.blocks {
            let Some(registration) = record.registration_name.as_ref() else {
                continue;
            };
            let method = method_facts
                .iter()
                .find(|facts| facts.method == record.source_method);
            let block_id = if registration.contains(':') {
                registration.clone()
            } else {
                format!("{namespace}:{registration}")
            };
            let mut ports = Vec::new();
            if let Some(method) = method {
                for port in &method.ports {
                    if !ports.contains(port) {
                        ports.push(*port);
                    }
                }
            }
            blocks.push(JarBlockFacts {
                block_id,
                block_class: record.block_class.clone(),
                push_reaction: record.properties.push_reaction,
                destroy_time: record
                    .properties
                    .destroy_time
                    .map(|value| value.round() as i32),
                explosion_resistance: record
                    .properties
                    .explosion_resistance
                    .map(|value| value.round() as i32),
                no_occlusion: record.properties.no_occlusion,
                light_level: record.properties.light_level,
                ports,
                container_slots: None,
                block_entity_type: None,
                recipe_classes: class_recipes.clone(),
            });
        }
    }
    blocks.sort_by(|a, b| a.block_id.cmp(&b.block_id));

    // A `RecipeType` registration is only attributable when the declaring class
    // references exactly one recipe class: a class registering twenty
    // serializers would otherwise bind every one of them to every block that
    // references any of them.
    let mut recipe_types = Vec::new();
    for report in &class_facts {
        if report.recipe_classes.len() != 1 {
            continue;
        }
        let recipe_class = &report.recipe_classes[0];
        for method in &report.methods {
            for registration in &method.registrations {
                let recipe_type = if registration.contains(':') {
                    registration.clone()
                } else {
                    format!("{namespace}:{registration}")
                };
                let fact = JarRecipeTypeFact {
                    recipe_type,
                    class_name: recipe_class.clone(),
                };
                if !recipe_types.contains(&fact) {
                    recipe_types.push(fact);
                }
            }
        }
    }
    recipe_types
        .sort_by(|a, b| (&a.recipe_type, &a.class_name).cmp(&(&b.recipe_type, &b.class_name)));

    Ok(JarBehaviorFacts {
        namespace: namespace.to_string(),
        blocks,
        recipe_types,
        rejected_classes,
    })
}

// ---------------------------------------------------------------------------
// Mod `KeyMapping` / `KeyBinding` extraction
// ---------------------------------------------------------------------------

/// Vanilla's `InputConstants.UNKNOWN` key code: a `KeyMapping` registered on
/// it fires on nothing until the player binds it.
pub const UNBOUND_GLFW_CODE: i32 = -1;

/// Conflict context a mod `KeyMapping` declares, mirroring NeoForge's
/// `IKeyConflictContext`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyMappingContext {
    /// Fires only while the world owns input.
    InGame,
    /// Fires only while a GUI screen owns input.
    Gui,
    /// Fires in both domains — NeoForge's default for a vanilla-shaped
    /// `KeyMapping`, and vanilla's own effective behavior.
    Universal,
}

impl KeyMappingContext {
    /// Lowercase token used by settings files and UI descriptors.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::InGame => "in_game",
            Self::Gui => "gui",
            Self::Universal => "universal",
        }
    }

    /// Read a NeoForge `KeyConflictContext` static field name
    /// (`IN_GAME`, `GUI`, `UNIVERSAL`).
    pub fn from_context_field(name: &str) -> Option<Self> {
        match name {
            "IN_GAME" | "InGame" | "INGAME" => Some(Self::InGame),
            "GUI" | "Gui" => Some(Self::Gui),
            "UNIVERSAL" | "Universal" => Some(Self::Universal),
            _ => None,
        }
    }
}

/// One `KeyMapping`/`KeyBinding` a mod's bytecode constructs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExtractedModKeyMapping {
    /// Namespace of the translation key (`key.zzzmod.fly` → `zzzmod`), derived
    /// from the key itself so no mod id is ever hardcoded here.
    pub mod_id: String,
    /// `key.<modid>.<name>` translation key the mod registered.
    pub translation_key: String,
    /// `key.categories.*` (or the mod's own category key) the mod registered.
    pub category_key: String,
    /// GLFW key code from the constructor operand, [`UNBOUND_GLFW_CODE`] when
    /// the bytecode did not push one.
    pub default_glfw_code: i32,
    /// The constructor took an `InputConstants.Type` of `MOUSE`.
    pub is_mouse: bool,
    /// Declared conflict context; `Universal` for a vanilla-shaped
    /// constructor that has no context parameter.
    pub conflict_context: KeyMappingContext,
    /// Class the construction site lives in.
    pub source_class: String,
    /// Method the construction site lives in (`<clinit>`, `<init>`,
    /// `registerKeyMappings`, ...).
    pub source_method: String,
}

/// Leaf class name of an internal owner
/// (`net/minecraft/client/KeyMapping` → `KeyMapping`).
fn key_mapping_leaf(owner: &str) -> &str {
    owner.rsplit('/').next().unwrap_or(owner)
}

/// Whether `owner` is a `KeyMapping`/`KeyBinding` class. Mojang-mapped
/// `KeyMapping`, Yarn-mapped `KeyBinding`, and NeoForge's
/// `net/neoforged/neoforge/client/settings/KeyMapping` all match on the leaf
/// name, so one pass covers every loader without naming any of them.
fn is_key_mapping_owner(owner: &str) -> bool {
    matches!(key_mapping_leaf(owner), "KeyMapping" | "KeyBinding")
}

/// Namespace of a `key.*` translation key: `key.zzzmod.fly` → `zzzmod`.
///
/// A vanilla-shaped key with no namespace segment (`key.forward`) reports
/// `minecraft`; a category key reports `minecraft` as well.
fn key_mapping_mod_id(translation_key: &str) -> String {
    let Some(rest) = translation_key.strip_prefix("key.") else {
        return "minecraft".to_owned();
    };
    match rest.split_once('.') {
        Some((namespace, name))
            if !namespace.is_empty() && !name.is_empty() && namespace != "categories" =>
        {
            namespace.to_owned()
        }
        _ => "minecraft".to_owned(),
    }
}

/// `getstatic` opcode: the only way a mod names an enum constant
/// (`InputConstants.Type.MOUSE`, `KeyConflictContext.IN_GAME`), which the
/// generic decoder collapses into an opaque stack push.
const OPCODE_GETSTATIC: u8 = 0xB2;

/// One abstract operand value during a key-mapping scan.
#[derive(Clone, Debug, PartialEq)]
enum KeyValue {
    /// A value the scan could not pin down.
    Unknown,
    /// An `int` constant (`bipush`/`sipush`/`ldc`) — a GLFW key code here.
    Int(i32),
    /// A loaded string constant — a translation or category key here.
    Str(String),
    /// An allocated object this scan does not model.
    New,
    /// A `getstatic` reference: `(owner class, field name)`.
    Field(String, String),
}

/// Constant-propagating scanner over one method that records every
/// `new KeyMapping(...)` / `new KeyBinding(...)` construction site.
///
/// The scan is intentionally linear: it follows straight-line bytecode and
/// drops its operand stack at a branch, switch, or `invokedynamic`, because a
/// guessed value there could only produce a wrong keybind. Constructor sites
/// are the one place every registration style converges (Fabric
/// `KeyBindingHelper.registerKeyBinding`, NeoForge
/// `RegisterKeyMappingsEvent`, or a plain `<clinit>` field), so scanning them
/// covers all of them.
struct KeyMappingScanner<'a> {
    class: &'a ParsedClassMethods,
    fields: &'a FieldRefTable,
    budget: &'a ExtractionBudget,
    values: Vec<KeyValue>,
    locals: BTreeMap<usize, KeyValue>,
    mappings: Vec<ExtractedModKeyMapping>,
}

impl<'a> KeyMappingScanner<'a> {
    fn new(
        class: &'a ParsedClassMethods,
        fields: &'a FieldRefTable,
        budget: &'a ExtractionBudget,
    ) -> Self {
        Self {
            class,
            fields,
            budget,
            values: Vec::new(),
            locals: BTreeMap::new(),
            mappings: Vec::new(),
        }
    }

    fn pop(&mut self) -> KeyValue {
        self.values.pop().unwrap_or(KeyValue::Unknown)
    }

    fn scan_method(&mut self, method: &ParsedMethod) -> Result<(), ExtractorError> {
        let code = &method.code;
        let mut offset = 0usize;
        let mut steps = 0usize;
        while offset < code.len() {
            steps += 1;
            if steps > self.budget.max_instructions_per_method {
                return Err(ExtractorError::BudgetExceeded {
                    resource: "instructions",
                    limit: self.budget.max_instructions_per_method,
                });
            }
            if code[offset] == OPCODE_GETSTATIC {
                let value = grow_u2(code, offset + 1)
                    .and_then(|index| self.fields.resolve(index))
                    .map_or(KeyValue::Unknown, |(owner, name)| {
                        KeyValue::Field(owner, name)
                    });
                self.values.push(value);
                offset += 3;
                continue;
            }
            let instruction = decode_instruction(code, offset)?;
            if matches!(instruction, RawInstruction::Switch { .. }) {
                // A switch target is a jump table, not a linear predecessor:
                // every value after it would be a guess.
                self.values.clear();
                break;
            }
            let width = instruction_width(&instruction).max(1);
            self.step(&instruction);
            offset += width;
        }
        Ok(())
    }

    fn step(&mut self, instruction: &RawInstruction) {
        match instruction {
            RawInstruction::ConstInt { value, .. } => self.values.push(KeyValue::Int(*value)),
            RawInstruction::ConstFloat(_) | RawInstruction::I2F | RawInstruction::F2I => {
                self.values.push(KeyValue::Unknown);
            }
            RawInstruction::Ldc { index, .. } => {
                let value = match self.class.resolve_ldc_constant(*index) {
                    Ok(LdcConst::Int(value)) => KeyValue::Int(value),
                    Ok(LdcConst::Str(text)) => KeyValue::Str(text),
                    Ok(LdcConst::Float(_)) | Err(_) => KeyValue::Unknown,
                };
                self.values.push(value);
            }
            RawInstruction::Load { slot, .. } => {
                let value = self
                    .locals
                    .get(slot)
                    .cloned()
                    .unwrap_or(KeyValue::Unknown);
                self.values.push(value);
            }
            RawInstruction::Store { slot, .. } => {
                let value = self.pop();
                self.locals.insert(*slot, value);
            }
            RawInstruction::Pop | RawInstruction::Pop2 => {
                self.pop();
            }
            RawInstruction::Dup => {
                let top = self.pop();
                self.values.push(top.clone());
                self.values.push(top);
            }
            RawInstruction::DupX1 | RawInstruction::DupX2 | RawInstruction::Swap => {
                // Stack reshuffles this linear model does not track; drop the
                // operands rather than mis-associate a constructor argument.
                self.values.clear();
            }
            RawInstruction::New(_) => self.values.push(KeyValue::New),
            RawInstruction::Invoke { kind, index } => self.invoke(*kind, *index),
            RawInstruction::InvokeDynamic { .. } => self.values.clear(),
            RawInstruction::Branch { pops, .. } => {
                for _ in 0..*pops {
                    self.pop();
                }
                self.values.clear();
            }
            RawInstruction::Switch { .. } | RawInstruction::Return => self.values.clear(),
            RawInstruction::Unknown { pops, pushes, .. } => {
                for _ in 0..*pops {
                    self.pop();
                }
                for _ in 0..*pushes {
                    self.values.push(KeyValue::Unknown);
                }
            }
        }
    }

    fn invoke(&mut self, kind: InvokeKind, index: u16) {
        let Ok((owner, name, descriptor)) = self.class.resolve_method_reference(index) else {
            self.values.clear();
            return;
        };
        let Some((argument_count, returns_value)) = parse_method_descriptor(&descriptor) else {
            self.values.clear();
            return;
        };
        let receiver = kind != InvokeKind::Static;
        let total = argument_count + usize::from(receiver);
        if total > self.values.len() {
            self.values.clear();
            return;
        }
        let operands = self.values.split_off(self.values.len() - total);
        let arguments = if receiver { &operands[1..] } else { &operands[..] };
        if name == "<init>" && is_key_mapping_owner(&owner) {
            self.record(arguments);
        }
        if returns_value {
            self.values.push(KeyValue::Unknown);
        }
    }

    fn record(&mut self, arguments: &[KeyValue]) {
        let mut translation_key: Option<String> = None;
        let mut category_key = String::new();
        let mut glfw_code = UNBOUND_GLFW_CODE;
        let mut is_mouse = false;
        let mut conflict_context = None;
        for argument in arguments {
            match argument {
                KeyValue::Str(text) => {
                    if translation_key.is_none() {
                        translation_key = Some(text.clone());
                    } else if category_key.is_empty() {
                        category_key = text.clone();
                    }
                }
                KeyValue::Int(code) => glfw_code = *code,
                KeyValue::Field(owner, name) => {
                    if matches!(key_mapping_leaf(owner), "Type" | "InputConstants$Type") {
                        is_mouse = name == "MOUSE";
                    }
                    if let Some(context) = KeyMappingContext::from_context_field(name) {
                        conflict_context = Some(context);
                    }
                }
                KeyValue::Unknown | KeyValue::New => {}
            }
        }
        let Some(translation_key) = translation_key else {
            return;
        };
        if translation_key.is_empty() {
            return;
        }
        if self
            .mappings
            .iter()
            .any(|existing| existing.translation_key == translation_key)
        {
            return;
        }
        self.mappings.push(ExtractedModKeyMapping {
            mod_id: key_mapping_mod_id(&translation_key),
            translation_key,
            category_key,
            default_glfw_code: glfw_code,
            is_mouse,
            conflict_context: conflict_context.unwrap_or(KeyMappingContext::Universal),
            source_class: String::new(),
            source_method: String::new(),
        });
    }
}

/// Extract every `KeyMapping`/`KeyBinding` one `.class` constructs, with no
/// JVM: the class is parsed by [`parse_class_methods`] and each method is
/// walked by [`KeyMappingScanner`]. First definition wins per translation key,
/// in method order.
pub fn extract_class_key_mappings(
    class_bytes: &[u8],
    budget: &ExtractionBudget,
) -> Result<Vec<ExtractedModKeyMapping>, ExtractorError> {
    let class = parse_class_methods(class_bytes)?;
    let fields = FieldRefTable::parse(class_bytes)
        .ok_or(ExtractorError::Malformed("unreadable constant pool"))?;
    if class.methods.len() > budget.max_methods_per_class {
        return Err(ExtractorError::BudgetExceeded {
            resource: "methods",
            limit: budget.max_methods_per_class,
        });
    }
    let mut mappings = Vec::new();
    for method in &class.methods {
        let mut scanner = KeyMappingScanner::new(&class, &fields, budget);
        scanner.scan_method(method)?;
        for mut mapping in scanner.mappings {
            mapping.source_class = class.class_name.clone();
            mapping.source_method = method.name.clone();
            if mappings
                .iter()
                .any(|existing: &ExtractedModKeyMapping| {
                    existing.translation_key == mapping.translation_key
                })
            {
                continue;
            }
            mappings.push(mapping);
        }
    }
    Ok(mappings)
}

/// Result of one JAR key-mapping scan: the extracted bindings plus the classes
/// the bounded interpreter could not read, so a partial scan is observable
/// rather than silently short.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct JarKeyMappingScan {
    /// Extracted bindings, archive member order, first definition per
    /// translation key.
    pub mappings: Vec<ExtractedModKeyMapping>,
    /// `(member name, reason)` for each `.class` the scan rejected, capped at
    /// [`MAX_JAR_PROPERTY_REJECTIONS`].
    pub rejected: Vec<(String, String)>,
    /// Total rejected classes, including those past the cap.
    pub rejected_total: usize,
}

/// Extract every `KeyMapping`/`KeyBinding` from one in-memory JAR, with no JVM.
///
/// Archive bounds fail closed (oversize input, corrupt zip, member-count or
/// cumulative decompressed-byte budget); a `.class` whose structure the
/// bounded interpreter cannot read is recorded in
/// [`JarKeyMappingScan::rejected`] instead of discarding every other class's
/// bindings. Members are decompressed in memory and never written to disk.
pub fn extract_jar_key_mappings(
    jar_bytes: &[u8],
    budget: &ExtractionBudget,
) -> Result<JarKeyMappingScan, ExtractorError> {
    let input_size = jar_bytes.len() as u64;
    if input_size > budget.max_archive_bytes {
        return Err(ExtractorError::ArchiveTooLarge {
            size: input_size,
            max: budget.max_archive_bytes,
        });
    }
    let entries = zip_member_list(jar_bytes, "key mapping extraction JAR")
        .map_err(|error| ExtractorError::Zip(error.reason().to_string()))?;
    let class_entries: Vec<_> = entries
        .iter()
        .filter(|entry| entry.name.ends_with(".class") && entry.name != "module-info.class")
        .collect();
    if class_entries.len() > budget.max_classes {
        return Err(ExtractorError::BudgetExceeded {
            resource: "classes",
            limit: budget.max_classes,
        });
    }
    let mut mappings: Vec<ExtractedModKeyMapping> = Vec::new();
    let mut rejected = Vec::new();
    let mut rejected_total = 0usize;
    let mut decompressed_bytes = 0u64;
    for entry in class_entries {
        let bytes = read_zip_member(jar_bytes, entry, "key mapping extraction JAR")
            .map_err(|error| ExtractorError::Zip(error.reason().to_string()))?;
        decompressed_bytes = decompressed_bytes.saturating_add(bytes.len() as u64);
        if decompressed_bytes > budget.max_archive_bytes {
            return Err(ExtractorError::ArchiveTooLarge {
                size: decompressed_bytes,
                max: budget.max_archive_bytes,
            });
        }
        match extract_class_key_mappings(&bytes, budget) {
            Ok(found) => {
                for mapping in found {
                    if mappings
                        .iter()
                        .any(|existing| existing.translation_key == mapping.translation_key)
                    {
                        continue;
                    }
                    mappings.push(mapping);
                }
            }
            Err(error) => {
                rejected_total += 1;
                if rejected.len() < MAX_JAR_PROPERTY_REJECTIONS {
                    rejected.push((entry.name.clone(), error.to_string()));
                }
            }
        }
    }
    Ok(JarKeyMappingScan {
        mappings,
        rejected,
        rejected_total,
    })
}

#[cfg(test)]
mod key_mapping_tests {
    use super::*;

    /// Minimal JVMS §4 constant pool builder.
    #[derive(Default)]
    struct Pool {
        items: Vec<Vec<u8>>,
    }

    impl Pool {
        fn push(&mut self, entry: Vec<u8>) -> u16 {
            self.items.push(entry);
            self.items.len() as u16
        }

        fn utf8(&mut self, text: &str) -> u16 {
            let mut entry = vec![1u8];
            entry.extend((text.len() as u16).to_be_bytes());
            entry.extend(text.as_bytes());
            self.push(entry)
        }

        fn class(&mut self, internal_name: &str) -> u16 {
            let name = self.utf8(internal_name);
            let mut entry = vec![7u8];
            entry.extend(name.to_be_bytes());
            self.push(entry)
        }

        fn string(&mut self, text: &str) -> u16 {
            let value = self.utf8(text);
            let mut entry = vec![8u8];
            entry.extend(value.to_be_bytes());
            self.push(entry)
        }

        fn name_and_type(&mut self, name: u16, descriptor: u16) -> u16 {
            let mut entry = vec![12u8];
            entry.extend(name.to_be_bytes());
            entry.extend(descriptor.to_be_bytes());
            self.push(entry)
        }

        fn methodref(&mut self, class: u16, name_and_type: u16) -> u16 {
            let mut entry = vec![10u8];
            entry.extend(class.to_be_bytes());
            entry.extend(name_and_type.to_be_bytes());
            self.push(entry)
        }

        fn fieldref(&mut self, class: u16, name_and_type: u16) -> u16 {
            let mut entry = vec![9u8];
            entry.extend(class.to_be_bytes());
            entry.extend(name_and_type.to_be_bytes());
            self.push(entry)
        }

        fn encode(&self) -> Vec<u8> {
            self.items.iter().flatten().copied().collect()
        }

        /// `constant_pool_count` includes the unused slot zero.
        fn count(&self) -> u16 {
            (self.items.len() + 1) as u16
        }
    }

    /// Assemble one class with a single `()V` method carrying `code`.
    fn class_file(
        pool: &Pool,
        this_class: u16,
        super_class: u16,
        method_name: u16,
        method_descriptor: u16,
        code_attribute: u16,
        code: &[u8],
        max_stack: u16,
    ) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend(0xCAFE_BABEu32.to_be_bytes());
        out.extend(0u16.to_be_bytes());
        out.extend(52u16.to_be_bytes());
        out.extend(pool.count().to_be_bytes());
        out.extend(pool.encode());
        out.extend(0x0021u16.to_be_bytes());
        out.extend(this_class.to_be_bytes());
        out.extend(super_class.to_be_bytes());
        out.extend(0u16.to_be_bytes());
        out.extend(0u16.to_be_bytes());
        out.extend(1u16.to_be_bytes());
        out.extend(0x0009u16.to_be_bytes());
        out.extend(method_name.to_be_bytes());
        out.extend(method_descriptor.to_be_bytes());
        out.extend(1u16.to_be_bytes());
        out.extend(code_attribute.to_be_bytes());
        let length = 2 + 2 + 4 + code.len() + 2 + 2;
        out.extend((length as u32).to_be_bytes());
        out.extend(max_stack.to_be_bytes());
        out.extend(0u16.to_be_bytes());
        out.extend((code.len() as u32).to_be_bytes());
        out.extend(code);
        out.extend(0u16.to_be_bytes());
        out.extend(0u16.to_be_bytes());
        out.extend(0u16.to_be_bytes());
        out
    }

    fn code_new_key_mapping(
        key_mapping_class: u16,
        init_ref: u16,
        key_const: u16,
        key_operand: &[u8],
        category_const: u16,
    ) -> Vec<u8> {
        let mut code = Vec::new();
        code.push(0xBB);
        code.extend(key_mapping_class.to_be_bytes());
        code.push(0x59);
        code.push(0x12);
        code.push(key_const as u8);
        code.extend(key_operand);
        code.push(0x12);
        code.push(category_const as u8);
        code.push(0xB7);
        code.extend(init_ref.to_be_bytes());
        code.push(0xB1);
        code
    }

    /// `new KeyMapping("key.zzzmod.fly", 71, "key.categories.zzzmod")` — the
    /// vanilla three-argument constructor shape.
    fn vanilla_shaped_class(translation_key: &str, glfw_code: u8, category: &str) -> Vec<u8> {
        let mut pool = Pool::default();
        let this_class = pool.class("zzzmod/FlyFeature");
        let super_class = pool.class("java/lang/Object");
        let method_name = pool.utf8("register");
        let method_descriptor = pool.utf8("()V");
        let code_attribute = pool.utf8("Code");
        let key_mapping_class = pool.class("net/minecraft/client/KeyMapping");
        let init_name = pool.utf8("<init>");
        let init_descriptor = pool.utf8("(Ljava/lang/String;ILjava/lang/String;)V");
        let init_nat = pool.name_and_type(init_name, init_descriptor);
        let init_ref = pool.methodref(key_mapping_class, init_nat);
        let key_const = pool.string(translation_key);
        let category_const = pool.string(category);
        let key_operand = [0x10u8, glfw_code];
        let code = code_new_key_mapping(
            key_mapping_class,
            init_ref,
            key_const,
            &key_operand,
            category_const,
        );
        class_file(
            &pool,
            this_class,
            super_class,
            method_name,
            method_descriptor,
            code_attribute,
            &code,
            5,
        )
    }

    /// `new KeyMapping("key.zzzmod.aim", InputConstants.Type.MOUSE, 0, ...)` —
    /// the `InputConstants.Type` constructor shape.
    fn mouse_shaped_class() -> Vec<u8> {
        let mut pool = Pool::default();
        let this_class = pool.class("zzzmod/AimFeature");
        let super_class = pool.class("java/lang/Object");
        let method_name = pool.utf8("<clinit>");
        let method_descriptor = pool.utf8("()V");
        let code_attribute = pool.utf8("Code");
        let key_mapping_class = pool.class("net/minecraft/client/KeyMapping");
        let init_name = pool.utf8("<init>");
        let init_descriptor = pool.utf8(
            "(Ljava/lang/String;Lcom/mojang/blaze3d/platform/InputConstants$Type;ILjava/lang/String;)V",
        );
        let init_nat = pool.name_and_type(init_name, init_descriptor);
        let init_ref = pool.methodref(key_mapping_class, init_nat);
        let type_class = pool.class("com/mojang/blaze3d/platform/InputConstants$Type");
        let mouse_name = pool.utf8("MOUSE");
        let type_descriptor =
            pool.utf8("Lcom/mojang/blaze3d/platform/InputConstants$Type;");
        let mouse_nat = pool.name_and_type(mouse_name, type_descriptor);
        let mouse_field = pool.fieldref(type_class, mouse_nat);
        let key_const = pool.string("key.zzzmod.aim");
        let category_const = pool.string("key.categories.zzzmod");

        let mut key_operand = vec![0xB2u8];
        key_operand.extend(mouse_field.to_be_bytes());
        key_operand.extend([0x10u8, 0u8]);
        let code = code_new_key_mapping(
            key_mapping_class,
            init_ref,
            key_const,
            &key_operand,
            category_const,
        );
        class_file(
            &pool,
            this_class,
            super_class,
            method_name,
            method_descriptor,
            code_attribute,
            &code,
            6,
        )
    }

    /// `new KeyMapping("key.zzzmod.dash", KeyConflictContext.IN_GAME, 0, ...)`
    /// — the NeoForge conflict-context constructor shape.
    fn context_shaped_class() -> Vec<u8> {
        let mut pool = Pool::default();
        let this_class = pool.class("zzzmod/DashFeature");
        let super_class = pool.class("java/lang/Object");
        let method_name = pool.utf8("registerKeyMappings");
        let method_descriptor = pool.utf8("()V");
        let code_attribute = pool.utf8("Code");
        let key_mapping_class = pool.class("net/neoforged/neoforge/client/settings/KeyMapping");
        let init_name = pool.utf8("<init>");
        let init_descriptor = pool.utf8(
            "(Ljava/lang/String;Lnet/neoforged/neoforge/client/settings/IKeyConflictContext;ILjava/lang/String;)V",
        );
        let init_nat = pool.name_and_type(init_name, init_descriptor);
        let init_ref = pool.methodref(key_mapping_class, init_nat);
        let context_class =
            pool.class("net/neoforged/neoforge/client/settings/KeyConflictContext");
        let context_field_name = pool.utf8("IN_GAME");
        let context_descriptor =
            pool.utf8("Lnet/neoforged/neoforge/client/settings/IKeyConflictContext;");
        let context_nat = pool.name_and_type(context_field_name, context_descriptor);
        let context_field = pool.fieldref(context_class, context_nat);
        let key_const = pool.string("key.zzzmod.dash");
        let category_const = pool.string("key.categories.zzzmod");

        let mut key_operand = vec![0xB2u8];
        key_operand.extend(context_field.to_be_bytes());
        key_operand.extend([0x10u8, 2u8]);
        let code = code_new_key_mapping(
            key_mapping_class,
            init_ref,
            key_const,
            &key_operand,
            category_const,
        );
        class_file(
            &pool,
            this_class,
            super_class,
            method_name,
            method_descriptor,
            code_attribute,
            &code,
            6,
        )
    }

    /// Stored-entry ZIP with one member per `(name, bytes)` pair.
    fn jar(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut central = Vec::new();
        for (name, data) in entries {
            let name = name.as_bytes();
            let crc = megu_core::hash::crc32_ieee(data);
            let size = data.len() as u32;
            let offset = out.len() as u32;

            out.extend(0x0403_4B50u32.to_le_bytes());
            out.extend(10u16.to_le_bytes());
            out.extend(0u16.to_le_bytes());
            out.extend(0u16.to_le_bytes());
            out.extend(0u16.to_le_bytes());
            out.extend(0u16.to_le_bytes());
            out.extend(crc.to_le_bytes());
            out.extend(size.to_le_bytes());
            out.extend(size.to_le_bytes());
            out.extend((name.len() as u16).to_le_bytes());
            out.extend(0u16.to_le_bytes());
            out.extend(name);
            out.extend(*data);

            central.extend(0x0201_4B50u32.to_le_bytes());
            central.extend(20u16.to_le_bytes());
            central.extend(10u16.to_le_bytes());
            central.extend(0u16.to_le_bytes());
            central.extend(0u16.to_le_bytes());
            central.extend(0u16.to_le_bytes());
            central.extend(0u16.to_le_bytes());
            central.extend(crc.to_le_bytes());
            central.extend(size.to_le_bytes());
            central.extend(size.to_le_bytes());
            central.extend((name.len() as u16).to_le_bytes());
            central.extend(0u16.to_le_bytes());
            central.extend(0u16.to_le_bytes());
            central.extend(0u16.to_le_bytes());
            central.extend(0u16.to_le_bytes());
            central.extend(0u32.to_le_bytes());
            central.extend(offset.to_le_bytes());
            central.extend(name);
        }
        let cd_offset = out.len() as u32;
        let cd_size = central.len() as u32;
        out.extend(central);
        out.extend(0x0605_4B50u32.to_le_bytes());
        out.extend(0u16.to_le_bytes());
        out.extend(0u16.to_le_bytes());
        out.extend((entries.len() as u16).to_le_bytes());
        out.extend((entries.len() as u16).to_le_bytes());
        out.extend(cd_size.to_le_bytes());
        out.extend(cd_offset.to_le_bytes());
        out.extend(0u16.to_le_bytes());
        out
    }

    #[test]
    fn extracts_a_mod_key_mapping_from_real_jvms_bytecode() {
        let bytes = vanilla_shaped_class("key.zzzmod.fly", 71, "key.categories.zzzmod");
        let mappings =
            extract_class_key_mappings(&bytes, &ExtractionBudget::default()).expect("scan");
        assert_eq!(mappings.len(), 1, "{mappings:?}");
        let mapping = &mappings[0];
        assert_eq!(mapping.translation_key, "key.zzzmod.fly");
        assert_eq!(mapping.category_key, "key.categories.zzzmod");
        assert_eq!(mapping.default_glfw_code, 71);
        assert_eq!(mapping.mod_id, "zzzmod");
        assert!(!mapping.is_mouse);
        assert_eq!(mapping.conflict_context, KeyMappingContext::Universal);
        assert_eq!(mapping.source_class, "zzzmod/FlyFeature");
        assert_eq!(mapping.source_method, "register");
    }

    #[test]
    fn extracts_mouse_type_from_the_four_argument_constructor() {
        let bytes = mouse_shaped_class();
        let mappings =
            extract_class_key_mappings(&bytes, &ExtractionBudget::default()).expect("scan");
        assert_eq!(mappings.len(), 1, "{mappings:?}");
        let mapping = &mappings[0];
        assert_eq!(mapping.translation_key, "key.zzzmod.aim");
        assert_eq!(mapping.category_key, "key.categories.zzzmod");
        assert!(mapping.is_mouse, "InputConstants.Type.MOUSE must mark a mouse bind");
        assert_eq!(mapping.default_glfw_code, 0);
        assert_eq!(mapping.source_method, "<clinit>");
    }

    #[test]
    fn extracts_neoforge_conflict_context_and_jar_scan() {
        let class_bytes = context_shaped_class();
        let mappings =
            extract_class_key_mappings(&class_bytes, &ExtractionBudget::default()).expect("scan");
        assert_eq!(mappings.len(), 1, "{mappings:?}");
        assert_eq!(
            mappings[0].conflict_context,
            KeyMappingContext::InGame,
            "KeyConflictContext.IN_GAME must reach the descriptor"
        );
        assert_eq!(mappings[0].default_glfw_code, 2);
        assert_eq!(mappings[0].mod_id, "zzzmod");

        // The same class through the archive pass, alongside a non-class
        // member that must simply be skipped.
        let vanilla = vanilla_shaped_class("key.zzzmod.fly", 71, "key.categories.zzzmod");
        let archive = jar(&[
            ("fabric.mod.json", br#"{"id":"zzzmod"}"#),
            ("zzzmod/DashFeature.class", &class_bytes),
            ("zzzmod/FlyFeature.class", &vanilla),
        ]);
        let scan = extract_jar_key_mappings(&archive, &ExtractionBudget::default()).expect("scan");
        assert_eq!(scan.rejected_total, 0, "{:?}", scan.rejected);
        let keys: Vec<&str> = scan
            .mappings
            .iter()
            .map(|mapping| mapping.translation_key.as_str())
            .collect();
        assert_eq!(keys, vec!["key.zzzmod.dash", "key.zzzmod.fly"]);
    }

    #[test]
    fn a_class_without_a_key_mapping_extracts_nothing() {
        let bytes = vanilla_shaped_class("key.zzzmod.fly", 71, "key.categories.zzzmod");
        // Truncating the constant that names the translation key leaves the
        // scanner nothing to bind, so it reports no mapping instead of an
        // invented one.
        let mut broken = bytes.clone();
        broken.truncate(broken.len() - 1);
        let budget = ExtractionBudget::default();
        assert!(extract_class_key_mappings(&broken, &budget).is_err());

        let empty = jar(&[("zzzmod/Assets.class", &bytes[..4])]);
        let scan = extract_jar_key_mappings(&empty, &budget).expect("tolerant scan");
        assert!(scan.mappings.is_empty());
        assert_eq!(scan.rejected_total, 1, "{:?}", scan.rejected);
    }
}
