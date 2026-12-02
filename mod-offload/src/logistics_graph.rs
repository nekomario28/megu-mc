// SPDX-License-Identifier: LGPL-3.0-or-later

//! Generic package logistics: one deterministic, conservation-verified transport
//! engine for modded stock networks, item pipes, conveyors, cables, and
//! addressable endpoints.
//!
//! The module owns no mod, block, item, or tag vocabulary. Every item id, tag,
//! component key, endpoint address, filter, throughput, and transit time is
//! caller data that an adapter extracted from a declarative block/machine
//! profile, so one engine serves a stock network, a frogport-style mail system,
//! a chain conveyor, or an arbitrary item/fluid duct graph without a per-mod
//! code path.
//!
//! # Conservation model
//!
//! Items exist in exactly three ledgers: [`Node::Source`] stock, in-transit
//! [`Package`] counts, and [`Node::Destination`] storage. [`LogisticsGraph::conservation`]
//! reports all three and [`LogisticsGraph::total_items`] sums them.
//!
//! A package count crosses between ledgers in exactly three operations and each
//! one debits the sender before it credits the receiver:
//!
//! 1. [`LogisticsGraph::dispatch`] — source stock to a new package,
//! 2. delivery at an addressed destination — package to destination storage,
//! 3. expiry return — package back to its origin source.
//!
//! A hop that a link capacity, a relay throughput, or a full destination cannot
//! accept leaves the items inside the package instead of dropping them, and a
//! capacity-limited hop splits the package into a moved part plus a remainder
//! under a fresh id. [`LogisticsGraph::tick`] therefore asserts that
//! [`LogisticsGraph::total_items`] is unchanged, and no public operation can
//! void or duplicate an item.
//!
//! # Determinism
//!
//! Nodes, links, packages, and candidate endpoints are all visited in ascending
//! id order, path costs use a fixed integer weight, and ties break on the
//! endpoint id. Two graphs built from the same calls always produce the same
//! routes, the same split order, and the same tick report.

use std::collections::{BTreeMap, BTreeSet};

/// Identifier of one node inside a [`LogisticsGraph`].
pub type LogisticsNodeId = u32;
/// Identifier of one in-transit [`Package`].
pub type PackageId = u64;

/// Stable item identity: registry id plus the hash of the data-component patch.
///
/// Both halves come from the adapter that resolved them (registry lookup plus a
/// stack component fingerprint). This module never derives either half from the
/// other and holds no item vocabulary of its own.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct ItemKey {
    pub item_id: String,
    pub components_hash: u64,
}

impl ItemKey {
    pub fn new(item_id: impl Into<String>, components_hash: u64) -> Self {
        Self {
            item_id: item_id.into(),
            components_hash,
        }
    }
}

/// Facts an endpoint predicate is evaluated against: the endpoint's own address
/// and the identity of the resource the package carries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RouteFacts<'a> {
    pub address: &'a str,
    pub item_id: &'a str,
    pub tags: &'a [String],
    pub component_keys: &'a [String],
}

/// One endpoint search: the resource a package carries, the address pattern its
/// request targets, and the extra constraints the caller adds (skip one node,
/// require free capacity).
struct RouteQuery<'a> {
    key: &'a ItemKey,
    tags: &'a [String],
    component_keys: &'a [String],
    address_pattern: &'a str,
    exclude: Option<LogisticsNodeId>,
    require_free_capacity: bool,
}

/// Generic routing predicate. The vocabulary is intentionally closed and
/// content-free: an adapter either compares registry facts (id, tag, component
/// key) or an address pattern, never a mod-specific name shape.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FilterPredicate {
    /// Accept every resource and every address.
    Any,
    /// Accept exactly one registry id (`namespace:path`).
    ExactItem(String),
    /// Accept items carrying a data-supplied tag. A leading `#` is optional.
    ItemTag(String),
    /// Accept stacks whose component patch sets the given component key.
    ///
    /// Only a stack with component data can satisfy this predicate; see
    /// [`StockAmount::component_keys`] and [`Package::component_keys`].
    HasComponent(String),
    /// Accept only endpoints whose own address matches the wildcard pattern.
    /// This narrows the address range one endpoint serves; the requested address
    /// pattern carried by a package is matched separately in [`LogisticsGraph::dispatch`].
    AddressGlob(String),
}

impl FilterPredicate {
    /// Evaluate the predicate against one candidate endpoint and resource.
    pub fn matches(&self, facts: &RouteFacts<'_>) -> bool {
        match self {
            Self::Any => true,
            Self::ExactItem(item_id) => facts.item_id == item_id,
            Self::ItemTag(tag) => {
                let wanted = normalise_tag(tag);
                facts.tags.iter().any(|tag| normalise_tag(tag) == wanted)
            }
            Self::HasComponent(key) => facts.component_keys.iter().any(|entry| entry == key),
            Self::AddressGlob(pattern) => glob_matches(pattern, facts.address),
        }
    }
}

fn normalise_tag(tag: &str) -> &str {
    tag.strip_prefix('#').unwrap_or(tag)
}

/// Wildcard match used for address patterns: `*` spans any run of characters
/// (including none) and `?` matches exactly one character.
///
/// The implementation is the single-star backtracking scan, so it uses constant
/// memory and its result depends only on the two inputs.
pub fn glob_matches(pattern: &str, text: &str) -> bool {
    let pattern: Vec<char> = pattern.chars().collect();
    let text: Vec<char> = text.chars().collect();
    let (mut pattern_index, mut text_index) = (0, 0);
    let mut star: Option<usize> = None;
    let mut resume = 0;
    while text_index < text.len() {
        if pattern_index < pattern.len()
            && (pattern[pattern_index] == '?' || pattern[pattern_index] == text[text_index])
        {
            pattern_index += 1;
            text_index += 1;
        } else if pattern_index < pattern.len() && pattern[pattern_index] == '*' {
            star = Some(pattern_index);
            pattern_index += 1;
            resume = text_index;
        } else if let Some(star_index) = star {
            pattern_index = star_index + 1;
            resume += 1;
            text_index = resume;
        } else {
            return false;
        }
    }
    while pattern_index < pattern.len() && pattern[pattern_index] == '*' {
        pattern_index += 1;
    }
    pattern_index == pattern.len()
}

/// Conduit/conveyor/cable behaviour of a relaying node.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RelaySpec {
    /// Items the node admits per tick.
    pub throughput_per_tick: u32,
    /// Ticks a package dwells at the node before it may leave it.
    pub transit_ticks: u32,
}

/// Addressable endpoint behaviour: where it accepts, what it accepts, and how
/// much it holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DestinationSpec {
    /// Concrete address this endpoint answers to.
    pub address: String,
    /// Resource/address whitelist evaluated in [`LogisticsGraph::dispatch`].
    pub filter: FilterPredicate,
    /// Items the endpoint can hold in total.
    pub capacity: u32,
}

/// What a node is, without exposing its storage.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LogisticsNodeKind {
    Source,
    Relay,
    Destination,
}

/// One stock deposit: identity, amount, and the registry facts that came with
/// it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StockAmount {
    pub key: ItemKey,
    pub count: u32,
    /// Item tags as resolved from the loaded registry/datapack data.
    pub tags: Vec<String>,
    /// Data-component keys set on the stack patch.
    pub component_keys: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Stock {
    count: u32,
    tags: Vec<String>,
    component_keys: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Node {
    Source(BTreeMap<ItemKey, Stock>),
    Relay(RelaySpec),
    Destination { spec: DestinationSpec, stored: u32 },
}

/// One in-flight package: the only place items live while they are neither in a
/// source nor in a destination.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Package {
    pub id: PackageId,
    pub item_id: String,
    pub components_hash: u64,
    pub count: u32,
    /// Address pattern the request asked for; matched against endpoint addresses.
    pub address_pattern: String,
    /// Transit ticks the package may still spend before it heads back.
    pub ttl_ticks: u32,
    pub tags: Vec<String>,
    pub component_keys: Vec<String>,
    /// Node currently holding the package.
    pub location: LogisticsNodeId,
    /// Nodes still ahead of the package, first hop first, target last.
    pub remaining_path: Vec<LogisticsNodeId>,
    /// Ticks the package still dwells at `location` before it may move.
    pub dwell_ticks: u32,
    /// Origin source, the only node a timed-out package may return to.
    pub origin: LogisticsNodeId,
    /// The package is travelling back to `origin` after TTL expiry.
    pub returning: bool,
}

impl Package {
    pub fn item_key(&self) -> ItemKey {
        ItemKey::new(self.item_id.clone(), self.components_hash)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LogisticsError {
    DuplicateNode(LogisticsNodeId),
    MissingNode(LogisticsNodeId),
    WrongNodeKind(LogisticsNodeId),
    DuplicateLink {
        from: LogisticsNodeId,
        to: LogisticsNodeId,
    },
    SelfLink(LogisticsNodeId),
    InvalidCapacity(LogisticsNodeId),
    InvalidThroughput(LogisticsNodeId),
    InvalidQuantity,
    InvalidTtl,
    QuantityOverflow,
    InsufficientStock(LogisticsNodeId),
    NoRoute(LogisticsNodeId),
}

/// Item ledgers of one graph. `total` is constant across every public
/// operation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ConservationSnapshot {
    pub source_items: u64,
    pub in_transit_items: u64,
    pub destination_items: u64,
}

impl ConservationSnapshot {
    pub fn total(&self) -> u64 {
        self.source_items
            .saturating_add(self.in_transit_items)
            .saturating_add(self.destination_items)
    }
}

/// Outcome of one stock request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DispatchOutcome {
    pub package_id: PackageId,
    pub destination: LogisticsNodeId,
    /// Links the package must traverse.
    pub hops: usize,
    /// Estimated ticks until delivery, counting relay dwell times.
    pub travel_ticks: u64,
}

/// What one [`LogisticsGraph::tick`] advanced.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TickReport {
    pub ticks: u32,
    /// Link traversals, including the moved half of a capacity split.
    pub moves: usize,
    /// Packages split because a hop accepted less than the whole count.
    pub split_packages: usize,
    pub delivered_items: u64,
    pub delivered_packages: usize,
    pub returned_items: u64,
    /// Packages whose TTL ran out and that started travelling home.
    pub expired_packages: usize,
    /// Package-ticks a capacity limit or a full endpoint refused to move.
    pub blocked_packages: usize,
    pub in_transit_items: u64,
}

#[derive(Default)]
struct PathTree {
    cost: BTreeMap<LogisticsNodeId, u64>,
    previous: BTreeMap<LogisticsNodeId, LogisticsNodeId>,
}

/// Package transport graph. See the module documentation for the conservation
/// and determinism contracts.
#[derive(Default)]
pub struct LogisticsGraph {
    nodes: BTreeMap<LogisticsNodeId, Node>,
    /// Directed link capacity per tick, keyed by `(from, to)`.
    links: BTreeMap<(LogisticsNodeId, LogisticsNodeId), u32>,
    packages: BTreeMap<PackageId, Package>,
    next_package_id: PackageId,
    link_usage: BTreeMap<(LogisticsNodeId, LogisticsNodeId), u32>,
    relay_usage: BTreeMap<LogisticsNodeId, u32>,
    tick_index: u64,
    delivered_items: u64,
    returned_items: u64,
}

impl LogisticsGraph {
    pub fn new() -> Self {
        Self::default()
    }

    // ---- topology -------------------------------------------------------

    pub fn add_source(&mut self, id: LogisticsNodeId) -> Result<(), LogisticsError> {
        self.insert_node(id, Node::Source(BTreeMap::new()))
    }

    pub fn add_relay(
        &mut self,
        id: LogisticsNodeId,
        spec: RelaySpec,
    ) -> Result<(), LogisticsError> {
        if spec.throughput_per_tick == 0 {
            return Err(LogisticsError::InvalidThroughput(id));
        }
        self.insert_node(id, Node::Relay(spec))
    }

    pub fn add_destination(
        &mut self,
        id: LogisticsNodeId,
        spec: DestinationSpec,
    ) -> Result<(), LogisticsError> {
        if spec.capacity == 0 {
            return Err(LogisticsError::InvalidCapacity(id));
        }
        self.insert_node(id, Node::Destination { spec, stored: 0 })
    }

    fn insert_node(&mut self, id: LogisticsNodeId, node: Node) -> Result<(), LogisticsError> {
        if self.nodes.contains_key(&id) {
            return Err(LogisticsError::DuplicateNode(id));
        }
        self.nodes.insert(id, node);
        Ok(())
    }

    /// Add one directed link.
    pub fn link(
        &mut self,
        from: LogisticsNodeId,
        to: LogisticsNodeId,
        capacity_per_tick: u32,
    ) -> Result<(), LogisticsError> {
        if from == to {
            return Err(LogisticsError::SelfLink(from));
        }
        if capacity_per_tick == 0 {
            return Err(LogisticsError::InvalidCapacity(from));
        }
        for id in [from, to] {
            if !self.nodes.contains_key(&id) {
                return Err(LogisticsError::MissingNode(id));
            }
        }
        if self.links.contains_key(&(from, to)) {
            return Err(LogisticsError::DuplicateLink { from, to });
        }
        self.links.insert((from, to), capacity_per_tick);
        Ok(())
    }

    /// Add both directions of a link with the same per-tick capacity.
    pub fn link_both(
        &mut self,
        a: LogisticsNodeId,
        b: LogisticsNodeId,
        capacity_per_tick: u32,
    ) -> Result<(), LogisticsError> {
        self.link(a, b, capacity_per_tick)?;
        self.link(b, a, capacity_per_tick)
    }

    // ---- stock ----------------------------------------------------------

    /// External deposit. Tags and component keys ride along with the amount so a
    /// later package can carry the exact registry facts it was dispatched with.
    pub fn deposit_stock(
        &mut self,
        source: LogisticsNodeId,
        amount: StockAmount,
    ) -> Result<(), LogisticsError> {
        if amount.count == 0 {
            return Err(LogisticsError::InvalidQuantity);
        }
        let StockAmount {
            key,
            count,
            tags,
            component_keys,
        } = amount;
        let stock = match self.nodes.get_mut(&source) {
            Some(Node::Source(stock)) => stock,
            Some(_) => return Err(LogisticsError::WrongNodeKind(source)),
            None => return Err(LogisticsError::MissingNode(source)),
        };
        let entry = stock.entry(key).or_insert_with(|| Stock {
            count: 0,
            tags,
            component_keys,
        });
        entry.count = entry.count.saturating_add(count);
        Ok(())
    }

    pub fn source_item_count(&self, source: LogisticsNodeId, key: &ItemKey) -> Option<u32> {
        match self.nodes.get(&source)? {
            Node::Source(stock) => Some(stock.get(key).map_or(0, |entry| entry.count)),
            _ => None,
        }
    }

    pub fn destination_stored(&self, id: LogisticsNodeId) -> Option<u32> {
        match self.nodes.get(&id)? {
            Node::Destination { stored, .. } => Some(*stored),
            _ => None,
        }
    }

    pub fn destination_free(&self, id: LogisticsNodeId) -> Option<u32> {
        match self.nodes.get(&id)? {
            Node::Destination { spec, stored } => Some(spec.capacity.saturating_sub(*stored)),
            _ => None,
        }
    }

    pub fn destination_address(&self, id: LogisticsNodeId) -> Option<&str> {
        match self.nodes.get(&id)? {
            Node::Destination { spec, .. } => Some(&spec.address),
            _ => None,
        }
    }

    pub fn relay_spec(&self, id: LogisticsNodeId) -> Option<RelaySpec> {
        match self.nodes.get(&id)? {
            Node::Relay(spec) => Some(*spec),
            _ => None,
        }
    }

    pub fn node_kind(&self, id: LogisticsNodeId) -> Option<LogisticsNodeKind> {
        Some(match self.nodes.get(&id)? {
            Node::Source(_) => LogisticsNodeKind::Source,
            Node::Relay(_) => LogisticsNodeKind::Relay,
            Node::Destination { .. } => LogisticsNodeKind::Destination,
        })
    }

    pub fn node_count(&self) -> usize {
        self.nodes.len()
    }

    pub fn link_count(&self) -> usize {
        self.links.len()
    }

    pub fn package(&self, id: PackageId) -> Option<&Package> {
        self.packages.get(&id)
    }

    pub fn packages(&self) -> impl Iterator<Item = &Package> {
        self.packages.values()
    }

    pub fn package_count(&self) -> usize {
        self.packages.len()
    }

    /// No package is in flight, so an owning scheduler may sleep the graph.
    pub fn is_idle(&self) -> bool {
        self.packages.is_empty()
    }

    pub fn tick_index(&self) -> u64 {
        self.tick_index
    }

    pub fn delivered_items(&self) -> u64 {
        self.delivered_items
    }

    pub fn returned_items(&self) -> u64 {
        self.returned_items
    }

    // ---- conservation ---------------------------------------------------

    pub fn conservation(&self) -> ConservationSnapshot {
        let mut snapshot = ConservationSnapshot::default();
        for node in self.nodes.values() {
            match node {
                Node::Source(stock) => {
                    for entry in stock.values() {
                        snapshot.source_items =
                            snapshot.source_items.saturating_add(u64::from(entry.count));
                    }
                }
                Node::Destination { stored, .. } => {
                    snapshot.destination_items = snapshot
                        .destination_items
                        .saturating_add(u64::from(*stored));
                }
                Node::Relay(_) => {}
            }
        }
        snapshot.in_transit_items = self.in_transit_items();
        snapshot
    }

    pub fn total_items(&self) -> u64 {
        self.conservation().total()
    }

    fn in_transit_items(&self) -> u64 {
        self.packages.values().fold(0, |sum, package| {
            sum.saturating_add(u64::from(package.count))
        })
    }

    // ---- stock requests -------------------------------------------------

    /// Turn one stock request into a package and route it to the best addressed
    /// endpoint that the request's address pattern and the endpoint predicate
    /// accept.
    ///
    /// Endpoints with free capacity always outrank full ones; a request that can
    /// only reach full endpoints is still dispatched so the package queues in
    /// transit (and returns on TTL expiry) instead of being refused outright.
    /// Returns [`LogisticsError::NoRoute`] — with the source stock untouched —
    /// when no endpoint matches.
    pub fn dispatch(
        &mut self,
        source: LogisticsNodeId,
        key: &ItemKey,
        count: u32,
        address_pattern: &str,
        ttl_ticks: u32,
    ) -> Result<DispatchOutcome, LogisticsError> {
        if count == 0 {
            return Err(LogisticsError::InvalidQuantity);
        }
        if ttl_ticks == 0 {
            return Err(LogisticsError::InvalidTtl);
        }
        let (available, tags, component_keys) = match self.nodes.get(&source) {
            Some(Node::Source(stock)) => match stock.get(key) {
                Some(entry) => (
                    entry.count,
                    entry.tags.clone(),
                    entry.component_keys.clone(),
                ),
                None => (0, Vec::new(), Vec::new()),
            },
            Some(_) => return Err(LogisticsError::WrongNodeKind(source)),
            None => return Err(LogisticsError::MissingNode(source)),
        };
        if available < count {
            return Err(LogisticsError::InsufficientStock(source));
        }
        let (destination, path, cost) = self
            .resolve_endpoint(
                source,
                &RouteQuery {
                    key,
                    tags: &tags,
                    component_keys: &component_keys,
                    address_pattern,
                    exclude: None,
                    require_free_capacity: false,
                },
            )
            .ok_or(LogisticsError::NoRoute(source))?;
        let package_id = self.allocate_package_id()?;
        // Debit the source before the package exists, so the count never appears
        // in two ledgers at once.
        if let Some(Node::Source(stock)) = self.nodes.get_mut(&source) {
            if let Some(entry) = stock.get_mut(key) {
                entry.count -= count;
                if entry.count == 0 {
                    stock.remove(key);
                }
            }
        }
        self.packages.insert(
            package_id,
            Package {
                id: package_id,
                item_id: key.item_id.clone(),
                components_hash: key.components_hash,
                count,
                address_pattern: address_pattern.to_owned(),
                ttl_ticks,
                tags,
                component_keys,
                location: source,
                remaining_path: path.clone(),
                dwell_ticks: 0,
                origin: source,
                returning: false,
            },
        );
        Ok(DispatchOutcome {
            package_id,
            destination,
            hops: path.len(),
            travel_ticks: cost,
        })
    }

    fn allocate_package_id(&mut self) -> Result<PackageId, LogisticsError> {
        let id = self.next_package_id;
        self.next_package_id = id.checked_add(1).ok_or(LogisticsError::QuantityOverflow)?;
        Ok(id)
    }

    /// Best reachable endpoint for a request, ranked by `(is_full, cost, id)`.
    fn resolve_endpoint(
        &self,
        from: LogisticsNodeId,
        query: &RouteQuery<'_>,
    ) -> Option<(LogisticsNodeId, Vec<LogisticsNodeId>, u64)> {
        let tree = self.shortest_paths(from);
        let mut candidates: Vec<(u8, u64, LogisticsNodeId)> = Vec::new();
        for (&id, node) in &self.nodes {
            if query.exclude == Some(id) {
                continue;
            }
            let Node::Destination { spec, stored } = node else {
                continue;
            };
            let Some(&cost) = tree.cost.get(&id) else {
                continue;
            };
            if !glob_matches(query.address_pattern, &spec.address) {
                continue;
            }
            let facts = RouteFacts {
                address: spec.address.as_str(),
                item_id: &query.key.item_id,
                tags: query.tags,
                component_keys: query.component_keys,
            };
            if !spec.filter.matches(&facts) {
                continue;
            }
            let full = *stored >= spec.capacity;
            if full && query.require_free_capacity {
                continue;
            }
            candidates.push((u8::from(full), cost, id));
        }
        let (_, cost, id) = candidates.into_iter().min()?;
        Some((id, self.build_path(from, id, &tree.previous), cost))
    }

    /// Endpoint a request would use, without changing any ledger.
    pub fn resolve_route(
        &self,
        source: LogisticsNodeId,
        key: &ItemKey,
        tags: &[String],
        component_keys: &[String],
        address_pattern: &str,
    ) -> Option<(LogisticsNodeId, Vec<LogisticsNodeId>)> {
        self.resolve_endpoint(
            source,
            &RouteQuery {
                key,
                tags,
                component_keys,
                address_pattern,
                exclude: None,
                require_free_capacity: false,
            },
        )
        .map(|(destination, path, _)| (destination, path))
    }

    // ---- tick -----------------------------------------------------------

    /// Advance the graph by `dt` ticks.
    ///
    /// Each tick resets every per-tick link and relay budget, then moves each
    /// package at most one hop in ascending `(location, package id)` order.
    /// Items that no hop, no relay, or no endpoint can accept stay in their
    /// package, so the three-ledger total is unchanged.
    pub fn tick(&mut self, dt: u32) -> TickReport {
        let mut report = TickReport::default();
        if dt == 0 {
            report.in_transit_items = self.in_transit_items();
            return report;
        }
        let before = self.total_items();
        for _ in 0..dt {
            self.sub_tick(&mut report);
        }
        report.ticks = dt;
        report.in_transit_items = self.in_transit_items();
        debug_assert_eq!(
            self.total_items(),
            before,
            "logistics graph must conserve items across a tick"
        );
        report
    }

    fn sub_tick(&mut self, report: &mut TickReport) {
        self.link_usage.clear();
        self.relay_usage.clear();
        self.tick_index = self.tick_index.saturating_add(1);
        let mut order: Vec<(LogisticsNodeId, PackageId)> = self
            .packages
            .values()
            .map(|package| (package.location, package.id))
            .collect();
        order.sort_unstable();
        for (location, package_id) in order {
            if self
                .packages
                .get(&package_id)
                .is_none_or(|package| package.location != location)
            {
                continue;
            }
            self.advance_package(package_id, report);
        }
    }

    fn advance_package(&mut self, package_id: PackageId, report: &mut TickReport) {
        let (location, next, path_empty, dwell, ttl, returning, origin) =
            match self.packages.get(&package_id) {
                Some(package) => (
                    package.location,
                    package.remaining_path.first().copied(),
                    package.remaining_path.is_empty(),
                    package.dwell_ticks,
                    package.ttl_ticks,
                    package.returning,
                    package.origin,
                ),
                None => return,
            };

        // 1. A returning package that reached its origin is credited back.
        if returning && path_empty && location == origin {
            let returned = self.absorb_at_origin(package_id);
            report.returned_items = report.returned_items.saturating_add(returned);
            return;
        }
        // 2. TTL countdown. Expiry reroutes the package home instead of dropping
        //    its payload, so an undeliverable request is never voided.
        if ttl == 0 {
            if !returning {
                report.expired_packages += 1;
                self.begin_return(package_id);
                return;
            }
        } else if let Some(package) = self.packages.get_mut(&package_id) {
            package.ttl_ticks = ttl - 1;
        }
        // 3. Relay dwell.
        if dwell > 0 {
            if let Some(package) = self.packages.get_mut(&package_id) {
                package.dwell_ticks = dwell - 1;
            }
            return;
        }
        match next {
            Some(hop) => self.move_package(package_id, location, hop, report),
            None => self.deliver_package(package_id, report),
        }
    }

    fn move_package(
        &mut self,
        package_id: PackageId,
        from: LogisticsNodeId,
        to: LogisticsNodeId,
        report: &mut TickReport,
    ) {
        let capacity = self.links.get(&(from, to)).copied().unwrap_or(0);
        let used = self.link_usage.get(&(from, to)).copied().unwrap_or(0);
        let link_available = capacity.saturating_sub(used);
        let relay_available = match self.nodes.get(&to) {
            Some(Node::Relay(spec)) => {
                let used = self.relay_usage.get(&to).copied().unwrap_or(0);
                spec.throughput_per_tick.saturating_sub(used)
            }
            _ => u32::MAX,
        };
        let count = match self.packages.get(&package_id) {
            Some(package) => package.count,
            None => return,
        };
        let moved = count.min(link_available.min(relay_available));
        if moved == 0 {
            report.blocked_packages += 1;
            return;
        }
        if moved < count {
            let Ok(remainder_id) = self.allocate_package_id() else {
                report.blocked_packages += 1;
                return;
            };
            let Some(mut remainder) = self.packages.get(&package_id).cloned() else {
                return;
            };
            remainder.id = remainder_id;
            remainder.count = count - moved;
            self.packages.insert(remainder_id, remainder);
            if let Some(package) = self.packages.get_mut(&package_id) {
                package.count = moved;
            }
            report.split_packages += 1;
        }
        let dwell = self.dwell_ticks(to);
        if let Some(package) = self.packages.get_mut(&package_id) {
            package.location = to;
            package.remaining_path.remove(0);
            package.dwell_ticks = dwell;
        }
        self.link_usage
            .insert((from, to), used.saturating_add(moved));
        if matches!(self.nodes.get(&to), Some(Node::Relay(_))) {
            let used = self.relay_usage.get(&to).copied().unwrap_or(0);
            self.relay_usage.insert(to, used.saturating_add(moved));
        }
        report.moves += 1;
    }

    fn deliver_package(&mut self, package_id: PackageId, report: &mut TickReport) {
        let location = match self.packages.get(&package_id) {
            Some(package) => package.location,
            None => return,
        };
        let free = match self.nodes.get(&location) {
            Some(Node::Destination { spec, stored }) => spec.capacity.saturating_sub(*stored),
            _ => {
                // A path that ends anywhere but an endpoint is a blocked package,
                // never a dropped one.
                report.blocked_packages += 1;
                return;
            }
        };
        let count = match self.packages.get(&package_id) {
            Some(package) => package.count,
            None => return,
        };
        let accepted = count.min(free);
        if accepted > 0 {
            if let Some(Node::Destination { stored, .. }) = self.nodes.get_mut(&location) {
                *stored = stored.saturating_add(accepted);
            }
            self.delivered_items = self.delivered_items.saturating_add(u64::from(accepted));
            report.delivered_items = report.delivered_items.saturating_add(u64::from(accepted));
            let remaining = count - accepted;
            if remaining == 0 {
                let _ = self.packages.remove(&package_id);
                report.delivered_packages += 1;
                return;
            }
            if let Some(package) = self.packages.get_mut(&package_id) {
                package.count = remaining;
            }
        }
        // The endpoint could not take the whole package: reroute the remainder to
        // another matching endpoint with free capacity, otherwise hold it here.
        let rerouted = self.reroute_remainder(package_id, location);
        report.blocked_packages += usize::from(accepted == 0 || !rerouted);
    }

    fn reroute_remainder(&mut self, package_id: PackageId, current: LogisticsNodeId) -> bool {
        let (key, tags, component_keys, pattern, returning, origin) =
            match self.packages.get(&package_id) {
                Some(package) => (
                    package.item_key(),
                    package.tags.clone(),
                    package.component_keys.clone(),
                    package.address_pattern.clone(),
                    package.returning,
                    package.origin,
                ),
                None => return false,
            };
        let path = if returning {
            self.path_between(current, origin)
        } else {
            self.resolve_endpoint(
                current,
                &RouteQuery {
                    key: &key,
                    tags: &tags,
                    component_keys: &component_keys,
                    address_pattern: &pattern,
                    exclude: Some(current),
                    require_free_capacity: true,
                },
            )
            .map(|(_, path, _)| path)
        };
        let Some(path) = path else {
            return false;
        };
        if let Some(package) = self.packages.get_mut(&package_id) {
            package.remaining_path = path;
            package.dwell_ticks = 0;
        }
        true
    }

    fn begin_return(&mut self, package_id: PackageId) {
        let (location, origin) = match self.packages.get(&package_id) {
            Some(package) => (package.location, package.origin),
            None => return,
        };
        let path = if location == origin {
            Vec::new()
        } else {
            self.path_between(location, origin).unwrap_or_default()
        };
        if let Some(package) = self.packages.get_mut(&package_id) {
            package.returning = true;
            package.remaining_path = path;
            package.dwell_ticks = 0;
            package.ttl_ticks = 0;
        }
    }

    /// Credit a package back to the source it came from. The stock entry is
    /// credited before the package is removed, so an absent source keeps the
    /// items in the package instead of voiding them.
    fn absorb_at_origin(&mut self, package_id: PackageId) -> u64 {
        let (origin, key, amount, tags, component_keys) = match self.packages.get(&package_id) {
            Some(package) => (
                package.origin,
                package.item_key(),
                package.count,
                package.tags.clone(),
                package.component_keys.clone(),
            ),
            None => return 0,
        };
        let Some(Node::Source(stock)) = self.nodes.get_mut(&origin) else {
            return 0;
        };
        let entry = stock.entry(key).or_insert_with(|| Stock {
            count: 0,
            tags,
            component_keys,
        });
        entry.count = entry.count.saturating_add(amount);
        let _ = self.packages.remove(&package_id);
        self.returned_items = self.returned_items.saturating_add(u64::from(amount));
        u64::from(amount)
    }

    // ---- path finding ---------------------------------------------------

    fn dwell_ticks(&self, node: LogisticsNodeId) -> u32 {
        match self.nodes.get(&node) {
            Some(Node::Relay(spec)) => spec.transit_ticks,
            _ => 0,
        }
    }

    fn out_link_targets(&self, node: LogisticsNodeId) -> Vec<LogisticsNodeId> {
        self.links
            .range((node, LogisticsNodeId::MIN)..=(node, LogisticsNodeId::MAX))
            .map(|(&(_, to), _)| to)
            .collect()
    }

    /// Deterministic shortest paths from `from`, expanding relay nodes only so a
    /// path can never pass *through* a source or an endpoint.
    fn shortest_paths(&self, from: LogisticsNodeId) -> PathTree {
        let mut tree = PathTree::default();
        if !self.nodes.contains_key(&from) {
            return tree;
        }
        tree.cost.insert(from, 0);
        let mut queue: BTreeSet<(u64, LogisticsNodeId)> = BTreeSet::new();
        queue.insert((0, from));
        while let Some(&(cost, node)) = queue.iter().next() {
            queue.remove(&(cost, node));
            if tree.cost.get(&node).is_some_and(|&best| cost > best) {
                continue;
            }
            if node != from && !matches!(self.nodes.get(&node), Some(Node::Relay(_))) {
                continue;
            }
            for next in self.out_link_targets(node) {
                if !self.nodes.contains_key(&next) || next == from {
                    continue;
                }
                let step = 1u64.saturating_add(u64::from(self.dwell_ticks(next)));
                let candidate = cost.saturating_add(step);
                let better = tree.cost.get(&next).is_none_or(|&best| candidate < best);
                if better {
                    tree.cost.insert(next, candidate);
                    tree.previous.insert(next, node);
                    queue.insert((candidate, next));
                }
            }
        }
        tree
    }

    fn path_between(
        &self,
        from: LogisticsNodeId,
        to: LogisticsNodeId,
    ) -> Option<Vec<LogisticsNodeId>> {
        if from == to {
            return Some(Vec::new());
        }
        let tree = self.shortest_paths(from);
        tree.cost.get(&to)?;
        Some(self.build_path(from, to, &tree.previous))
    }

    fn build_path(
        &self,
        from: LogisticsNodeId,
        to: LogisticsNodeId,
        previous: &BTreeMap<LogisticsNodeId, LogisticsNodeId>,
    ) -> Vec<LogisticsNodeId> {
        let mut path = Vec::new();
        let mut current = to;
        while current != from {
            path.push(current);
            match previous.get(&current) {
                Some(&step) => current = step,
                None => return Vec::new(),
            }
        }
        path.reverse();
        path
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn crate_key() -> ItemKey {
        ItemKey::new("testmod:crate", 0x5eed)
    }

    fn deposit(graph: &mut LogisticsGraph, source: LogisticsNodeId, count: u32) {
        graph
            .deposit_stock(
                source,
                StockAmount {
                    key: crate_key(),
                    count,
                    tags: vec!["testmod:crate_ok".into()],
                    component_keys: vec![],
                },
            )
            .unwrap();
    }

    fn stock_request() -> LogisticsGraph {
        // source -> relay -> relay -> addressed endpoint
        let mut graph = LogisticsGraph::new();
        graph.add_source(1).unwrap();
        graph
            .add_relay(
                2,
                RelaySpec {
                    throughput_per_tick: 4,
                    transit_ticks: 0,
                },
            )
            .unwrap();
        graph
            .add_relay(
                3,
                RelaySpec {
                    throughput_per_tick: 3,
                    transit_ticks: 1,
                },
            )
            .unwrap();
        graph
            .add_destination(
                4,
                DestinationSpec {
                    address: "testmod:post/dock".into(),
                    filter: FilterPredicate::ItemTag("#testmod:crate_ok".into()),
                    capacity: 64,
                },
            )
            .unwrap();
        graph.link(1, 2, 4).unwrap();
        graph.link(2, 3, 3).unwrap();
        graph.link(3, 4, 2).unwrap();
        graph
    }

    #[test]
    fn stock_request_travels_multiple_relays_to_an_addressed_endpoint() {
        let mut graph = stock_request();
        deposit(&mut graph, 1, 10);
        let total = graph.total_items();
        assert_eq!(total, 10);
        let outcome = graph
            .dispatch(1, &crate_key(), 10, "testmod:post/*", 200)
            .unwrap();
        assert_eq!(outcome.destination, 4);
        assert_eq!(outcome.hops, 3);
        assert_eq!(graph.total_items(), total);

        let mut delivered = 0;
        for _ in 0..40 {
            let report = graph.tick(1);
            delivered += report.delivered_items;
            assert_eq!(
                graph.total_items(),
                total,
                "every tick must conserve the item ledgers"
            );
        }
        assert_eq!(delivered, 10);
        assert_eq!(graph.destination_stored(4), Some(10));
        assert_eq!(graph.source_item_count(1, &crate_key()), Some(0));
        assert!(graph.is_idle());
        assert_eq!(graph.delivered_items(), 10);
        assert_eq!(graph.returned_items(), 0);
        let conservation = graph.conservation();
        assert_eq!(
            conservation,
            ConservationSnapshot {
                source_items: 0,
                in_transit_items: 0,
                destination_items: 10,
            }
        );
    }

    #[test]
    fn capacity_limits_split_packages_without_losing_or_duplicating_items() {
        let mut graph = stock_request();
        deposit(&mut graph, 1, 10);
        graph
            .dispatch(1, &crate_key(), 10, "testmod:post/*", 200)
            .unwrap();
        // The first hop admits at most 4 items per tick, so the package splits
        // into a moved part and a remainder that keeps the rest at the source.
        let first = graph.tick(1);
        assert_eq!(first.moves, 1);
        assert_eq!(first.split_packages, 1);
        assert_eq!(first.delivered_items, 0);
        assert_eq!(graph.package_count(), 2);
        assert_eq!(graph.total_items(), 10);
        // No tick ever pushes more items through a link than its per-tick
        // capacity, and the ledger total is constant throughout.
        let mut delivered = 0;
        for _ in 0..40 {
            let report = graph.tick(1);
            delivered += report.delivered_items;
            assert_eq!(graph.total_items(), 10);
        }
        assert_eq!(delivered, 10);
        assert_eq!(graph.destination_stored(4), Some(10));
        assert!(graph.is_idle());
    }

    #[test]
    fn full_endpoint_reroutes_to_a_second_matching_endpoint() {
        let mut graph = LogisticsGraph::new();
        graph.add_source(1).unwrap();
        graph
            .add_destination(
                2,
                DestinationSpec {
                    address: "testmod:post/near".into(),
                    filter: FilterPredicate::Any,
                    capacity: 3,
                },
            )
            .unwrap();
        graph
            .add_destination(
                3,
                DestinationSpec {
                    address: "testmod:post/far".into(),
                    filter: FilterPredicate::Any,
                    capacity: 32,
                },
            )
            .unwrap();
        graph.link(1, 2, 8).unwrap();
        graph.link_both(1, 3, 8).unwrap();
        graph.link_both(2, 3, 8).unwrap();
        deposit(&mut graph, 1, 5);
        // Both endpoints answer to the requested pattern; the nearer one wins.
        let outcome = graph
            .dispatch(1, &crate_key(), 5, "testmod:post/*", 200)
            .unwrap();
        assert_eq!(outcome.destination, 2);
        for _ in 0..10 {
            graph.tick(1);
            assert_eq!(graph.total_items(), 5);
        }
        assert_eq!(graph.destination_stored(2), Some(3));
        assert_eq!(graph.destination_stored(3), Some(2));
        assert_eq!(graph.source_item_count(1, &crate_key()), Some(0));
        assert!(graph.is_idle());
    }

    #[test]
    fn undeliverable_packages_back_up_and_return_to_their_source_on_ttl_expiry() {
        let mut graph = LogisticsGraph::new();
        graph.add_source(1).unwrap();
        graph
            .add_relay(
                2,
                RelaySpec {
                    throughput_per_tick: 16,
                    transit_ticks: 0,
                },
            )
            .unwrap();
        graph
            .add_destination(
                3,
                DestinationSpec {
                    address: "testmod:depot/main".into(),
                    filter: FilterPredicate::Any,
                    capacity: 4,
                },
            )
            .unwrap();
        graph.link_both(1, 2, 16).unwrap();
        graph.link_both(2, 3, 16).unwrap();
        deposit(&mut graph, 1, 6);
        graph
            .dispatch(1, &crate_key(), 6, "testmod:depot/*", 3)
            .unwrap();

        let mut blocked = 0;
        let mut expired = 0;
        let mut returned = 0;
        for _ in 0..30 {
            let report = graph.tick(1);
            blocked += report.blocked_packages;
            expired += report.expired_packages;
            returned += report.returned_items;
            assert_eq!(graph.total_items(), 6);
        }
        assert_eq!(graph.destination_stored(3), Some(4));
        assert_eq!(graph.source_item_count(1, &crate_key()), Some(2));
        assert_eq!(returned, 2);
        assert_eq!(graph.returned_items(), 2);
        assert!(blocked > 0, "a full endpoint must report backpressure");
        assert!(expired > 0, "an undeliverable package must expire");
        assert!(graph.is_idle());
        assert_eq!(graph.conservation().destination_items, 4);
    }

    #[test]
    fn predicates_select_endpoints_by_registry_facts_not_by_name_shape() {
        let mut graph = LogisticsGraph::new();
        graph.add_source(1).unwrap();
        let endpoint = |graph: &mut LogisticsGraph, id: LogisticsNodeId, address: &str, filter| {
            graph
                .add_destination(
                    id,
                    DestinationSpec {
                        address: address.into(),
                        filter,
                        capacity: 8,
                    },
                )
                .unwrap();
            graph.link(1, id, 8).unwrap();
        };
        endpoint(
            &mut graph,
            10,
            "testmod:slot/ten",
            FilterPredicate::ExactItem("testmod:widget".into()),
        );
        endpoint(
            &mut graph,
            11,
            "testmod:slot/eleven",
            FilterPredicate::HasComponent("testmod:charge".into()),
        );
        endpoint(
            &mut graph,
            12,
            "testmod:slot/twelve",
            FilterPredicate::ItemTag("#testmod:ingot".into()),
        );
        endpoint(
            &mut graph,
            13,
            "testmod:slot/thirteen",
            FilterPredicate::AddressGlob("testmod:slot/thirteen".into()),
        );

        let send =
            |graph: &mut LogisticsGraph, id: &str, components: Vec<String>, tags: Vec<String>| {
                let key = ItemKey::new(id, 0);
                graph
                    .deposit_stock(
                        1,
                        StockAmount {
                            key: key.clone(),
                            count: 1,
                            tags,
                            component_keys: components,
                        },
                    )
                    .unwrap();
                graph
                    .dispatch(1, &key, 1, "testmod:slot/*", 100)
                    .unwrap()
                    .destination
            };

        assert_eq!(send(&mut graph, "testmod:widget", vec![], vec![]), 10);
        assert_eq!(
            send(
                &mut graph,
                "testmod:cell",
                vec!["testmod:charge".into()],
                vec![]
            ),
            11
        );
        assert_eq!(
            send(
                &mut graph,
                "testmod:ingot",
                vec![],
                vec!["testmod:ingot".into()]
            ),
            12
        );
        assert_eq!(send(&mut graph, "testmod:oddity", vec![], vec![]), 13);
        // An address pattern that matches no endpoint is refused, and the stock
        // request leaves the source ledger untouched.
        let stray = ItemKey::new("testmod:widget", 0);
        graph
            .deposit_stock(
                1,
                StockAmount {
                    key: stray.clone(),
                    count: 1,
                    tags: vec![],
                    component_keys: vec![],
                },
            )
            .unwrap();
        assert_eq!(
            graph.dispatch(1, &stray, 1, "testmod:nowhere", 100),
            Err(LogisticsError::NoRoute(1))
        );
        assert_eq!(graph.source_item_count(1, &stray), Some(1));
    }

    #[test]
    fn identical_calls_produce_identical_routes_and_reports() {
        let run = || {
            let mut graph = stock_request();
            deposit(&mut graph, 1, 9);
            let outcome = graph
                .dispatch(1, &crate_key(), 9, "testmod:post/*", 50)
                .unwrap();
            let mut reports = Vec::new();
            for _ in 0..12 {
                reports.push(graph.tick(1));
            }
            (outcome, reports, graph.conservation())
        };
        assert_eq!(run(), run());
    }

    #[test]
    fn topology_and_arguments_are_validated() {
        let mut graph = LogisticsGraph::new();
        graph.add_source(1).unwrap();
        assert_eq!(graph.add_source(1), Err(LogisticsError::DuplicateNode(1)));
        assert_eq!(
            graph.add_relay(
                2,
                RelaySpec {
                    throughput_per_tick: 0,
                    transit_ticks: 1,
                },
            ),
            Err(LogisticsError::InvalidThroughput(2))
        );
        assert_eq!(
            graph.add_destination(
                3,
                DestinationSpec {
                    address: "testmod:depot".into(),
                    filter: FilterPredicate::Any,
                    capacity: 0,
                },
            ),
            Err(LogisticsError::InvalidCapacity(3))
        );
        assert_eq!(graph.link(1, 1, 4), Err(LogisticsError::SelfLink(1)));
        assert_eq!(graph.link(1, 9, 4), Err(LogisticsError::MissingNode(9)));
        graph.add_source(2).unwrap();
        graph.link(1, 2, 4).unwrap();
        assert_eq!(
            graph.link(1, 2, 4),
            Err(LogisticsError::DuplicateLink { from: 1, to: 2 })
        );
        assert_eq!(
            graph.deposit_stock(
                2,
                StockAmount {
                    key: crate_key(),
                    count: 0,
                    tags: vec![],
                    component_keys: vec![],
                },
            ),
            Err(LogisticsError::InvalidQuantity)
        );
        assert_eq!(
            graph.dispatch(2, &crate_key(), 1, "testmod:*", 0),
            Err(LogisticsError::InvalidTtl)
        );
        assert_eq!(
            graph.dispatch(2, &crate_key(), 1, "testmod:*", 5),
            Err(LogisticsError::InsufficientStock(2))
        );
        assert_eq!(graph.node_count(), 2);
        assert_eq!(graph.link_count(), 1);
        assert_eq!(graph.node_kind(1), Some(LogisticsNodeKind::Source));
        assert_eq!(graph.node_kind(2), Some(LogisticsNodeKind::Source));
        assert_eq!(graph.relay_spec(1), None);
        assert_eq!(graph.destination_address(1), None);
        assert_eq!(graph.destination_free(1), None);
        assert_eq!(graph.package(0), None);
        assert_eq!(graph.tick(0).in_transit_items, 0);
        assert_eq!(graph.tick_index(), 0);
    }

    #[test]
    fn glob_patterns_follow_the_documented_wildcards() {
        assert!(glob_matches("*", ""));
        assert!(glob_matches("*", "testmod:post/a"));
        assert!(glob_matches("testmod:*", "testmod:post/a"));
        assert!(glob_matches("testmod:post/*", "testmod:post/"));
        assert!(glob_matches("testmod:post/?", "testmod:post/a"));
        assert!(glob_matches("testmod:p*t/a", "testmod:post/a"));
        assert!(!glob_matches("testmod:post/?", "testmod:post/ab"));
        assert!(!glob_matches("testmod:post/a", "testmod:post/b"));
        assert!(!glob_matches("", "testmod:post/a"));
    }
}
