//! Live server command-tree wire tests (require `crate::command_tree_at_level`).
/// Lane GCMD-2A: the advertised `0x11` tree carries the typed grammar
/// `run_command_ctx` accepts, decoded back out of the packet bytes rather than
/// read off the in-memory tree — the wire is what a vanilla client sees.
mod gcmd2a_wire_tests {
    use crate::brigadier_wire::*;

    /// One decoded node of a Commands packet.
    struct DecodedNode {
        flags: u8,
        name: String,
        children: Vec<usize>,
    }

    impl DecodedNode {
        fn is_literal(&self) -> bool {
            self.flags & NODE_LITERAL != 0
        }

        fn is_argument(&self) -> bool {
            self.flags & NODE_ARGUMENT != 0
        }
    }

    fn vi(bytes: &mut &[u8]) -> usize {
        let input = *bytes;
        let (value, used) = megu_core::varint::read_varint_i32(input).expect("varint");
        *bytes = &input[used..];
        usize::try_from(value).expect("non-negative varint")
    }

    fn utf(bytes: &mut &[u8]) -> String {
        let length = vi(bytes);
        let (text, rest) = bytes.split_at(length);
        *bytes = rest;
        std::str::from_utf8(text).expect("utf8 field").to_owned()
    }

    /// Decode `ClientboundCommandsPacket`'s node array exactly as the module docs
    /// describe it, so an assertion here fails if the serializer changes shape.
    fn decode_nodes(payload: &[u8]) -> Vec<DecodedNode> {
        let mut bytes = payload;
        let count = vi(&mut bytes);
        let mut nodes = Vec::with_capacity(count);
        for _ in 0..count {
            let flags = bytes[0];
            bytes = &bytes[1..];
            let child_count = vi(&mut bytes);
            let mut children = Vec::with_capacity(child_count);
            for _ in 0..child_count {
                children.push(vi(&mut bytes));
            }
            if flags & NODE_REDIRECT != 0 {
                let _redirect = vi(&mut bytes);
            }
            let name = if flags & (NODE_LITERAL | NODE_ARGUMENT) != 0 {
                utf(&mut bytes)
            } else {
                String::new()
            };
            if flags & NODE_ARGUMENT != 0 {
                let parser = vi(&mut bytes);
                match parser {
                    // brigadier:bool carries no parser data.
                    0 => {}
                    // brigadier:float / brigadier:double
                    1 | 2 => {
                        let width = if parser == 1 { 4 } else { 8 };
                        let range = bytes[0];
                        bytes = &bytes[1..];
                        if range & 0x01 != 0 {
                            bytes = &bytes[width..];
                        }
                        if range & 0x02 != 0 {
                            bytes = &bytes[width..];
                        }
                    }
                    // brigadier:integer / brigadier:long
                    3 | 4 => {
                        let width = if parser == 3 { 4 } else { 8 };
                        let range = bytes[0];
                        bytes = &bytes[1..];
                        if range & 0x01 != 0 {
                            bytes = &bytes[width..];
                        }
                        if range & 0x02 != 0 {
                            bytes = &bytes[width..];
                        }
                    }
                    // brigadier:string carries the string type as a VarInt.
                    5 => {
                        let _string_type = vi(&mut bytes);
                    }
                    other => panic!("node '{name}' holds parser id {other}, which this test cannot skip"),
                }
            }
            if flags & NODE_SUGGESTIONS != 0 {
                let _provider = utf(&mut bytes);
            }
            nodes.push(DecodedNode {
                flags,
                name,
                children,
            });
        }
        let _root = vi(&mut bytes);
        assert!(bytes.is_empty(), "trailing bytes after the root index");
        nodes
    }

    fn index_of(nodes: &[DecodedNode], name: &str) -> Option<usize> {
        nodes.iter().position(|node| node.name == name)
    }

    fn children_of<'a>(nodes: &'a [DecodedNode], name: &str) -> Option<Vec<&'a DecodedNode>> {
        let index = index_of(nodes, name)?;
        Some(
            nodes[index]
                .children
                .iter()
                .map(|child| &nodes[*child])
                .collect(),
        )
    }

    #[test]
    fn commands_payload_advertises_the_execute_clause_tree() {
        let root = crate::command_tree_at_level(4);
        let payload = commands_payload(&root).expect("the level-4 tree serializes");
        let nodes = decode_nodes(&payload);

        let execute = index_of(&nodes, "execute").expect("/execute is advertised");
        assert!(nodes[execute].is_literal(), "execute is a literal node");
        let clauses: Vec<&str> = nodes[execute]
            .children
            .iter()
            .map(|child| nodes[*child].name.as_str())
            .collect();
        assert!(
            !clauses.contains(&"arguments"),
            "the greedy arguments blob must be gone from /execute, got {clauses:?}"
        );
        for clause in [
            "run",
            "if",
            "unless",
            "as",
            "at",
            "positioned",
            "rotated",
            "facing",
            "align",
            "anchored",
            "in",
            "summon",
            "on",
            "store",
        ] {
            assert!(
                clauses.contains(&clause),
                "/execute must advertise the `{clause}` clause, got {clauses:?}"
            );
        }

        // `as <targets>` is a typed argument node and the pipeline continues
        // under it, so a client can chain `execute as @e at @s run …`.
        let r#as = nodes[execute]
            .children
            .iter()
            .map(|child| &nodes[*child])
            .find(|node| node.name == "as")
            .expect("the as clause");
        let targets = r#as
            .children
            .iter()
            .map(|child| &nodes[*child])
            .find(|node| node.name == "targets")
            .expect("as takes a targets argument");
        assert!(targets.is_argument(), "targets is an argument node");
        let next: Vec<&str> = targets
            .children
            .iter()
            .map(|child| nodes[*child].name.as_str())
            .collect();
        assert!(next.contains(&"run"), "the pipeline continues after as, got {next:?}");

        // `run` takes the remainder of the line as one greedy argument.
        let run = nodes[execute]
            .children
            .iter()
            .map(|child| &nodes[*child])
            .find(|node| node.name == "run")
            .expect("the run clause");
        assert_eq!(run.children.len(), 1);
        assert_eq!(nodes[run.children[0]].name, "command");
        assert_eq!(run.flags & NODE_EXECUTABLE, 0, "run itself is not executable");
        assert_ne!(
            nodes[run.children[0]].flags & NODE_EXECUTABLE,
            0,
            "run <command> is executable"
        );
    }

    #[test]
    fn commands_payload_advertises_typed_subcommands_instead_of_blobs() {
        let root = crate::command_tree_at_level(4);
        let payload = commands_payload(&root).expect("the level-4 tree serializes");
        let nodes = decode_nodes(&payload);

        for (command, expected) in [
            ("data", &["get", "merge", "modify", "remove"][..]),
            ("scoreboard", &["objectives", "players"][..]),
            ("loot", &["give", "insert", "spawn", "replace", "fish", "mine"][..]),
            ("worldborder", &["add", "center", "damage", "get", "set", "warning"][..]),
            (
                "tick",
                &["query", "rate", "freeze", "unfreeze", "step", "sprint", "stop"][..],
            ),
        ] {
            let children = children_of(&nodes, command)
                .unwrap_or_else(|| panic!("/{command} is not in the packet"));
            let names: Vec<&str> = children.iter().map(|node| node.name.as_str()).collect();
            assert!(
                !names.contains(&"arguments"),
                "/{command} still advertises a greedy arguments blob, got {names:?}"
            );
            for child in expected {
                assert!(
                    names.contains(child),
                    "/{command} must advertise `{child}`, got {names:?}"
                );
            }
        }

        // `/list uuids` reaches the wire as a literal child, not a completion-only
        // server-side entry.
        let list = children_of(&nodes, "list").expect("/list is in the packet");
        assert!(
            list.iter().any(|node| node.name == "uuids" && node.is_literal()),
            "/list must advertise the `uuids` literal"
        );
    }
}
